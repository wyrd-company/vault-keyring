//! Reading each layer (a file, the environment, the command line), resolving
//! the relative paths it declares, and validating it on its own before it is
//! merged.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use jsonschema::error::ValidationErrorKind;
use serde_json::{Map, Value};

use super::merge::vault_address_path;
use super::schema::{Kind, Schema, Unit, View};
use super::{Inputs, Problem};
use crate::vault::VaultAddress;

/// Where a value came from.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    /// The schema's default.
    Default,
    File(PathBuf),
    Env(String),
    Flag(String),
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Default => f.write_str("default"),
            Source::File(path) => write!(f, "file {}", path.display()),
            Source::Env(name) => write!(f, "environment variable {name}"),
            Source::Flag(name) => write!(f, "flag --{name}"),
        }
    }
}

/// One layer of configuration, before merging.
#[derive(Debug)]
pub struct Layer {
    pub value: Value,
    /// The source of every scalar and list, by path.
    pub origins: BTreeMap<Vec<String>, Source>,
    /// What relative paths in this layer are relative to.
    pub base: PathBuf,
    /// The address that a token alias belongs with, and its variable:
    /// `VAULT_ADDR` for `VAULT_TOKEN`. Another variable may have set the
    /// address that is in effect.
    pub token_address: Option<(String, Source)>,
}

impl Layer {
    fn empty(base: PathBuf) -> Layer {
        Layer { value: Value::Object(Map::new()), origins: BTreeMap::new(), base, token_address: None }
    }

    /// The sources of everything at or under `path`, joined for a message.
    pub fn source_of(&self, path: &[String]) -> Option<String> {
        sources_under(&self.origins, path)
    }
}

/// The distinct sources at or under `path`, or of the nearest value above it.
pub fn sources_under(origins: &BTreeMap<Vec<String>, Source>, path: &[String]) -> Option<String> {
    let mut found: Vec<&Source> = origins.iter().filter(|(at, _)| at.starts_with(path)).map(|(_, source)| source).collect();
    if found.is_empty() {
        found = origins.iter().filter(|(at, _)| path.starts_with(at)).map(|(_, source)| source).collect();
    }
    found.sort();
    found.dedup();
    (!found.is_empty()).then(|| found.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "))
}

/// Reads a configuration file. A missing file is `None` unless it was named
/// explicitly.
pub fn read_file(path: &Path, explicit: bool, problems: &mut Vec<Problem>) -> Option<Layer> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !explicit => return None,
        Err(error) => {
            problems.push(Problem::file(path, format!("cannot be read: {error}")));
            return None;
        }
    };
    let options = serde_saphyr::options! { with_snippet: false, strict_booleans: true };
    let value: Value = match serde_saphyr::from_str_with_options(&text, options) {
        Ok(value) => value,
        Err(error) => {
            // Without the parser's own message, which can quote the file.
            let at = error.location().map(|at| format!(" at line {}, column {}", at.line(), at.column())).unwrap_or_default();
            let twice = error.without_snippet().to_string().contains("duplicate mapping key");
            let why = if twice { ": a setting is given twice" } else { "" };
            problems.push(Problem::file(path, format!("is not valid YAML{at}{why}")));
            return None;
        }
    };
    let value = match value {
        Value::Null => Value::Object(Map::new()),
        value @ Value::Object(_) => value,
        _ => {
            problems.push(Problem::file(path, "must be a mapping of settings".to_owned()));
            return None;
        }
    };
    let base = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut origins = BTreeMap::new();
    leaves(&value, &mut Vec::new(), &mut |at| {
        origins.insert(at.to_vec(), Source::File(path.to_path_buf()));
    });
    Some(Layer { value, origins, base, token_address: None })
}

