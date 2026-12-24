//! A store in an OpenBao KV version 2 secrets engine.

use std::sync::Arc;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::json;
use zeroize::Zeroizing;

use super::{Record, Store, StoreError};
use crate::item::{Attributes, Item, ItemId, Secret};
use crate::vault::{Response, VaultClient};

/// The items under `<mount>/data/<path>/`.
pub struct KvStore {
    client: Arc<VaultClient>,
    mount: String,
    path: String,
    /// What errors call the store, such as "the private store".
    name: String,
}

impl KvStore {
    pub fn new(client: Arc<VaultClient>, mount: String, path: String, name: String) -> KvStore {
        KvStore { client, mount, path, name }
    }

    async fn send(&self, doing: &str, method: Method, api_path: &str, body: Option<Bytes>) -> Result<Answer<'_>, StoreError> {
        let response = self.client.send(method, api_path, body).await.map_err(|error| self.failed(doing, &error.to_string()))?;
        Ok(Answer { store: self, doing: doing.to_owned(), response })
    }

    fn failed(&self, doing: &str, why: &str) -> StoreError {
        StoreError::Failed(format!("cannot {doing} in {}: {why}", self.name))
    }

    async fn names(&self) -> Result<Option<Vec<ItemId>>, StoreError> {
        let answer = self.send("list the entries", Method::GET, &format!("{}/metadata/{}/?list=true", self.mount, self.path), None).await?;
        match answer.response.status {
            StatusCode::FORBIDDEN => Ok(None),
            StatusCode::NOT_FOUND if answer.says_nothing_is_there() => Ok(Some(Vec::new())),
            status if status.is_success() => {
                let listing: Listing = answer.json()?;
                Ok(Some(listing.data.keys.iter().filter_map(|name| ItemId::parse(name)).collect()))
            }
            _ => Err(answer.refusal()),
        }
    }

    async fn record(&self, id: &ItemId) -> Result<Record, StoreError> {
        let answer = self.send(&format!("read {id}"), Method::GET, &self.data(id), None).await?;
        // A record whose newest version was deleted in OpenBao itself, and one
        // that has metadata and no data, both answer 404. The first says which
        // version it is at, and a write has to name that version.
        let missing = answer.response.status == StatusCode::NOT_FOUND;
        if missing && answer.says_nothing_is_there() {
            return Ok(Record { version: 0, item: None });
        }
        if !missing && !answer.response.status.is_success() || missing && !answer.errors().is_empty() {
            return Err(answer.refusal());
        }
        let data = answer.json::<ReadAnswer>()?.data;
        let item = match data.data {
            Some(stored) if !missing => {
                stored.into_item().map_err(|()| self.failed(&format!("read {id}"), "the record is not an entry"))?
            }
            _ => None,
        };
        Ok(Record { version: data.metadata.version, item })
    }

    /// Writes `data` on the condition that the record is at `expected`.
    async fn write(&self, doing: &str, id: &ItemId, data: &impl Serialize, expected: u64) -> Result<Option<u64>, StoreError> {
        let body = Bytes::from_owner(json_body(&Write { options: Options { cas: expected }, data }));
        let answer = self.send(doing, Method::POST, &self.data(id), Some(body)).await?;
        if answer.response.status == StatusCode::BAD_REQUEST
            && answer.errors().iter().any(|error| error.contains("did not match the current version"))
        {
            return Ok(None);
        }
        if !answer.response.status.is_success() {
            return Err(answer.refusal());
        }
        Ok(Some(answer.json::<WriteAnswer>()?.data.version))
    }

    async fn put_item(&self, item: &Item, expected: u64) -> Result<Option<u64>, StoreError> {
        let id = item.id();
        let doing = format!("save {id}");
        if expected == 0 {
            // Before the first write, because versions written earlier stay
            // readable after the limit is set.
            let path = format!("{}/metadata/{}/{id}", self.mount, self.path);
            let answer = self.send(&doing, Method::POST, &path, Some(Bytes::from(json!({ "max_versions": 1 }).to_string()))).await?;
            if !answer.response.status.is_success() {
                return Err(answer.refusal());
            }
        }
        self.write(&doing, &id, item, expected).await
    }

    fn data(&self, id: &ItemId) -> String {
        format!("{}/data/{}/{id}", self.mount, self.path)
    }
}

