//! Answers one request at a time from the keyring: which object it is for,
//! which method or property, and the D-Bus form of the result.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::stream::{self, StreamExt, TryStreamExt};
use serde::Serialize;
use zbus::message::{Body, Flags, Header};
use zbus::{Connection, DynamicType, Message, ObjectPath, OwnedObjectPath, OwnedVariant, Variant};

use super::introspect;
use super::session::{self, Session};
use crate::item::{Attributes, Item, Secret, hex};
use crate::keyring::{Caller, ItemRef, Keyring, KeyringError, NewItem};
use crate::store::StoreError;

const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const COLLECTION_PATH: &str = "/org/freedesktop/secrets/collection/login";
const SESSION_PREFIX: &str = "/org/freedesktop/secrets/session/";
/// What the interface says where there is no object: no prompt is needed, or
/// no collection has the alias.
const NOTHING: &str = "/";
const ALIASES: [&str; 2] = ["login", "default"];

const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const SESSION: &str = "org.freedesktop.Secret.Session";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const INTROSPECTABLE: &str = "org.freedesktop.DBus.Introspectable";
const PEER: &str = "org.freedesktop.DBus.Peer";

const READS_AT_ONCE: usize = 16;

/// A secret on the bus: its session, the encoding's parameters, the encoded
/// value and its content type.
type WireSecret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

/// A D-Bus error: its name and what it says.
#[derive(Debug)]
struct CallError(&'static str, String);

const FAILED: &str = "org.freedesktop.DBus.Error.Failed";
const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";
const NOT_SUPPORTED: &str = "org.freedesktop.DBus.Error.NotSupported";
const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const UNKNOWN_METHOD: &str = "org.freedesktop.DBus.Error.UnknownMethod";
const UNKNOWN_OBJECT: &str = "org.freedesktop.DBus.Error.UnknownObject";
const UNKNOWN_PROPERTY: &str = "org.freedesktop.DBus.Error.UnknownProperty";
const READ_ONLY: &str = "org.freedesktop.DBus.Error.PropertyReadOnly";
const NO_SESSION: &str = "org.freedesktop.Secret.Error.NoSession";
const NO_SUCH_OBJECT: &str = "org.freedesktop.Secret.Error.NoSuchObject";

impl From<KeyringError> for CallError {
    fn from(error: KeyringError) -> CallError {
        let name = match &error {
            KeyringError::Missing(_) => NO_SUCH_OBJECT,
            KeyringError::Exists(_) | KeyringError::Changed(_) | KeyringError::Store(StoreError::Failed(_)) => FAILED,
            KeyringError::Store(StoreError::Denied(_)) => ACCESS_DENIED,
        };
        CallError(name, error.to_string())
    }
}

/// zbus fails here only on a request's arguments, or on a reply that is
/// larger than D-Bus allows.
impl From<zbus::Error> for CallError {
    fn from(_: zbus::Error) -> CallError {
        CallError(INVALID_ARGS, "the arguments are not the ones this method takes".to_owned())
    }
}

/// What a path names.
pub enum Object {
    Service,
    Collection,
    Item(ItemRef),
    Session(String),
}

impl Object {
    fn interface(&self) -> &'static str {
        match self {
            Object::Service => SERVICE,
            Object::Collection => COLLECTION,
            Object::Item(_) => ITEM,
            Object::Session(_) => SESSION,
        }
    }
}

pub struct Service {
    connection: Connection,
    keyring: Keyring,
    /// The open sessions by object path, each with the caller that opened it.
    sessions: Mutex<HashMap<String, (Caller, std::sync::Arc<Session>)>>,
    leaving: AtomicBool,
}

impl Service {
    pub fn new(connection: Connection, keyring: Keyring) -> Service {
        Service { connection, keyring, sessions: Mutex::default(), leaving: AtomicBool::new(false) }
    }

    pub fn connected(&self, caller: &Caller) {
        self.keyring.connected(caller);
    }

