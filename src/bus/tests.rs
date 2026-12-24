//! Tests on a private bus, with the store in memory.

use std::collections::HashMap;
use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

use super::*;
use crate::config::StoreLocation;
use crate::keyring::Place;
use crate::store::memory::MemoryStore;

const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const COLLECTION_PATH: &str = "/org/freedesktop/secrets/collection/login";
const LONG: Duration = Duration::from_secs(60);

type WireSecret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

/// A bus that ends with the test.
struct Bus {
    address: String,
    _daemon: Child,
}

impl Bus {
    async fn start() -> Bus {
        let mut daemon = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("dbus-daemon is installed");
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).await.unwrap();
        Bus { address: address.trim().to_owned(), _daemon: daemon }
    }

    async fn connect(&self) -> Connection {
        zbus::connection::Builder::address(self.address.as_str()).build().await.unwrap()
    }

    /// Starts the keyring on the bus and waits until it has its name.
    async fn serve(&self, store: &MemoryStore, idle_timeout: Duration) -> JoinHandle<Result<Ended, ServeError>> {
        let location = StoreLocation { mount: "kv".to_owned(), path: "machines/sample".to_owned() };
        let keyring = Keyring::new(vec![], Place::private(Box::new(store.clone()), &location));
        let serving = tokio::spawn(serve(self.connect().await, keyring, idle_timeout));
        let client = self.connect().await;
        while !has_owner(&client).await && !serving.is_finished() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        serving
    }
}

async fn has_owner(client: &Connection) -> bool {
    let reply = client.call_method(Some(BUS), BUS_PATH, Some(BUS), "NameHasOwner", &(BUS_NAME,)).await.unwrap();
    reply.body().deserialize().unwrap()
}

/// A program that uses the keyring over a `plain` session.
struct Client {
    connection: Connection,
    session: OwnedObjectPath,
}

impl Client {
    async fn open(bus: &Bus) -> Client {
        let connection = bus.connect().await;
        let session = open_session(&connection).await.unwrap();
        Client { connection, session }
    }

    async fn call<B: serde::Serialize + zbus::DynamicType>(
        &self,
        path: &str,
        interface: &str,
        member: &str,
        body: &B,
    ) -> zbus::Result<Message> {
        self.connection.call_method(Some(BUS_NAME), path, Some(interface), member, body).await
    }

    async fn save(&self, name: &str, secret: &str) -> zbus::Result<OwnedObjectPath> {
        let attributes = HashMap::from([("name".to_owned(), name.to_owned())]);
        let properties = HashMap::from([
            ("org.freedesktop.Secret.Item.Label", Variant::from("a login")),
            ("org.freedesktop.Secret.Item.Attributes", Variant::from(attributes)),
        ]);
        // As `go-keyring` saves it. libsecret would not read it as text.
        let secret = (&self.session, Vec::<u8>::new(), secret.as_bytes(), "text/plain; charset=utf-8");
        let reply = self
            .call(
                "/org/freedesktop/secrets/aliases/default",
                "org.freedesktop.Secret.Collection",
                "CreateItem",
                &(properties, secret, true),
            )
            .await?;
        let (item, prompt): (OwnedObjectPath, OwnedObjectPath) = reply.body().deserialize()?;
        assert_eq!(prompt.as_str(), "/");
        Ok(item)
    }

    async fn find(&self, name: &str) -> zbus::Result<Vec<OwnedObjectPath>> {
        let wanted = HashMap::from([("name", name)]);
        let reply = self.call(SERVICE_PATH, "org.freedesktop.Secret.Service", "SearchItems", &(wanted,)).await?;
        let (found, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = reply.body().deserialize()?;
        assert!(locked.is_empty());
        Ok(found)
    }

    async fn read(&self, item: &OwnedObjectPath) -> zbus::Result<String> {
        let reply = self.call(item.as_str(), "org.freedesktop.Secret.Item", "GetSecret", &(&self.session,)).await?;
        let ((_, _, value, content_type),): (WireSecret,) = reply.body().deserialize()?;
        assert_eq!(content_type, "text/plain");
        Ok(String::from_utf8(value).unwrap())
    }

    async fn delete(&self, item: &OwnedObjectPath) -> zbus::Result<Message> {
        self.call(item.as_str(), "org.freedesktop.Secret.Item", "Delete", &()).await
    }

    async fn close(&self) {
        self.call(self.session.as_str(), "org.freedesktop.Secret.Session", "Close", &()).await.unwrap();
    }
}

async fn open_session(connection: &Connection) -> zbus::Result<OwnedObjectPath> {
    let reply = connection
        .call_method(Some(BUS_NAME), SERVICE_PATH, Some("org.freedesktop.Secret.Service"), "OpenSession", &("plain", Variant::from("")))
        .await?;
    let (_, session): (OwnedVariant, OwnedObjectPath) = reply.body().deserialize()?;
    Ok(session)
}

fn error_name(error: zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(name, ..) => name.to_string(),
        zbus::Error::FDO(error) => zbus::DBusError::name(&*error).to_string(),
        other => panic!("not an error reply: {other}"),
    }
}

