//! Loading and validating the configuration, as the application configuration
//! standard requires and `docs/specifications/configuration.yml` describes.
//!
//! Layers, lowest precedence first: built-in defaults, the system file, the
//! user file, environment variables, then command-line flags. `--config` or
//! `VAULT_KEYRING_CONFIG` replaces the files. Each layer is validated on its
//! own, then the merged result is checked as a whole. Loading never reads a
//! secret; see [`SecretSetting::resolve`].

mod layer;
mod merge;
mod model;
mod schema;
mod secret;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde_json::Value;

pub use layer::clean;
pub use layer::{GivenFlag, Source};
pub use model::{Config, SharedStore, StoreLocation};
pub use schema::{Kind, Setting};
pub use secret::{SecretSetting, SecretSource, SecretString};

use layer::Layer;
use merge::Merged;
use schema::{Schema, Unit};

/// The settings exposed in the environment and on the command line, with their
/// derived names.
pub fn settings() -> &'static [Setting] {
    &Schema::get().settings
}

const FILE_NAME: &str = "config.yml";

/// The environment variable that names a configuration file in place of the
/// default locations.
pub const CONFIG_ENV: &str = "VAULT_KEYRING_CONFIG";

/// What the loader reads from outside: the process's environment and
/// directories, and the command line. Tests build one by hand. Its `Debug`
/// names the environment variables without their values, which may be
/// secrets such as `BAO_TOKEN`.
#[derive(Clone, Default)]
pub struct Inputs {
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
    pub home: Option<PathBuf>,
    /// The system configuration directory, `/etc/vault-keyring`.
    pub system_dir: PathBuf,
    /// `--config`, which wins over `VAULT_KEYRING_CONFIG`.
    pub config_path: Option<PathBuf>,
    /// Settings given as command-line flags.
    pub flags: Vec<GivenFlag>,
}

impl fmt::Debug for Inputs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Inputs")
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .field("cwd", &self.cwd)
            .field("home", &self.home)
            .field("system_dir", &self.system_dir)
            .field("config_path", &self.config_path)
            .field("flags", &self.flags)
            .finish()
    }
}

impl Inputs {
    /// The running process's environment and directories.
    pub fn from_process() -> std::io::Result<Inputs> {
        let env: BTreeMap<String, String> =
            std::env::vars_os().filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?))).collect();
        let home = env.get("HOME").filter(|home| !home.is_empty()).map(PathBuf::from);
        Ok(Inputs {
            env,
            cwd: std::env::current_dir()?,
            home,
            system_dir: PathBuf::from("/etc/vault-keyring"),
            config_path: None,
            flags: Vec::new(),
        })
    }

    /// These inputs without the settings that the environment or the command
    /// line gives, as a process started by something else would see them.
    pub fn files_only(&self) -> Inputs {
        let env = self.env.iter().filter(|(name, _)| *name == "XDG_CONFIG_HOME").map(|(name, value)| (name.clone(), value.clone()));
        Inputs { env: env.collect(), config_path: None, flags: Vec::new(), ..self.clone() }
    }

    /// The configuration files to read, lowest precedence first, each with
    /// whether it was named explicitly.
    pub fn files(&self) -> Vec<(PathBuf, bool)> {
        let explicit = self.config_path.clone().or_else(|| self.env.get(CONFIG_ENV).filter(|path| !path.is_empty()).map(PathBuf::from));
        if let Some(path) = explicit {
            let path = if path.is_absolute() { path } else { self.cwd.join(path) };
            return vec![(path, true)];
        }
        let mut files = vec![(self.system_dir.join(FILE_NAME), false)];
        if let Some(dir) = self.user_dir() {
            files.push((dir.join(FILE_NAME), false));
        }
        files
    }

    /// `$XDG_CONFIG_HOME/vault-keyring`, or `~/.config/vault-keyring` when that is unset,
    /// empty or relative.
    fn user_dir(&self) -> Option<PathBuf> {
        match self.env.get("XDG_CONFIG_HOME").map(PathBuf::from) {
            Some(dir) if dir.is_absolute() => Some(dir.join("vault-keyring")),
            _ => self.home.as_ref().map(|home| home.join(".config").join("vault-keyring")),
        }
    }
}