/// The environment layer: only the derived variables and documented aliases
/// are read, so other `VAULT_KEYRING_` variables never fail start-up.
pub fn from_env(schema: &Schema, inputs: &Inputs, problems: &mut Vec<Problem>) -> Layer {
    let mut layer = Layer::empty(inputs.cwd.clone());
    for setting in &schema.settings {
        let found = std::iter::once(&setting.env).chain(&setting.aliases).find_map(|name| inputs.env.get(name).map(|value| (name, value)));
        if let Some((name, raw)) = found {
            let source = Source::Env(name.clone());
            match parse(setting.kind, raw) {
                Ok(value) => {
                    insert(&mut layer.value, &setting.path, value);
                    layer.origins.insert(setting.path.clone(), source);
                }
                Err(expected) => problems.push(Problem::new(&setting.path, Some(source.to_string()), expected)),
            }
        }
    }
    // `BAO_TOKEN` and `VAULT_TOKEN` stand for a token `auth` mapping, unless a
    // derived variable already set that mapping.
    for path in schema.token_alias_paths() {
        if layer.origins.keys().any(|at| at.starts_with(&path)) {
            continue;
        }
        let tokens = schema.token_aliases(&path);
        let found = tokens.iter().enumerate().find_map(|(at, name)| inputs.env.get(name).map(|value| (at, name, value)));
        if let Some((at, name, token)) = found {
            // The aliases of the address are in the same order.
            let address =
                schema.settings.iter().find(|setting| setting.path == vault_address_path()).and_then(|setting| setting.aliases.get(at));
            layer.token_address = address.and_then(|name| inputs.env.get(name).map(|value| (value.clone(), Source::Env(name.clone()))));
            let auth = serde_json::json!({ "mode": "token", "token": { "value": token } });
            insert(&mut layer.value, &path, auth);
            for leaf in [&["mode"][..], &["token", "value"][..]] {
                let at = path.iter().cloned().chain(leaf.iter().map(|segment| (*segment).to_owned())).collect();
                layer.origins.insert(at, Source::Env(name.clone()));
            }
        }
    }
    layer
}

/// A setting given on the command line, by flag name without dashes. A
/// boolean flag's value is `true`, or `false` for its `--no-` form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GivenFlag {
    pub name: String,
    pub value: String,
}

/// The command-line layer.
pub fn from_flags(schema: &Schema, inputs: &Inputs, problems: &mut Vec<Problem>) -> Layer {
    let mut layer = Layer::empty(inputs.cwd.clone());
    for flag in &inputs.flags {
        let Some(setting) = schema.setting_for_flag(&flag.name) else {
            problems.push(Problem::new(&[], Some(Source::Flag(flag.name.clone()).to_string()), "is not a setting".to_owned()));
            continue;
        };
        match parse(setting.kind, &flag.value) {
            Ok(value) => {
                insert(&mut layer.value, &setting.path, value);
                layer.origins.insert(setting.path.clone(), Source::Flag(flag.name.clone()));
            }
            Err(expected) => problems.push(Problem::new(&setting.path, Some(Source::Flag(flag.name.clone()).to_string()), expected)),
        }
    }
    layer
}

fn parse(kind: Kind, raw: &str) -> Result<Value, String> {
    match kind {
        Kind::String => Ok(Value::String(raw.to_owned())),
        Kind::Bool => match raw {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err("expected `true` or `false`".to_owned()),
        },
        Kind::StringList => match serde_json::from_str::<Vec<String>>(raw) {
            Ok(items) => Ok(Value::Array(items.into_iter().map(Value::String).collect())),
            Err(_) => Err("expected a JSON array of strings, such as [\"a\", \"b\"]".to_owned()),
        },
    }
}

/// Sets `value` at `path`, creating mappings on the way.
pub fn insert(root: &mut Value, path: &[String], value: Value) {
    let mut current = root;
    for segment in &path[..path.len() - 1] {
        let object = current.as_object_mut().expect("only mappings are walked through");
        current = object.entry(segment.clone()).or_insert_with(|| Value::Object(Map::new()));
    }
    current.as_object_mut().expect("only mappings are walked through").insert(path[path.len() - 1].clone(), value);
}