#[tokio::test]
async fn a_program_saves_finds_reads_replaces_and_deletes() {
    let bus = Bus::start().await;
    let _serving = bus.serve(&MemoryStore::default(), LONG).await;
    let client = Client::open(&bus).await;
    let item = client.save("one", "first").await.unwrap();
    assert_eq!(client.save("one", "second").await.unwrap(), item);
    client.save("two", "other").await.unwrap();
    assert_eq!(client.find("one").await.unwrap(), vec![item.clone()]);
    assert_eq!(client.read(&item).await.unwrap(), "second");
    client.delete(&item).await.unwrap();
    assert_eq!(client.find("one").await.unwrap(), vec![]);
    assert_eq!(error_name(client.read(&item).await.unwrap_err()), "org.freedesktop.Secret.Error.NoSuchObject");
}

#[tokio::test]
async fn properties_are_read_and_only_the_label_can_be_set() {
    let bus = Bus::start().await;
    let _serving = bus.serve(&MemoryStore::default(), LONG).await;
    let client = Client::open(&bus).await;
    let item = client.save("one", "first").await.unwrap();
    let properties = "org.freedesktop.DBus.Properties";
    let set = async |name: &str, value: Variant<'static>| {
        client.call(item.as_str(), properties, "Set", &("org.freedesktop.Secret.Item", name, value)).await
    };
    set("Label", Variant::from("renamed")).await.unwrap();
    let refused = set("Attributes", Variant::from(HashMap::<String, String>::new())).await.unwrap_err();
    assert_eq!(error_name(refused), "org.freedesktop.DBus.Error.NotSupported");
    let all = client.call(item.as_str(), properties, "GetAll", &("org.freedesktop.Secret.Item",)).await.unwrap();
    let mut all: HashMap<String, OwnedVariant> = all.body().deserialize().unwrap();
    assert_eq!(String::try_from(all.remove("Label").unwrap()).unwrap(), "renamed");
    let attributes = HashMap::<String, String>::try_from(all.remove("Attributes").unwrap()).unwrap();
    assert_eq!(attributes, HashMap::from([("name".to_owned(), "one".to_owned())]));
    let items = client.call(COLLECTION_PATH, properties, "Get", &("org.freedesktop.Secret.Collection", "Items")).await.unwrap();
    let items: OwnedVariant = items.body().deserialize().unwrap();
    assert_eq!(Vec::<OwnedObjectPath>::try_from(items).unwrap(), vec![item.clone()]);
}

#[tokio::test]
async fn a_session_belongs_to_the_program_that_opened_it() {
    let bus = Bus::start().await;
    let _serving = bus.serve(&MemoryStore::default(), LONG).await;
    let one = Client::open(&bus).await;
    let item = one.save("one", "first").await.unwrap();
    let thief = Client { connection: bus.connect().await, session: one.session.clone() };
    assert_eq!(error_name(thief.read(&item).await.unwrap_err()), "org.freedesktop.Secret.Error.NoSession");
    one.close().await;
    assert_eq!(error_name(one.read(&item).await.unwrap_err()), "org.freedesktop.Secret.Error.NoSession");
}

