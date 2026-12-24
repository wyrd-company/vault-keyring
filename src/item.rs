//! What the keyring keeps: an item, the attributes that identify it, and its
//! secret.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

/// The attributes that identify an item. They are not secret, but they name
/// accounts, so errors and logs use the [`ItemId`] instead.
pub type Attributes = BTreeMap<String, String>;

/// A secret's bytes. Its memory is cleared when it is dropped, and its
/// `Debug` prints `<redacted>`.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Zeroizing<Vec<u8>>);

impl Secret {
    pub fn new(bytes: Vec<u8>) -> Secret {
        Secret(Zeroizing::new(bytes))
    }

    /// The secret itself, for the one place that needs it.
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl Serialize for Secret {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use base64::Engine;
        let text = Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(self.expose()));
        serializer.serialize_str(&text)
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Secret, D::Error> {
        use base64::Engine;
        let mut text = String::deserialize(deserializer)?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(&text);
        text.zeroize();
        // The decoder's error names an offset and a byte of the secret.
        bytes.map(Secret::new).map_err(|_| serde::de::Error::custom("the secret is not base64"))
    }
}

/// One entry of the keyring, in the form it is stored in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Item {
    pub label: String,
    pub attributes: Attributes,
    pub secret: Secret,
    pub content_type: String,
    /// Unix seconds.
    pub created: u64,
    /// Unix seconds.
    pub modified: u64,
}

impl Item {
    pub fn id(&self) -> ItemId {
        ItemId::of(&self.attributes)
    }

    /// Whether the item has every one of `wanted`.
    pub fn matches(&self, wanted: &Attributes) -> bool {
        wanted.iter().all(|(name, value)| self.attributes.get(name) == Some(value))
    }
}

/// An item's name in its store: `i` and the first 32 hexadecimal digits of
/// the SHA-256 of its attributes. Two items with the same attributes are the
/// same item.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ItemId(String);

const ID_DIGITS: usize = 32;

impl ItemId {
    pub fn of(attributes: &Attributes) -> ItemId {
        // A JSON array of pairs, sorted by name, with no whitespace.
        let pairs: Vec<(&String, &String)> = attributes.iter().collect();
        let encoded = serde_json::to_vec(&pairs).expect("strings encode as JSON");
        ItemId(format!("i{}", hex(&Sha256::digest(encoded), ID_DIGITS)))
    }

    /// Reads an id back from a record's name or an object path. `None` for
    /// anything else that a store's path may hold.
    pub fn parse(text: &str) -> Option<ItemId> {
        let digits = text.strip_prefix('i')?;
        let hexadecimal = digits.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
        (digits.len() == ID_DIGITS && hexadecimal).then(|| ItemId(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The first `digits` lowercase hexadecimal digits of `bytes`.
pub fn hex(bytes: &[u8], digits: usize) -> String {
    let mut text: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    text.truncate(digits);
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attributes(pairs: &[(&str, &str)]) -> Attributes {
        pairs.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect()
    }

    #[test]
    fn an_id_is_the_hash_of_the_sorted_pairs() {
        // printf '[["service","gh:github.com"],["username","alice"]]' | sha256sum
        let id = ItemId::of(&attributes(&[("username", "alice"), ("service", "gh:github.com")]));
        assert_eq!(id.as_str(), "ib32606eb7507effbbe833c7b382ac238");
        assert_eq!(ItemId::parse(id.as_str()), Some(id));
    }

    #[test]
    fn only_an_id_parses_as_one() {
        for text in ["", "i", "people/", "i123", "x0123456789abcdef0123456789abcdef", "i0123456789ABCDEF0123456789ABCDEF"] {
            assert_eq!(ItemId::parse(text), None, "{text}");
        }
    }

    #[test]
    fn a_secret_never_prints_and_is_stored_as_base64() {
        let secret = Secret::new(vec![0, 159, 255]);
        assert_eq!(format!("{secret:?}"), "<redacted>");
        assert_eq!(serde_json::to_string(&secret).unwrap(), "\"AJ//\"");
        assert_eq!(serde_json::from_str::<Secret>("\"AJ//\"").unwrap(), secret);
        let error = serde_json::from_str::<Secret>("\"hunter2!\"").unwrap_err().to_string();
        assert!(!error.contains("hunter2"), "{error}");
    }
}