/// One thing wrong with the configuration: the setting, where its value came
/// from, and what was expected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// The setting's path, such as `private.path`; empty for a whole file.
    pub setting: String,
    pub source: Option<String>,
    pub message: String,
}

impl Problem {
    fn new(path: &[String], source: Option<String>, message: String) -> Problem {
        Problem { setting: path.join("."), source, message }
    }

    fn file(path: &Path, message: String) -> Problem {
        Problem { setting: String::new(), source: Some(Source::File(path.to_path_buf()).to_string()), message }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.setting.is_empty(), &self.source) {
            (true, Some(source)) => write!(f, "{source}: {}", self.message),
            (true, None) => f.write_str(&self.message),
            (false, Some(source)) => write!(f, "{} (from {source}): {}", self.setting, self.message),
            (false, None) => write!(f, "{}: {}", self.setting, self.message),
        }
    }
}

/// Every problem found, reported together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problems(pub Vec<Problem>);

impl fmt::Display for Problems {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, problem) in self.0.iter().enumerate() {
            if index > 0 {
                writeln!(f)?;
            }
            write!(f, "{problem}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Problems {}

/// The process's own environment or working directory cannot be read.
impl From<std::io::Error> for Problems {
    fn from(error: std::io::Error) -> Problems {
        Problems(vec![Problem { setting: String::new(), source: None, message: format!("cannot read the working directory: {error}") }])
    }
}

/// The merged configuration as the layers gave it, with each value's source.
/// Its `Debug` shows the redacted configuration, never a literal secret.
pub struct Effective {
    /// The files that were read.
    pub files: Vec<PathBuf>,
    merged: Merged,
}

impl fmt::Debug for Effective {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Effective").field("files", &self.files).field("configuration", &self.redacted()).finish()
    }
}

impl Effective {
    /// The merged settings with defaults filled in, a literal
    /// OpenBao token replaced by `<redacted>`.
    pub fn redacted(&self) -> Value {
        let schema = Schema::get();
        let mut value = self.merged.value.clone();
        layer::visit(schema, &schema.view(&schema.root), &mut value, &mut Vec::new(), &mut |view, value, _| {
            if schema.unit(view) == Unit::Secret
                && let Some(slot) = value.get_mut("value")
            {
                *slot = Value::String(secret::REDACTED.to_owned());
            }
        });
        value
    }

    /// The source of each scalar and list, by dotted path.
    pub fn sources(&self) -> BTreeMap<String, Source> {
        self.merged.origins.iter().map(|(path, source)| (path.join("."), source.clone())).collect()
    }
}

/// Loads, layers and validates the configuration.
pub fn load(inputs: &Inputs) -> Result<(Config, Effective), Problems> {
    let schema = Schema::get();
    let mut problems = Vec::new();
    let mut layers: Vec<Layer> = Vec::new();
    let mut files = Vec::new();
    for (path, explicit) in inputs.files() {
        if let Some(layer) = layer::read_file(&path, explicit, &mut problems) {
            files.push(path);
            layers.push(layer);
        }
    }
    layers.push(layer::from_env(schema, inputs, &mut problems));
    layers.push(layer::from_flags(schema, inputs, &mut problems));
    for layer in &mut layers {
        layer::check(schema, layer, &mut problems);
        layer::resolve_paths(schema, layer, inputs.home.as_deref());
    }
    if !problems.is_empty() {
        return Err(Problems(problems));
    }
    let mut merged = Merged::new();
    for layer in &layers {
        merged.merge(schema, layer);
    }
    merged.apply_defaults(schema);
    let config = model::build(schema, &merged, inputs, &mut problems);
    match config {
        Some(config) if problems.is_empty() => Ok((config, Effective { files, merged })),
        _ => Err(Problems(problems)),
    }
}