#[tokio::test]
async fn a_delete_is_refused_when_the_item_changed_after_that_program_read_it() {
    let bus = Bus::start().await;
    let _serving = bus.serve(&MemoryStore::default(), LONG).await;
    let (one, two) = (Client::open(&bus).await, Client::open(&bus).await);
    let item = one.save("one", "first").await.unwrap();
    two.read(&item).await.unwrap();
    one.save("one", "renewed").await.unwrap();
    // `go-keyring` closes its session after a read and deletes without another.
    two.close().await;
    assert_eq!(error_name(two.delete(&item).await.unwrap_err()), "org.freedesktop.DBus.Error.Failed");
    assert_eq!(one.read(&item).await.unwrap(), "renewed");
}

#[tokio::test]
async fn an_unreachable_store_is_reported_and_never_as_nothing_found() {
    let bus = Bus::start().await;
    let store = MemoryStore::default();
    let _serving = bus.serve(&store, LONG).await;
    let client = Client::open(&bus).await;
    store.set_unreachable(true);
    assert_eq!(error_name(client.find("one").await.unwrap_err()), "org.freedesktop.DBus.Error.Failed");
}

#[tokio::test]
async fn it_exits_when_idle_and_not_while_a_program_may_still_need_it() {
    let bus = Bus::start().await;
    let idle = Duration::from_millis(200);
    let serving = bus.serve(&MemoryStore::default(), idle).await;
    let client = Client::open(&bus).await;
    tokio::time::sleep(idle * 3).await;
    assert!(!serving.is_finished(), "a session is open");
    let item = client.save("one", "first").await.unwrap();
    client.close().await;
    tokio::time::sleep(idle * 3).await;
    assert!(!serving.is_finished(), "the program may delete what it wrote");
    client.delete(&item).await.unwrap();
    let ended = tokio::time::timeout(LONG, serving).await.expect("it exits").unwrap();
    assert_eq!(ended.unwrap(), Ended::Idle);
    assert!(!has_owner(&client.connection).await);
}

#[tokio::test]
async fn it_exits_once_a_program_that_left_everything_open_has_gone() {
    let bus = Bus::start().await;
    let serving = bus.serve(&MemoryStore::default(), Duration::from_millis(100)).await;
    let client = Client::open(&bus).await;
    client.save("one", "first").await.unwrap();
    drop(client);
    assert_eq!(tokio::time::timeout(LONG, serving).await.expect("it exits").unwrap().unwrap(), Ended::Idle);
}

/// Requests arrive around the moment the process decides to exit. Each one is
/// answered, and none opens a session that the next process would not know.
/// Only the leaving process says to try again, so that answer shows that the
/// request reached it after it had decided; the bus answers differently once
/// the name is free.
#[tokio::test]
async fn no_request_is_lost_while_it_exits() {
    let bus = Bus::start().await;
    let store = MemoryStore::default();
    let client = bus.connect().await;
    let idle = Duration::from_millis(10);
    let mut while_leaving = 0;
    for round in 0..400u64 {
        if while_leaving == 3 {
            return;
        }
        let serving = bus.serve(&store, idle).await;
        tokio::time::sleep(idle / 2 + Duration::from_micros(round % 40 * 250)).await;
        let session = tokio::time::timeout(Duration::from_secs(5), open_session(&client)).await.expect("the request is answered");
        match session.map_err(error_name) {
            Ok(session) => {
                let close = Some("org.freedesktop.Secret.Session");
                client.call_method(Some(BUS_NAME), session.as_str(), close, "Close", &()).await.expect("the session is still known");
            }
            Err(name) if name == "org.freedesktop.DBus.Error.Failed" => while_leaving += 1,
            Err(name) => assert_eq!(name, "org.freedesktop.DBus.Error.ServiceUnknown", "the request was lost"),
        }
        tokio::time::timeout(LONG, serving).await.expect("it exits").unwrap().unwrap();
    }
    panic!("only {while_leaving} requests arrived while it was leaving, so nothing was tested");
}

#[tokio::test]
async fn it_stops_when_the_bus_does_and_never_runs_beside_another_keyring() {
    let bus = Bus::start().await;
    let serving = bus.serve(&MemoryStore::default(), LONG).await;
    let second = bus.serve(&MemoryStore::default(), LONG).await;
    assert!(matches!(second.await.unwrap(), Err(ServeError::NameTaken)));
    drop(bus);
    assert_eq!(tokio::time::timeout(LONG, serving).await.expect("it stops").unwrap().unwrap(), Ended::BusClosed);
}