impl Store for KvStore {
    fn list(&self) -> BoxFuture<'_, Result<Option<Vec<ItemId>>, StoreError>> {
        Box::pin(self.names())
    }

    fn read<'a>(&'a self, id: &'a ItemId) -> BoxFuture<'a, Result<Record, StoreError>> {
        Box::pin(self.record(id))
    }

    fn put<'a>(&'a self, item: &'a Item, expected: u64) -> BoxFuture<'a, Result<Option<u64>, StoreError>> {
        Box::pin(self.put_item(item, expected))
    }

    fn delete<'a>(&'a self, id: &'a ItemId, expected: u64) -> BoxFuture<'a, Result<bool, StoreError>> {
        Box::pin(async move {
            let marker = json!({ "deleted": true });
            Ok(self.write(&format!("delete {id}"), id, &marker, expected).await?.is_some())
        })
    }
}

/// OpenBao's answer to one request, with what the request was for.
struct Answer<'a> {
    store: &'a KvStore,
    doing: String,
    response: Response,
}

impl Answer<'_> {
    fn json<'de, T: Deserialize<'de>>(&'de self) -> Result<T, StoreError> {
        // The parser's message can quote the body, so it is not passed on.
        serde_json::from_slice(&self.response.body)
            .map_err(|_| self.store.failed(&self.doing, "OpenBao's answer is not in the form it should have"))
    }

    /// Whether a 404 is OpenBao's own for a path with nothing at it: an empty
    /// list of errors, and nothing else. A proxy's 404, or one for a path
    /// that OpenBao does not serve, says something else.
    fn says_nothing_is_there(&self) -> bool {
        serde_json::from_slice::<serde_json::Value>(&self.response.body).is_ok_and(|answer| answer == json!({ "errors": [] }))
    }

    /// OpenBao's messages, which never echo a request's body.
    fn errors(&self) -> Vec<String> {
        #[derive(Deserialize)]
        struct Errors {
            errors: Vec<String>,
        }
        serde_json::from_slice::<Errors>(&self.response.body).map(|answer| answer.errors).unwrap_or_default()
    }

    fn refusal(&self) -> StoreError {
        let status = self.response.status;
        let messages: String = self.errors().iter().map(|error| format!(": {}", error.trim())).collect();
        let text = format!("cannot {} in {}: OpenBao answered {status}{messages}", self.doing, self.store.name);
        if status == StatusCode::FORBIDDEN { StoreError::Denied(text) } else { StoreError::Failed(text) }
    }
}

#[derive(Deserialize)]
struct Listing {
    data: Keys,
}

#[derive(Deserialize)]
struct Keys {
    keys: Vec<String>,
}

#[derive(Deserialize)]
struct ReadAnswer {
    data: ReadData,
}

#[derive(Deserialize)]
struct ReadData {
    data: Option<Stored>,
    metadata: Metadata,
}

#[derive(Deserialize)]
struct Metadata {
    version: u64,
}

#[derive(Deserialize)]
struct WriteAnswer {
    data: Metadata,
}

#[derive(Serialize)]
struct Write<'a, T> {
    options: Options,
    data: &'a T,
}

#[derive(Serialize)]
struct Options {
    cas: u64,
}

/// What a record holds: an item, or `{"deleted": true}`.
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Stored {
    #[serde(default)]
    deleted: bool,
    label: Option<String>,
    attributes: Option<Attributes>,
    secret: Option<Secret>,
    content_type: Option<String>,
    created: Option<u64>,
    modified: Option<u64>,
}

impl Stored {
    fn into_item(self) -> Result<Option<Item>, ()> {
        if self.deleted {
            return Ok(None);
        }
        match (self.label, self.attributes, self.secret, self.content_type, self.created, self.modified) {
            (Some(label), Some(attributes), Some(secret), Some(content_type), Some(created), Some(modified)) => {
                Ok(Some(Item { label, attributes, secret, content_type, created, modified }))
            }
            _ => Err(()),
        }
    }
}

fn json_body(value: &impl Serialize) -> Zeroizing<Vec<u8>> {
    // Growing the buffer would leave copies of the secret behind, so it is
    // measured first.
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer(&mut count, value).expect("a record encodes as JSON");
    let mut body = Zeroizing::new(Vec::with_capacity(count.0));
    serde_json::to_writer(&mut *body, value).expect("a record encodes as JSON");
    body
}