/// Calls `visit` with the path of every scalar and list.
pub fn leaves(value: &Value, path: &mut Vec<String>, visit: &mut dyn FnMut(&[String])) {
    match value {
        Value::Object(object) => {
            for (key, child) in object {
                path.push(key.clone());
                leaves(child, path, visit);
                path.pop();
            }
        }
        _ => visit(path),
    }
}

/// Calls `visit` for every value the schema describes, outermost first.
pub fn visit<'a>(
    schema: &'a Schema,
    view: &View<'a>,
    value: &mut Value,
    path: &mut Vec<String>,
    visit_node: &mut dyn FnMut(&View<'a>, &mut Value, &[String]),
) {
    visit_node(view, value, path);
    if let Value::Object(object) = value {
        for (key, child) in object.iter_mut() {
            if let Some(child_view) = schema.child(view, key) {
                path.push(key.clone());
                visit(schema, &child_view, child, path, visit_node);
                path.pop();
            }
        }
    }
}

const SOURCES: [&str; 3] = ["value", "file", "command"];

/// Validates one layer against the schema on its own, so a broken lower
/// layer is never hidden by a higher one.
pub fn check(schema: &Schema, layer: &mut Layer, problems: &mut Vec<Problem>) {
    let mut explained = Vec::<Vec<String>>::new();
    // What is wrong with an address that the schema's pattern lets through.
    let mut addresses = Vec::<(Vec<String>, String)>::new();
    // Schema errors, each with its path and whether it is a `oneOf` failure,
    // filtered once every secret and `auth` mapping has been explained.
    let mut found = Vec::<(Vec<String>, bool, String)>::new();
    let mut value = std::mem::take(&mut layer.value);
    visit(schema, &schema.view(&schema.root), &mut value, &mut Vec::new(), &mut |view, value, path| match schema.unit(view) {
        Unit::Secret => {
            explained.push(path.to_vec());
            let Some(object) = value.as_object() else { return };
            let allowed: Vec<&str> = SOURCES.into_iter().filter(|source| schema.child(view, source).is_some()).collect();
            let given: Vec<&str> = allowed.iter().copied().filter(|source| object.contains_key(*source)).collect();
            let message = match given.as_slice() {
                [] => format!("sets no source: give one of {}", quoted(&allowed, "or")),
                [_] => return,
                _ => format!("sets {}: a secret takes exactly one source", quoted(&given, "and")),
            };
            problems.push(Problem::new(path, layer.source_of(path), message));
        }
        Unit::Auth => {
            explained.push(path.to_vec());
            // The schema can only say that no `oneOf` branch matched; the
            // branch the `mode` names says what is wrong.
            let Some(mode) = value.get("mode").and_then(Value::as_str) else { return };
            let Some(branch) = view.branch_for_mode(mode) else { return };
            let mut sub = serde_json::json!({ "$ref": format!("#/$defs/vault-auth/oneOf/{branch}") });
            sub["$defs"] = schema.root["$defs"].clone();
            let validator = jsonschema::draft202012::options().build(&sub).expect("the committed schema compiles");
            for error in validator.iter_errors(value) {
                let at: Vec<String> = path.iter().cloned().chain(segments(error.instance_path())).collect();
                let holder = if at == path { view.branch(branch).map(|node| schema.view(node)) } else { schema.at(&at) };
                found.push((at, is_one_of(&error), describe(schema, holder, &error)));
            }
        }
        _ if view.is("vault-address") => {
            if let Some(Err(message)) = value.as_str().map(VaultAddress::parse) {
                addresses.push((path.to_vec(), message));
            }
        }
        _ => {}
    });
    for error in schema.validator.iter_errors(&value) {
        let path: Vec<String> = segments(error.instance_path()).collect();
        let message = describe(schema, schema.at(&path), &error);
        found.push((path, is_one_of(&error), message));
    }
    for (path, message) in addresses {
        if !found.iter().any(|(at, ..)| *at == path) {
            found.push((path, false, message));
        }
    }
    // The address of the token's variable, unless it is the layer's address.
    if let Some((address, source)) = &layer.token_address
        && layer.origins.get(&vault_address_path()) != Some(source)
        && let Err(message) = VaultAddress::parse(address)
    {
        problems.push(Problem::new(&vault_address_path(), Some(source.to_string()), message));
    }
    for (path, one_of, message) in found {
        if !(one_of && explained.contains(&path)) {
            let source = layer.source_of(&path);
            problems.push(Problem::new(&shown(schema, &value, path), source, message));
        }
    }
    layer.value = value;
}

