//! The rules over several stores: which store an item belongs to, what a
//! search finds, and which version of an item each caller last saw. It knows
//! nothing of D-Bus.

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use futures_util::future::try_join_all;
use futures_util::stream::{self, StreamExt, TryStreamExt};

use crate::config::StoreLocation;
use crate::item::{Attributes, Item, ItemId, Secret, hex};
use crate::store::{Record, Store, StoreError};

/// How many records a search reads at the same time.
const READS_AT_ONCE: usize = 16;

/// How often a write is tried again when another machine keeps writing the
/// same item in between.
const WRITE_ATTEMPTS: usize = 10;

/// The items of one machine, over its private store and the shared ones.
pub struct Keyring {
    /// The shared stores in the order they are matched, then the private one.
    places: Vec<Place>,
    seen: Mutex<HashMap<Caller, HashMap<ItemRef, u64>>>,
}

/// A store, what identifies it in an object path, and the items that belong
/// to it.
pub struct Place {
    store: Box<dyn Store>,
    key: String,
    /// Empty for the private store, which takes what no other store does.
    rules: Vec<Attributes>,
}

impl Place {
    pub fn private(store: Box<dyn Store>, location: &StoreLocation) -> Place {
        Place { store, key: key(location), rules: Vec::new() }
    }

    pub fn shared(store: Box<dyn Store>, location: &StoreLocation, rules: Vec<Attributes>) -> Place {
        Place { store, key: key(location), rules }
    }

    fn matches(&self, attributes: &Attributes) -> bool {
        self.rules
            .iter()
            .any(|rule| rule.iter().all(|(name, pattern)| attributes.get(name).is_some_and(|value| pattern_matches(pattern, value))))
    }
}

/// The first eight hexadecimal digits of the hash of a store's place in
/// OpenBao, so that an object path names the same store in every process.
fn key(location: &StoreLocation) -> String {
    use sha2::{Digest, Sha256};
    hex(&Sha256::digest(format!("{}/{}", location.mount, location.path)), KEY_DIGITS)
}

const KEY_DIGITS: usize = 8;

/// A program using the keyring: its connection to the bus.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Caller(pub String);

/// One record in one store.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ItemRef {
    place: usize,
    id: ItemId,
}

impl fmt::Display for ItemRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.id.fmt(f)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyringError {
    /// There is no such item.
    Missing(String),
    /// The item exists, and the caller asked not to replace it.
    Exists(ItemId),
    /// The item was changed after the caller last saw it, and stays.
    Changed(ItemId),
    /// The caller left before its delete was made, and with it went what it
    /// last saw.
    CallerGone(ItemId),
    Store(StoreError),
}

impl fmt::Display for KeyringError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyringError::Missing(id) => write!(f, "there is no entry {id}"),
            KeyringError::Exists(id) => write!(f, "the entry {id} exists: an entry is identified by its attributes"),
            KeyringError::Changed(id) => {
                write!(f, "the entry {id} was not deleted, because it changed after it was read")
            }
            KeyringError::CallerGone(id) => write!(f, "the entry {id} was not deleted, because the program that asked for it has gone"),
            KeyringError::Store(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for KeyringError {}

impl From<StoreError> for KeyringError {
    fn from(error: StoreError) -> KeyringError {
        KeyringError::Store(error)
    }
}

/// What a caller gives to create an item.
pub struct NewItem {
    pub label: String,
    pub attributes: Attributes,
    pub secret: Secret,
    pub content_type: String,
}

/// The item that `create` made or replaced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Created {
    pub item: ItemRef,
    pub replaced: bool,
}

impl Keyring {
    pub fn new(shared: Vec<Place>, private: Place) -> Keyring {
        let mut places = shared;
        places.push(private);
        Keyring { places, seen: Mutex::new(HashMap::new()) }
    }

    /// Starts to remember the versions that a caller sees.
    pub fn connected(&self, caller: &Caller) {
        self.seen.lock().unwrap().entry(caller.clone()).or_default();
    }

    /// Forgets a caller, along with what a request of its that is still being
    /// answered will see.
    pub fn disconnected(&self, caller: &Caller) {
        self.seen.lock().unwrap().remove(caller);
    }

    pub fn is_connected(&self, caller: &Caller) -> bool {
        self.seen.lock().unwrap().contains_key(caller)
    }

