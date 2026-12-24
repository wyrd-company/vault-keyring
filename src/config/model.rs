//! The merged configuration checked as a whole and turned into typed
//! settings: required settings, settings that depend on each other, and the
//! OpenBao server that the authentication is for.

use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use super::layer::{Source, sources_under};
use super::merge::{Binding, Merged, lookup, vault_path};
use super::schema::Schema;
use super::secret::{SecretSetting, SecretSource, SecretString, parse_duration};
use super::{Inputs, Problem};
use crate::item::Attributes;
use crate::vault::{VaultAddress, VaultAuth, VaultConnection};

/// The keyring's settings.
#[derive(Clone, Debug)]
pub struct Config {
    pub vault: VaultConnection,
    pub private: StoreLocation,
    pub shared: Vec<SharedStore>,
    /// How long the process stays with nothing to do.
    pub idle_timeout: Duration,
    /// How long one request to OpenBao may take.
    pub request_timeout: Duration,
}

/// Where a store is in OpenBao.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct StoreLocation {
    pub mount: String,
    pub path: String,
}

/// A store that several machines use, and the items that belong to it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SharedStore {
    pub name: String,
    #[serde(flatten)]
    pub location: StoreLocation,
    /// Attribute names and patterns. An item belongs when every pattern of
    /// one of these matches.
    #[serde(rename = "match")]
    pub rules: Vec<Attributes>,
}

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

struct Builder<'a> {
    schema: &'a Schema,
    merged: &'a Merged,
    inputs: &'a Inputs,
    problems: &'a mut Vec<Problem>,
}

pub(super) fn build(schema: &Schema, merged: &Merged, inputs: &Inputs, problems: &mut Vec<Problem>) -> Option<Config> {
    let mut builder = Builder { schema, merged, inputs, problems };
    builder.check_required();
    builder.config()
}

fn path(text: &str) -> Vec<String> {
    text.split('.').map(str::to_owned).collect()
}

fn join(path: &[String], segment: &str) -> Vec<String> {
    let mut joined = path.to_vec();
    joined.push(segment.to_owned());
    joined
}

