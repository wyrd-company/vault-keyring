//! A store in memory, for tests of what is built on [`Store`]. Clones share
//! the records, as two machines share a store.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;

use super::{Record, Store, StoreError};
use crate::item::{Item, ItemId};

#[derive(Clone, Default)]
pub struct MemoryStore {
    state: Arc<Mutex<State>>,
    granted: Granted,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Granted {
    #[default]
    Yes,
    No,
}

#[derive(Default)]
struct State {
    records: BTreeMap<ItemId, Record>,
    /// Set to make every request fail, as when OpenBao is unreachable.
    unreachable: bool,
    /// The record that cannot be read.
    unreadable: Option<ItemId>,
}

impl MemoryStore {
    /// The same store, seen by a machine that OpenBao does not give it to.
    pub fn not_granted(&self) -> MemoryStore {
        MemoryStore { state: self.state.clone(), granted: Granted::No }
    }

    pub fn set_unreachable(&self, unreachable: bool) {
        self.state.lock().unwrap().unreachable = unreachable;
    }

    pub fn set_unreadable(&self, id: ItemId) {
        self.state.lock().unwrap().unreadable = Some(id);
    }

    /// Puts an item under a name of the test's choosing.
    pub fn plant(&self, id: ItemId, item: Item) {
        self.state.lock().unwrap().records.insert(id, Record { version: 1, item: Some(item) });
    }

    /// Acts on the records after giving way once, as a request over a network
    /// does, so that two machines' requests interleave.
    fn with<T: Send + 'static>(&self, act: impl FnOnce(&mut State) -> T + Send + 'static) -> BoxFuture<'static, Result<T, StoreError>> {
        let MemoryStore { state, granted } = self.clone();
        Box::pin(async move {
            tokio::task::yield_now().await;
            let mut state = state.lock().unwrap();
            if state.unreachable {
                Err(StoreError::Failed("the store is unreachable".to_owned()))
            } else if granted == Granted::No {
                Err(StoreError::Denied("the store is not granted".to_owned()))
            } else {
                Ok(act(&mut state))
            }
        })
    }
}

impl Store for MemoryStore {
    fn list(&self) -> BoxFuture<'_, Result<Option<Vec<ItemId>>, StoreError>> {
        let names = self.with(|state| state.records.keys().cloned().collect());
        Box::pin(async move {
            match names.await {
                Ok(names) => Ok(Some(names)),
                Err(StoreError::Denied(_)) => Ok(None),
                Err(error) => Err(error),
            }
        })
    }

    fn read<'a>(&'a self, id: &'a ItemId) -> BoxFuture<'a, Result<Record, StoreError>> {
        let id = id.clone();
        let read = self.with(move |state| {
            if state.unreadable.as_ref() == Some(&id) {
                return Err(StoreError::Failed("the record cannot be read".to_owned()));
            }
            Ok(state.records.get(&id).cloned().unwrap_or(Record { version: 0, item: None }))
        });
        Box::pin(async move { read.await? })
    }

    fn put<'a>(&'a self, item: &'a Item, expected: u64) -> BoxFuture<'a, Result<Option<u64>, StoreError>> {
        let item = item.clone();
        self.with(move |state| state.write(item.id(), Some(item), expected))
    }

    fn delete<'a>(&'a self, id: &'a ItemId, expected: u64) -> BoxFuture<'a, Result<bool, StoreError>> {
        let id = id.clone();
        let written = self.with(move |state| state.write(id, None, expected));
        Box::pin(async move { written.await.map(|version| version.is_some()) })
    }
}

impl State {
    fn write(&mut self, id: ItemId, item: Option<Item>, expected: u64) -> Option<u64> {
        let current = self.records.get(&id).map_or(0, |record| record.version);
        (current == expected).then(|| {
            self.records.insert(id, Record { version: current + 1, item });
            current + 1
        })
    }
}