    pub fn disconnected(&self, caller: &Caller) {
        self.keyring.disconnected(caller);
        self.sessions.lock().unwrap().retain(|_, (owner, _)| owner != caller);
    }

    /// Whether a connected caller has a session open, or has seen a version
    /// of an item that only this process knows about.
    pub fn is_in_use(&self) -> bool {
        !self.sessions.lock().unwrap().is_empty() || self.keyring.is_remembering()
    }

    /// Opens no more sessions, because the process is about to exit.
    pub fn leave(&self) {
        self.leaving.store(true, Ordering::Relaxed);
    }

    /// Answers one request.
    pub async fn answer(&self, message: &Message) {
        let header = message.header();
        let reply = self.call(&header, &message.body()).await;
        let reply = match reply {
            Ok(reply) => Ok(reply),
            Err(CallError(name, text)) => {
                let member = header.member().map(ToString::to_string).unwrap_or_default();
                eprintln!("vault-keyring: {member}: {text}");
                Message::error(&header, name).build(&(text,))
            }
        };
        if message.primary_header().flags().contains(Flags::NO_REPLY_EXPECTED) {
            return;
        }
        let sent = match reply {
            Ok(reply) => self.connection.send(&reply).await,
            Err(error) => Err(error),
        };
        if let Err(error) = sent {
            eprintln!("vault-keyring: cannot answer a request: {error}");
        }
    }