    /// Whether any connected caller has seen a version of an item, which a
    /// delete by that caller would need.
    pub fn is_remembering(&self) -> bool {
        self.seen.lock().unwrap().values().any(|versions| !versions.is_empty())
    }

    /// The part of an object path that names an item: the store and the id.
    pub fn name(&self, item: &ItemRef) -> String {
        format!("s{}_{}", self.places[item.place].key, item.id)
    }

    /// The item that [`Keyring::name`] gave `name` to, whether or not it
    /// still exists.
    pub fn parse_name(&self, name: &str) -> Option<ItemRef> {
        let (key, id) = name.strip_prefix('s')?.split_once('_')?;
        let place = self.places.iter().position(|place| place.key == key)?;
        Some(ItemRef { place, id: ItemId::parse(id)? })
    }

    /// The items that have all of `wanted`, each from the store it belongs
    /// to. Fails unless every granted store answers.
    pub async fn search(&self, wanted: &Attributes) -> Result<Vec<ItemRef>, KeyringError> {
        let lists = try_join_all(self.places.iter().map(|place| place.store.list())).await?;
        let granted: Vec<bool> = lists.iter().map(Option::is_some).collect();
        if !granted[self.private()] {
            return Err(self.private_refused());
        }
        let records = lists.into_iter().enumerate().flat_map(|(place, ids)| ids.unwrap_or_default().into_iter().map(move |id| (place, id)));
        let found = stream::iter(records)
            .map(|(place, id)| async move {
                let record = self.places[place].store.read(&id).await?;
                Ok::<_, StoreError>((ItemRef { place, id }, record.item))
            })
            .buffered(READS_AT_ONCE)
            .try_filter_map(|(item_ref, item)| {
                let served = item.is_some_and(|item| {
                    let owner = (0..self.private()).find(|&place| granted[place] && self.places[place].matches(&item.attributes));
                    item.matches(wanted) && item.id() == item_ref.id && owner.unwrap_or(self.private()) == item_ref.place
                });
                std::future::ready(Ok(served.then_some(item_ref)))
            })
            .try_collect()
            .await?;
        Ok(found)
    }

    /// An item, without counting as a read of its secret.
    pub async fn get(&self, item: &ItemRef) -> Result<Item, KeyringError> {
        Ok(self.current(item).await?.1)
    }

    /// An item whose secret the caller is given. The caller can delete this
    /// version and no other until it reads or writes the item again.
    pub async fn read(&self, caller: &Caller, item: &ItemRef) -> Result<Item, KeyringError> {
        let (version, found) = self.current(item).await?;
        self.remember(caller, item, version);
        Ok(found)
    }

    /// Those of `items` that exist, read as [`Keyring::read`] does. None of
    /// them counts as read unless all of them could be: a caller that gets an
    /// error was given no secret.
    pub async fn read_all(&self, caller: &Caller, items: Vec<ItemRef>) -> Result<Vec<(ItemRef, Item)>, KeyringError> {
        let found: Vec<(ItemRef, u64, Item)> = stream::iter(items)
            .map(|item| async move {
                match self.current(&item).await {
                    Ok((version, found)) => Ok(Some((item, version, found))),
                    Err(KeyringError::Missing(_)) => Ok(None),
                    Err(error) => Err(error),
                }
            })
            .buffered(READS_AT_ONCE)
            .try_filter_map(|found| std::future::ready(Ok(found)))
            .try_collect()
            .await?;
        for (item, version, _) in &found {
            self.remember(caller, item, *version);
        }
        Ok(found.into_iter().map(|(item, _, found)| (item, found)).collect())
    }

    /// Creates an item, or replaces the one with the same attributes.
    pub async fn create(&self, caller: &Caller, new: NewItem, replace: bool) -> Result<Created, KeyringError> {
        let place = self.owner(&new.attributes).await?;
        let item = ItemRef { place, id: ItemId::of(&new.attributes) };
        let now = now();
        let NewItem { label, attributes, secret, content_type } = new;
        let mut item_to_write = Item { label, attributes, secret, content_type, created: now, modified: now };
        let replaced = self
            .write(caller, &item, |current| {
                if let Some(current) = current {
                    if !replace {
                        return Err(KeyringError::Exists(item.id.clone()));
                    }
                    item_to_write.created = current.created;
                }
                Ok(item_to_write.clone())
            })
            .await?;
        Ok(Created { item, replaced })
    }

