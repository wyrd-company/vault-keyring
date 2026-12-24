//! The KV version 2 store against an OpenBao development server, with the
//! policy that `docs/user/set-up-openbao.md` gives. `task test:openbao` starts the
//! server and removes it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use bytes::Bytes;
use reqwest::Method;
use serde_json::{Value, json};
use vault_keyring::config::{SecretSetting, SecretSource, SecretString};
use vault_keyring::item::{Item, Secret};
use vault_keyring::store::kv::KvStore;
use vault_keyring::store::{Record, Store, StoreError};
use vault_keyring::vault::{VaultAddress, VaultAuth, VaultClient, VaultConnection};

const NEEDS_SERVER: &str = "start it with `task test:openbao`";

fn client(token: &str) -> Arc<VaultClient> {
    let address = std::env::var("VAULT_KEYRING_TEST_OPENBAO_ADDR").expect(NEEDS_SERVER);
    let token = SecretSetting { source: SecretSource::Value(SecretString::new(token.to_owned())), dir: "/".into() };
    let connection =
        VaultConnection { address: VaultAddress::parse(&address).unwrap(), namespace: None, ca_file: None, auth: VaultAuth::Token(token) };
    Arc::new(connection.client(Duration::from_secs(10)).unwrap())
}

/// The server as its administrator sees it, and one machine that is granted
/// the store `path` and nothing else.
struct Server {
    admin: Arc<VaultClient>,
    machine: Arc<VaultClient>,
    path: String,
}