    async fn call(&self, header: &Header<'_>, body: &Body) -> Result<Message, CallError> {
        let caller = Caller(header.sender().map(ToString::to_string).unwrap_or_default());
        let path = header.path().map(|path| path.as_str()).unwrap_or_default();
        let member = header.member().map(|member| member.as_str()).unwrap_or_default();
        let object = self.object(path)?;
        let own = object.interface();
        let interface = match header.interface() {
            Some(interface) => interface.as_str(),
            None => match member {
                "Get" | "GetAll" | "Set" => PROPERTIES,
                "Introspect" => INTROSPECTABLE,
                "Ping" => PEER,
                _ => own,
            },
        };
        match (interface, member) {
            (PEER, "Ping") => reply(header, &()),
            (INTROSPECTABLE, "Introspect") => reply(header, &(introspect::describe(&object),)),
            (PROPERTIES, "Get") => {
                let (interface, name): (&str, &str) = body.deserialize()?;
                let mut properties = self.properties(&object, interface).await?;
                let value = properties.remove(name).ok_or_else(|| unknown_property(name))?;
                reply(header, &(value,))
            }
            (PROPERTIES, "GetAll") => {
                let interface: &str = body.deserialize()?;
                reply(header, &(self.properties(&object, interface).await?,))
            }
            (PROPERTIES, "Set") => {
                let (_, name, value): (&str, &str, Variant<'_>) = body.deserialize()?;
                self.set_property(&caller, &object, name, &value).await?;
                reply(header, &())
            }
            (interface, _) if interface == own => match object {
                Object::Service => self.on_service(&caller, header, member, body).await,
                Object::Collection => self.on_collection(&caller, header, member, body).await,
                Object::Item(item) => self.on_item(&caller, header, member, body, &item).await,
                Object::Session(session) => {
                    if member != "Close" {
                        return Err(unknown_method(member));
                    }
                    self.session(&caller, &session)?;
                    self.sessions.lock().unwrap().remove(&session);
                    reply(header, &())
                }
            },
            _ => Err(unknown_method(member)),
        }
    }

    fn object(&self, path: &str) -> Result<Object, CallError> {
        let object = match path.strip_prefix(SERVICE_PATH).unwrap_or(path) {
            "" => Some(Object::Service),
            "/collection/login" | "/aliases/default" | "/aliases/login" => Some(Object::Collection),
            _ if path.starts_with(SESSION_PREFIX) => Some(Object::Session(path.to_owned())),
            _ => match path.strip_prefix(COLLECTION_PATH).and_then(|rest| rest.strip_prefix('/')) {
                Some(name) => {
                    let item = self.keyring.parse_name(name);
                    return item.map(Object::Item).ok_or_else(|| KeyringError::Missing(name.to_owned()).into());
                }
                None => None,
            },
        };
        object.ok_or_else(|| CallError(UNKNOWN_OBJECT, format!("there is no object {path}")))
    }

    async fn on_service(&self, caller: &Caller, header: &Header<'_>, member: &str, body: &Body) -> Result<Message, CallError> {
        match member {
            "OpenSession" => {
                let (algorithm, input): (&str, Variant<'_>) = body.deserialize()?;
                let (path, output) = self.open_session(caller, algorithm, &input)?;
                reply(header, &(output, path))
            }
            "SearchItems" => {
                let wanted: Attributes = body.deserialize()?;
                reply(header, &(self.search(&wanted).await?, Vec::<OwnedObjectPath>::new()))
            }
            "GetSecrets" => {
                let (items, session): (Vec<OwnedObjectPath>, OwnedObjectPath) = body.deserialize()?;
                reply(header, &(self.secrets(caller, &items, session).await?,))
            }
            "ReadAlias" => {
                let name: &str = body.deserialize()?;
                reply(header, &(object_path(if ALIASES.contains(&name) { COLLECTION_PATH } else { NOTHING }),))
            }
            "SetAlias" => {
                let (name, collection): (&str, ObjectPath<'_>) = body.deserialize()?;
                if ALIASES.contains(&name) && collection.as_str() == COLLECTION_PATH {
                    return reply(header, &());
                }
                Err(CallError(NOT_SUPPORTED, "the keyring has one collection, whose aliases are fixed".to_owned()))
            }
            "CreateCollection" => reply(header, &(object_path(COLLECTION_PATH), object_path(NOTHING))),
            "Unlock" => {
                let objects: Vec<OwnedObjectPath> = body.deserialize()?;
                reply(header, &(objects, object_path(NOTHING)))
            }
            "Lock" => reply(header, &(Vec::<OwnedObjectPath>::new(), object_path(NOTHING))),
            _ => Err(unknown_method(member)),
        }
    }

    async fn on_collection(&self, caller: &Caller, header: &Header<'_>, member: &str, body: &Body) -> Result<Message, CallError> {
        match member {
            "SearchItems" => {
                let wanted: Attributes = body.deserialize()?;
                reply(header, &(self.search(&wanted).await?,))
            }
            "CreateItem" => {
                let (mut properties, secret, replace): (HashMap<String, OwnedVariant>, WireSecret, bool) = body.deserialize()?;
                let (secret, content_type) = self.received(caller, secret)?;
                let label = match properties.remove("org.freedesktop.Secret.Item.Label") {
                    Some(label) => String::try_from(label)?,
                    None => String::new(),
                };
                let attributes = match properties.remove("org.freedesktop.Secret.Item.Attributes") {
                    Some(attributes) => HashMap::<String, String>::try_from(attributes)?.into_iter().collect(),
                    None => Attributes::new(),
                };
                let created = self.keyring.create(caller, NewItem { label, attributes, secret, content_type }, replace).await?;
                self.announce(if created.replaced { "ItemChanged" } else { "ItemCreated" }, &created.item).await;
                reply(header, &(self.path(&created.item), object_path(NOTHING)))
            }
            "Delete" => Err(CallError(NOT_SUPPORTED, "the keyring's collection cannot be deleted".to_owned())),
            _ => Err(unknown_method(member)),
        }
    }

    async fn on_item(&self, caller: &Caller, header: &Header<'_>, member: &str, body: &Body, item: &ItemRef) -> Result<Message, CallError> {
        match member {
            "GetSecret" => {
                let session: OwnedObjectPath = body.deserialize()?;
                let opened = self.session(caller, session.as_str())?;
                let found = self.keyring.read(caller, item).await?;
                reply(header, &(wire_secret(session, &opened, found),))
            }
            "SetSecret" => {
                let (secret,): (WireSecret,) = body.deserialize()?;
                let (secret, content_type) = self.received(caller, secret)?;
                self.keyring
                    .update(caller, item, |item| {
                        item.secret = secret.clone();
                        item.content_type = content_type.clone();
                    })
                    .await?;
                self.announce("ItemChanged", item).await;
                reply(header, &())
            }
            "Delete" => {
                self.keyring.delete(caller, item).await?;
                self.announce("ItemDeleted", item).await;
                reply(header, &(object_path(NOTHING),))
            }
            _ => Err(unknown_method(member)),
        }
    }

    async fn properties(&self, object: &Object, interface: &str) -> Result<HashMap<&'static str, Variant<'static>>, CallError> {
        if !interface.is_empty() && interface != object.interface() {
            return Err(CallError(INVALID_ARGS, format!("the object has no interface {interface}")));
        }
        Ok(match object {
            Object::Service => HashMap::from([("Collections", Variant::from(vec![object_path(COLLECTION_PATH)]))]),
            Object::Collection => HashMap::from([
                ("Items", Variant::from(self.search(&Attributes::new()).await?)),
                ("Label", Variant::from("Login")),
                ("Locked", Variant::from(false)),
                ("Created", Variant::from(0u64)),
                ("Modified", Variant::from(0u64)),
            ]),
            Object::Item(item) => {
                let Item { label, attributes, created, modified, .. } = self.keyring.get(item).await?;
                HashMap::from([
                    ("Label", Variant::from(label)),
                    ("Attributes", Variant::from(attributes.into_iter().collect::<HashMap<String, String>>())),
                    ("Locked", Variant::from(false)),
                    ("Created", Variant::from(created)),
                    ("Modified", Variant::from(modified)),
                ])
            }
            Object::Session(_) => HashMap::new(),
        })
    }

    async fn set_property(&self, caller: &Caller, object: &Object, name: &str, value: &Variant<'_>) -> Result<(), CallError> {
        match (object, name) {
            (Object::Item(item), "Label") => {
                let label: &str = value.try_into()?;
                self.keyring.update(caller, item, |item| item.label = label.to_owned()).await?;
                self.announce("ItemChanged", item).await;
                Ok(())
            }
            (Object::Item(_), "Attributes") => Err(CallError(
                NOT_SUPPORTED,
                "an entry is identified by its attributes, which cannot be changed: create another entry and delete this one".to_owned(),
            )),
            _ => Err(CallError(READ_ONLY, format!("the property {name} cannot be set"))),
        }
    }

    fn open_session(
        &self,
        caller: &Caller,
        algorithm: &str,
        input: &Variant<'_>,
    ) -> Result<(OwnedObjectPath, Variant<'static>), CallError> {
        let (session, output) = match algorithm {
            session::PLAIN => (Session::Plain, Variant::from("")),
            session::DH => {
                let theirs = Vec::<u8>::try_from(input.try_to_owned()?)?;
                let (session, ours) =
                    Session::agree(&theirs).ok_or_else(|| CallError(INVALID_ARGS, "the public key is not a valid one".to_owned()))?;
                (session, Variant::from(ours))
            }
            _ => return Err(CallError(NOT_SUPPORTED, format!("the keyring does not support the algorithm {algorithm}"))),
        };
        // Random, so that a path from an earlier process names no session.
        let path = format!("{SESSION_PREFIX}s{}", hex(session::random::<8>().as_slice(), 16));
        let mut sessions = self.sessions.lock().unwrap();
        if self.leaving.load(Ordering::Relaxed) {
            return Err(CallError(FAILED, "the keyring is restarting: try again".to_owned()));
        }
        // A caller that left before its request was answered would never have
        // its session closed.
        if self.keyring.is_connected(caller) {
            sessions.insert(path.clone(), (caller.clone(), std::sync::Arc::new(session)));
        }
        Ok((object_path(&path), output))
    }

    /// A session that the caller opened.
    fn session(&self, caller: &Caller, path: &str) -> Result<std::sync::Arc<Session>, CallError> {
        match self.sessions.lock().unwrap().get(path) {
            Some((owner, session)) if owner == caller => Ok(session.clone()),
            _ => Err(CallError(NO_SESSION, "the session is closed, or was opened by another program".to_owned())),
        }
    }

    /// The secret that a caller sent.
    fn received(&self, caller: &Caller, (session, parameters, value, content_type): WireSecret) -> Result<(Secret, String), CallError> {
        let value = zeroize::Zeroizing::new(value);
        let secret = self
            .session(caller, session.as_str())?
            .decode(&parameters, &value)
            .ok_or_else(|| CallError(INVALID_ARGS, "the secret was not encoded for this session".to_owned()))?;
        Ok((secret, content_type))
    }

    async fn search(&self, wanted: &Attributes) -> Result<Vec<OwnedObjectPath>, CallError> {
        Ok(self.keyring.search(wanted).await?.iter().map(|item| self.path(item)).collect())
    }

    /// The secrets of those items that exist.
    async fn secrets(
        &self,
        caller: &Caller,
        paths: &[OwnedObjectPath],
        session: OwnedObjectPath,
    ) -> Result<HashMap<OwnedObjectPath, WireSecret>, CallError> {
        let opened = self.session(caller, session.as_str())?;
        let items: Vec<(OwnedObjectPath, ItemRef)> = paths
            .iter()
            .filter_map(|path| match self.object(path.as_str()) {
                Ok(Object::Item(item)) => Some((path.clone(), item)),
                _ => None,
            })
            .collect();
        let (opened, session) = (&opened, &session);
        stream::iter(items)
            .map(|(path, item)| async move {
                match self.keyring.read(caller, &item).await {
                    Ok(found) => Ok(Some((path, wire_secret(session.clone(), opened, found)))),
                    Err(KeyringError::Missing(_)) => Ok(None),
                    Err(error) => Err(error.into()),
                }
            })
            .buffer_unordered(READS_AT_ONCE)
            .try_filter_map(|found| std::future::ready(Ok(found)))
            .try_collect()
            .await
    }

    /// Tells listeners about a change made through this process.
    async fn announce(&self, signal: &str, item: &ItemRef) {
        let sent = self.connection.emit_signal(None::<&str>, COLLECTION_PATH, COLLECTION, signal, &(self.path(item),)).await;
        if let Err(error) = sent {
            eprintln!("vault-keyring: cannot announce {signal} for {item}: {error}");
        }
    }

    fn path(&self, item: &ItemRef) -> OwnedObjectPath {
        object_path(&format!("{COLLECTION_PATH}/{}", self.keyring.name(item)))
    }
}

fn wire_secret(path: OwnedObjectPath, session: &Session, item: Item) -> WireSecret {
    let (parameters, value) = session.encode(&item.secret);
    (path, parameters, value, served_type(item.content_type))
}

/// libsecret reads a secret as text only when its type is exactly
/// `text/plain`, and `go-keyring` saves text with the character set added.
/// Both mean UTF-8, so the shorter one is served.
fn served_type(content_type: String) -> String {
    match content_type.split_once(';') {
        Some((media, set))
            if media.trim() == "text/plain" && ["charset=utf-8", "charset=utf8"].contains(&set.trim().to_lowercase().as_str()) =>
        {
            "text/plain".to_owned()
        }
        _ => content_type,
    }
}

fn reply<B: Serialize + DynamicType>(header: &Header<'_>, body: &B) -> Result<Message, CallError> {
    Ok(Message::method_return(header).build(body)?)
}

fn object_path(path: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(path).expect("a path made here is valid")
}

fn unknown_method(member: &str) -> CallError {
    CallError(UNKNOWN_METHOD, format!("the object has no method {member}"))
}

fn unknown_property(name: &str) -> CallError {
    CallError(UNKNOWN_PROPERTY, format!("the object has no property {name}"))
}