/// A path for a message: positions in lists, and names that the schema has.
fn shown(schema: &Schema, value: &Value, path: Vec<String>) -> Vec<String> {
    let mut at = Some(value);
    path.into_iter()
        .map(|name| {
            let position = at.is_some_and(Value::is_array);
            at = at.and_then(|value| if position { value.get(name.parse::<usize>().ok()?) } else { value.get(&name) });
            if position || schema.knows(&name) { name } else { "<name>".to_owned() }
        })
        .collect()
}

/// What is wrong, without quoting the file: in a malformed one a token can be
/// anywhere, and a missing space makes it a part of a setting's name. `holder`
/// is the schema of the mapping or value that the error is about.
fn describe(schema: &Schema, holder: Option<View<'_>>, error: &jsonschema::ValidationError<'_>) -> String {
    if !matches!(error.kind(), ValidationErrorKind::AdditionalProperties { .. }) {
        return error.masked().to_string();
    }
    let names: Vec<&str> = holder.map(|view| schema.children(&view).into_iter().map(|(name, _)| name).collect()).unwrap_or_default();
    let are = if names.len() == 1 { "the only setting is" } else { "the settings are" };
    format!("holds a setting that does not exist here: {are} {}", quoted(&names, "and"))
}

fn is_one_of(error: &jsonschema::ValidationError<'_>) -> bool {
    matches!(error.kind(), ValidationErrorKind::OneOfNotValid { .. } | ValidationErrorKind::OneOfMultipleValid { .. })
}

fn quoted(names: &[&str], conjunction: &str) -> String {
    let names: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
    match names.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} {conjunction} {last}", init.join(", ")),
    }
}

fn segments(location: &jsonschema::paths::Location) -> impl Iterator<Item = String> + '_ {
    location.into_iter().map(|segment| segment.to_string())
}

/// Expands `~/` and makes relative paths absolute against the layer's base:
/// path values, a command's program when it holds a separator, and a Unix
/// socket address.
pub fn resolve_paths(schema: &Schema, layer: &mut Layer, home: Option<&Path>) {
    let base = layer.base.clone();
    let resolve = |text: &str| -> String { absolute(&expand(text, home), &base).to_string_lossy().into_owned() };
    let resolve_address = |address: &mut String| {
        if let Some(path) = address.strip_prefix("unix://")
            && !path.is_empty()
        {
            *address = format!("unix://{}", clean(Path::new(&resolve(path))).display());
        }
    };
    if let Some((address, _)) = &mut layer.token_address {
        resolve_address(address);
    }
    visit(schema, &schema.view(&schema.root), &mut layer.value, &mut Vec::new(), &mut |view, value, _| {
        if view.is("command") {
            if let Some(Value::String(program)) = value.get_mut(0)
                && program.contains('/')
            {
                *program = resolve(program);
            }
        } else if view.is("vault-address") {
            if let Value::String(address) = value {
                resolve_address(address);
            }
        } else if view.is("path")
            && let Value::String(path) = value
        {
            *path = resolve(path);
        }
    });
}

fn expand(text: &str, home: Option<&Path>) -> PathBuf {
    match (text.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(text),
    }
}

/// Joins a relative path to `base`. Collecting the components drops `.`
/// and keeps `..`, which only a socket address is cleaned of.
fn absolute(path: &Path, base: &Path) -> PathBuf {
    if path.is_absolute() { path.components().collect() } else { base.join(path).components().collect() }
}

/// Cleans a path lexically, without following symbolic links.
pub fn clean(path: &Path) -> PathBuf {
    let mut cleaned = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !cleaned.pop() {
                    cleaned.push("..");
                }
            }
            other => cleaned.push(other),
        }
    }
    cleaned
}