impl Server {
    async fn new() -> Server {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("machine-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let admin = client(&std::env::var("VAULT_KEYRING_TEST_OPENBAO_TOKEN").expect(NEEDS_SERVER));
        // The tests run at once, and the first to get here makes the engine.
        let _ = admin.send(Method::POST, "sys/mounts/kv", body(json!({ "type": "kv", "options": { "version": "2" } }))).await;
        let path = format!("keyrings/machines/{name}");
        let policy = format!(
            r#"path "kv/data/{path}/*" {{ capabilities = ["create", "read", "update"] }}
               path "kv/metadata/{path}/*" {{ capabilities = ["create", "update", "list"] }}"#
        );
        let server = Server { machine: admin.clone(), admin, path };
        server.admin(Method::PUT, &format!("sys/policies/acl/{name}"), Some(json!({ "policy": policy }))).await;
        let token = server.admin(Method::POST, "auth/token/create", Some(json!({ "policies": [name], "no_default_policy": true }))).await;
        Server { machine: client(token.pointer("/auth/client_token").unwrap().as_str().unwrap()), ..server }
    }

    async fn admin(&self, method: Method, path: &str, data: Option<Value>) -> Value {
        // A new KV engine refuses requests until it has set itself up.
        for _ in 0..50 {
            let response = self.admin.send(method.clone(), path, data.clone().and_then(body)).await.unwrap();
            if response.status.is_success() {
                return serde_json::from_slice(&response.body).unwrap_or_default();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the server refused {path}");
    }

    fn store_at(&self, path: &str) -> KvStore {
        KvStore::new(self.machine.clone(), "kv".to_owned(), path.to_owned(), "the private store".to_owned())
    }

    fn store(&self) -> KvStore {
        self.store_at(&self.path)
    }

    /// Whether the text can be read from any version of a record.
    async fn holds(&self, item: &Item, text: &str) -> bool {
        use base64::Engine;
        let encoded = base64::engine::general_purpose::STANDARD.encode(text);
        for version in 0..10 {
            let path = format!("kv/data/{}/{}?version={version}", self.path, item.id());
            let response = self.admin.send(Method::GET, &path, None).await.unwrap();
            if String::from_utf8_lossy(&response.body).contains(&encoded) {
                return true;
            }
        }
        false
    }
}

fn body(value: Value) -> Option<Bytes> {
    Some(Bytes::from(value.to_string()))
}

fn item(name: &str, secret: &str) -> Item {
    Item {
        label: "a login".to_owned(),
        attributes: [("name".to_owned(), name.to_owned())].into(),
        secret: Secret::new(secret.as_bytes().to_vec()),
        content_type: "text/plain".to_owned(),
        created: 1,
        modified: 2,
    }
}

#[tokio::test]
#[ignore = "needs an OpenBao server: run `task test:openbao`"]
async fn an_item_is_written_first_to_an_empty_store_and_read_back() {
    let server = Server::new().await;
    let store = server.store();
    assert_eq!(store.list().await.unwrap(), Some(vec![]));
    let one = item("one", "first");
    assert_eq!(store.read(&one.id()).await.unwrap(), Record { version: 0, item: None });
    assert_eq!(store.put(&one, 0).await.unwrap(), Some(1));
    assert_eq!(store.list().await.unwrap(), Some(vec![one.id()]));
    assert_eq!(store.read(&one.id()).await.unwrap(), Record { version: 1, item: Some(one) });
}

#[tokio::test]
#[ignore = "needs an OpenBao server: run `task test:openbao`"]
async fn a_write_or_delete_over_another_version_changes_nothing() {
    let server = Server::new().await;
    let store = server.store();
    let (first, second) = (item("one", "first"), item("one", "second"));
    store.put(&first, 0).await.unwrap();
    assert_eq!(store.put(&second, 0).await.unwrap(), None);
    assert_eq!(store.put(&second, 1).await.unwrap(), Some(2));
    assert_eq!(store.put(&first, 1).await.unwrap(), None);
    assert!(!store.delete(&first.id(), 1).await.unwrap());
    assert_eq!(store.read(&first.id()).await.unwrap(), Record { version: 2, item: Some(second) });
}

#[tokio::test]
#[ignore = "needs an OpenBao server: run `task test:openbao`"]
async fn a_replaced_or_deleted_secret_cannot_be_read_at_any_version() {
    let server = Server::new().await;
    let store = server.store();
    let (first, second) = (item("one", "first"), item("one", "second"));
    store.put(&first, 0).await.unwrap();
    assert!(server.holds(&first, "first").await, "the check finds a secret that is there");
    store.put(&second, 1).await.unwrap();
    assert!(!server.holds(&first, "first").await);
    assert!(store.delete(&first.id(), 2).await.unwrap());
    assert!(!server.holds(&first, "second").await);
    assert_eq!(store.read(&first.id()).await.unwrap(), Record { version: 3, item: None });
    assert_eq!(store.put(&first, 3).await.unwrap(), Some(4));
}

#[tokio::test]
#[ignore = "needs an OpenBao server: run `task test:openbao`"]
async fn a_record_without_data_is_no_item_and_can_be_written() {
    let server = Server::new().await;
    let store = server.store();
    let unfinished = item("unfinished", "first");
    server.admin(Method::POST, &format!("kv/metadata/{}/{}", server.path, unfinished.id()), Some(json!({ "max_versions": 1 }))).await;
    assert_eq!(store.read(&unfinished.id()).await.unwrap(), Record { version: 0, item: None });
    assert_eq!(store.put(&unfinished, 0).await.unwrap(), Some(1));
    // An administrator deletes its newest version, as `bao kv delete` does.
    server.admin(Method::DELETE, &format!("kv/data/{}/{}", server.path, unfinished.id()), None).await;
    assert_eq!(store.read(&unfinished.id()).await.unwrap(), Record { version: 1, item: None });
    assert_eq!(store.put(&unfinished, 1).await.unwrap(), Some(2));
}

#[tokio::test]
#[ignore = "needs an OpenBao server: run `task test:openbao`"]
async fn another_machine_s_store_is_not_granted() {
    let (one, two) = (Server::new().await, Server::new().await);
    let secret = item("one", "first");
    one.store().put(&secret, 0).await.unwrap();
    let theirs = two.store_at(&one.path);
    assert_eq!(theirs.list().await.unwrap(), None);
    let id = secret.id();
    for refused in [theirs.read(&id).await.map(drop), theirs.put(&secret, 1).await.map(drop), theirs.delete(&id, 1).await.map(drop)] {
        assert!(matches!(&refused, Err(StoreError::Denied(text)) if text.contains("the private store")), "{refused:?}");
    }
}

#[tokio::test]
#[ignore = "needs an OpenBao server: run `task test:openbao`"]
async fn a_place_that_is_no_kv_store_and_a_record_that_is_no_entry_are_errors() {
    let server = Server::new().await;
    let elsewhere = KvStore::new(server.admin.clone(), "missing".to_owned(), "a".to_owned(), "the private store".to_owned());
    assert!(matches!(elsewhere.list().await, Err(StoreError::Failed(_))));
    let foreign = item("foreign", "x");
    server
        .admin(Method::POST, &format!("kv/data/{}/{}", server.path, foreign.id()), Some(json!({ "data": { "password": "hunter2" } })))
        .await;
    let error = server.store().read(&foreign.id()).await.unwrap_err().to_string();
    assert!(error.contains("not an entry") && !error.contains("hunter2"), "{error}");
}