impl Builder<'_> {
    fn get(&self, at: &[String]) -> Option<&Value> {
        lookup(&self.merged.value, at)
    }

    fn string(&self, at: &[String]) -> Option<String> {
        self.get(at).and_then(Value::as_str).map(str::to_owned)
    }

    fn problem(&mut self, at: &[String], message: impl Into<String>) {
        let source = sources_under(&self.merged.origins, at);
        self.problems.push(Problem::new(at, source, message.into()));
    }

    fn check_required(&mut self) {
        for at in self.schema.required() {
            if self.get(&at).is_none() {
                let hint = self.how_to_set(&at);
                self.problem(&at, format!("is required: {hint}"));
            }
        }
    }

    /// Says where a missing setting can be given.
    fn how_to_set(&self, at: &[String]) -> String {
        let settings: Vec<_> = self.schema.settings.iter().filter(|setting| setting.path.starts_with(at)).collect();
        let pick = settings
            .iter()
            .find(|setting| setting.path.len() == at.len())
            .or_else(|| settings.iter().find(|setting| setting.path.last().is_some_and(|last| last == "file" || last == "mode")));
        match pick {
            Some(setting) => {
                let flag = setting.flag.as_ref().map(|flag| format!(", or --{flag}")).unwrap_or_default();
                format!("set `{}` in the configuration file, or {}{flag}", at.join("."), setting.env)
            }
            None => format!("set `{}` in the configuration file", at.join(".")),
        }
    }

    fn config(&mut self) -> Option<Config> {
        let vault = self.vault();
        let private = self.private();
        let shared = self.shared(private.as_ref());
        let idle_timeout = self.duration("idle-timeout");
        let request_timeout = self.duration("request-timeout");
        Some(Config { vault: vault?, private: private?, shared, idle_timeout: idle_timeout?, request_timeout: request_timeout? })
    }

    fn duration(&mut self, name: &str) -> Option<Duration> {
        let duration = parse_duration(&self.string(&path(name))?);
        if duration.is_none() {
            self.problem(&path(name), "is too long");
        }
        duration
    }

    fn private(&self) -> Option<StoreLocation> {
        Some(StoreLocation { mount: self.string(&path("private.mount"))?, path: self.string(&path("private.path"))? })
    }

    /// The shared stores, each with a name and a place of its own.
    fn shared(&mut self, private: Option<&StoreLocation>) -> Vec<SharedStore> {
        let at = path("shared");
        let stores: Vec<SharedStore> = self
            .get(&at)
            .map(|value| serde_json::from_value(value.clone()).expect("the schema checked the shared stores"))
            .unwrap_or_default();
        for (index, store) in stores.iter().enumerate() {
            let at = join(&at, &index.to_string());
            let earlier = &stores[..index];
            if earlier.iter().any(|other| other.name == store.name) {
                self.problem(&at, format!("has the name `{}`, which an earlier shared store has", store.name));
            }
            if Some(&store.location) == private {
                self.problem(&at, "is at the same mount and path as the private store");
            }
            if let Some(other) = earlier.iter().find(|other| other.location == store.location) {
                self.problem(&at, format!("is at the same mount and path as the shared store `{}`", other.name));
            }
        }
        stores
    }

    /// The directory a secret's helper runs in: that of the file that
    /// declared it, or the working directory.
    fn dir_of(&self, at: &[String]) -> PathBuf {
        let source = self.merged.origins.iter().find(|(path, _)| path.starts_with(at)).map(|(_, source)| source);
        match source {
            Some(Source::File(file)) => file.parent().map(PathBuf::from).unwrap_or_default(),
            _ => self.inputs.cwd.clone(),
        }
    }

    fn secret(&mut self, at: &[String]) -> Option<SecretSetting> {
        let object = self.get(at)?.as_object()?.clone();
        let dir = self.dir_of(at);
        let source = if let Some(value) = object.get("value").and_then(Value::as_str) {
            SecretSource::Value(SecretString::new(value.to_owned()))
        } else if let Some(file) = object.get("file").and_then(Value::as_str) {
            SecretSource::File(PathBuf::from(file))
        } else if let Some(Value::Array(argv)) = object.get("command") {
            let argv = argv.iter().filter_map(Value::as_str).map(str::to_owned).collect();
            let timeout = match object.get("timeout").and_then(Value::as_str) {
                Some(text) => match parse_duration(text) {
                    Some(timeout) => timeout,
                    None => {
                        self.problem(&join(at, "timeout"), "is too long");
                        return None;
                    }
                },
                None => DEFAULT_TIMEOUT,
            };
            SecretSource::Command { argv, timeout }
        } else {
            return None;
        };
        Some(SecretSetting { source, dir })
    }

    fn address(&mut self, at: &[String]) -> Option<VaultAddress> {
        let text = self.string(at)?;
        match VaultAddress::parse(&text) {
            Ok(address) => Some(address),
            Err(message) => {
                self.problem(at, message);
                None
            }
        }
    }

    /// The OpenBao server, whose `auth` must be bound to it.
    fn vault(&mut self) -> Option<VaultConnection> {
        let block = vault_path();
        let address = self.address(&join(&block, "address"))?;
        let auth_path = join(&block, "auth");
        self.get(&auth_path)?;
        self.check_binding(&auth_path, &address, &join(&block, "address"))?;
        let auth = self.auth(&auth_path)?;
        Some(VaultConnection {
            address,
            namespace: self.string(&join(&block, "namespace")),
            ca_file: self.string(&join(&block, "ca-file")).map(PathBuf::from),
            auth,
        })
    }

    fn bound_to(&self, binding: &Binding) -> String {
        match (&binding.address, &binding.source) {
            (Some(address), Some(source)) => format!("is bound to {address}, the server in effect where it was set ({source})"),
            (Some(address), None) => format!("is bound to {address}"),
            _ => "was set where no server was in effect, so it is bound to none".to_owned(),
        }
    }

    /// Fails unless the `auth` mapping at `auth_path` is bound to `address`.
    fn check_binding(&mut self, auth_path: &[String], address: &VaultAddress, address_path: &[String]) -> Option<()> {
        let binding = self.merged.bindings.get(auth_path).cloned();
        if binding.as_ref().and_then(|binding| binding.server.as_ref()) == Some(&address.server_id()) {
            return Some(());
        }
        let bound = binding.map(|binding| self.bound_to(&binding)).unwrap_or_default();
        let address_source = sources_under(&self.merged.origins, address_path).unwrap_or_else(|| "default".to_owned());
        self.problem(auth_path, format!("{bound}, but the server is {address} (from {address_source}); set the authentication in the same place as the address it is for"));
        None
    }

    fn auth(&mut self, at: &[String]) -> Option<VaultAuth> {
        match self.string(&join(at, "mode"))?.as_str() {
            "none" => Some(VaultAuth::None),
            "token" => Some(VaultAuth::Token(self.secret(&join(at, "token"))?)),
            _ => None,
        }
    }
}