    /// Changes an existing item in place, whatever its version.
    pub async fn update(&self, caller: &Caller, item: &ItemRef, change: impl Fn(&mut Item)) -> Result<(), KeyringError> {
        let (_, mut held) = self.current(item).await?;
        self.write(caller, item, |current| {
            // An item deleted in the meantime is written again: the last
            // write wins.
            if let Some(current) = current {
                held = current;
            }
            let mut next = held.clone();
            change(&mut next);
            next.modified = now();
            Ok(next)
        })
        .await
        .map(drop)
    }

    /// Deletes an item at the version the caller last read or wrote, or at
    /// its current version when the caller did neither.
    pub async fn delete(&self, caller: &Caller, item: &ItemRef) -> Result<(), KeyringError> {
        let (current, _) = self.current(item).await?;
        // Looked up as late as possible, and together with whether the caller
        // is still here: a caller that left would otherwise look like one
        // that never read the item.
        let expected = match self.seen.lock().unwrap().get(caller) {
            Some(versions) => versions.get(item).copied().unwrap_or(current),
            None => return Err(KeyringError::CallerGone(item.id.clone())),
        };
        if expected != current {
            return Err(KeyringError::Changed(item.id.clone()));
        }
        if !self.places[item.place].store.delete(&item.id, expected).await? {
            // Another machine wrote it since: a deletion, or a newer version.
            return Err(match self.current(item).await {
                Ok(_) => KeyringError::Changed(item.id.clone()),
                Err(error) => error,
            });
        }
        self.forget(caller, item);
        Ok(())
    }

    /// An item and its version, from the store it belongs to.
    async fn current(&self, item: &ItemRef) -> Result<(u64, Item), KeyringError> {
        let record = self.places[item.place].store.read(&item.id).await?;
        match record {
            Record { version, item: Some(found) } if found.id() == item.id && self.owner(&found.attributes).await? == item.place => {
                Ok((version, found))
            }
            _ => Err(KeyringError::Missing(item.id.to_string())),
        }
    }

    /// The store that an item with these attributes belongs to: the first
    /// shared one that matches and that OpenBao gives this machine, or else
    /// the private one.
    async fn owner(&self, attributes: &Attributes) -> Result<usize, KeyringError> {
        for (place, shared) in self.places[..self.private()].iter().enumerate() {
            if shared.matches(attributes) && shared.store.list().await?.is_some() {
                return Ok(place);
            }
        }
        Ok(self.private())
    }

    /// Writes what `next` makes of the current item, and makes it again from
    /// the newer one whenever another machine writes in between. Returns
    /// whether there was an item.
    async fn write(
        &self,
        caller: &Caller,
        item: &ItemRef,
        mut next: impl FnMut(Option<Item>) -> Result<Item, KeyringError>,
    ) -> Result<bool, KeyringError> {
        let store = &self.places[item.place].store;
        for _ in 0..WRITE_ATTEMPTS {
            let record = store.read(&item.id).await?;
            let existed = record.item.is_some();
            let to_write = next(record.item)?;
            if let Some(version) = store.put(&to_write, record.version).await? {
                self.remember(caller, item, version);
                return Ok(existed);
            }
        }
        Err(StoreError::Failed(format!("cannot save {}: other machines keep changing it", item.id)).into())
    }

    fn private(&self) -> usize {
        self.places.len() - 1
    }

    fn private_refused(&self) -> KeyringError {
        StoreError::Denied("OpenBao does not let this machine list its private store".to_owned()).into()
    }

    fn remember(&self, caller: &Caller, item: &ItemRef, version: u64) {
        if let Some(versions) = self.seen.lock().unwrap().get_mut(caller) {
            versions.insert(item.clone(), version);
        }
    }

    fn forget(&self, caller: &Caller, item: &ItemRef) {
        if let Some(versions) = self.seen.lock().unwrap().get_mut(caller) {
            versions.remove(item);
        }
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// Whether `text` matches `pattern`, in which `*` stands for any text.
fn pattern_matches(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(last) = parts.next_back() else { return pattern == text };
    let Some(mut rest) = text.strip_prefix(first) else { return false };
    for part in parts {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}
