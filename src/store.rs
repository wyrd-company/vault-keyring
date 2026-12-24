//! One place in OpenBao that holds items: the record format, record names,
//! conditional writes and deletion markers. Only [`kv`] knows about KV
//! version 2; tests use [`memory`].

pub mod kv;
#[cfg(test)]
pub mod memory;

use std::fmt;

use futures_util::future::BoxFuture;

use crate::item::{Item, ItemId};

/// A store of items. Every write is conditional on the version the record is
/// at, `0` for a record that does not exist.
pub trait Store: Send + Sync {
    /// The names of the records in the store, deletion markers included, or
    /// `None` when OpenBao does not grant this machine the store.
    fn list(&self) -> BoxFuture<'_, Result<Option<Vec<ItemId>>, StoreError>>;

    fn read<'a>(&'a self, id: &'a ItemId) -> BoxFuture<'a, Result<Record, StoreError>>;

    /// Writes `item` over version `expected` of its record. Returns the new
    /// version, or `None` when the record is no longer at `expected`.
    fn put<'a>(&'a self, item: &'a Item, expected: u64) -> BoxFuture<'a, Result<Option<u64>, StoreError>>;

    /// Replaces version `expected` of a record with a deletion marker.
    /// Returns whether the record was still at `expected`.
    fn delete<'a>(&'a self, id: &'a ItemId, expected: u64) -> BoxFuture<'a, Result<bool, StoreError>>;
}

/// A record as it was read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub version: u64,
    /// `None` when there is no item: no record, or a deletion marker.
    pub item: Option<Item>,
}

/// Why a store could not answer. Neither kind means that an item is absent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreError {
    /// OpenBao refused the request.
    Denied(String),
    /// OpenBao did not answer, or answered something unexpected.
    Failed(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Denied(message) | StoreError::Failed(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for StoreError {}
