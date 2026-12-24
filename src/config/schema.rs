//! The JSON Schema in `docs/specifications/`, and what the loader derives
//! from it: the settings exposed as environment variables and flags, where
//! OpenBao authentication and its secrets sit, which settings are required,
//! and the defaults.

use std::sync::OnceLock;

use serde_json::{Map, Value};

const TEXT: &str = include_str!("../../docs/specifications/configuration.schema.json");

/// The prefix of every derived environment variable.
pub const ENV_PREFIX: &str = "VAULT_KEYRING_";

/// The schema, compiled.
pub struct Schema {
    pub root: Value,
    pub validator: jsonschema::Validator,
    pub settings: Vec<Setting>,
}

/// The kind of value a setting holds, which decides how an environment
/// variable or flag is parsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    String,
    Bool,
    /// A list of strings, written as a JSON array in the environment and on
    /// the command line.
    StringList,
}

/// A setting exposed in the environment and, unless it is a literal secret,
/// on the command line. Names are derived from the YAML path.
#[derive(Clone, Debug)]
pub struct Setting {
    pub path: Vec<String>,
    pub kind: Kind,
    /// `VAULT_KEYRING_` and the path in upper snake case.
    pub env: String,
    /// Documented cross-tool aliases, lowest precedence last.
    pub aliases: Vec<String>,
    /// The flag name without its leading dashes; `None` for a literal secret.
    pub flag: Option<String>,
    pub description: Option<String>,
}

impl Setting {
    /// The flags this setting derives, without leading dashes: none for a
    /// literal secret, and a `no-` form beside a boolean's.
    pub fn flags(&self) -> Vec<String> {
        match &self.flag {
            Some(flag) if self.kind == Kind::Bool => vec![flag.clone(), format!("no-{flag}")],
            Some(flag) => vec![flag.clone()],
            None => Vec::new(),
        }
    }
}

/// What the merge does with a value at some path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    /// A mapping that merges key by key.
    Mapping,
    /// A secret's source mapping, replaced whole.
    Secret,
    /// An OpenBao `auth` mapping, replaced whole and bound to a server.
    Auth,
    /// A scalar or a list, replaced whole.
    Leaf,
}

impl Schema {
    pub fn get() -> &'static Schema {
        static SCHEMA: OnceLock<Schema> = OnceLock::new();
        SCHEMA.get_or_init(Schema::compile)
    }

    fn compile() -> Schema {
        let root: Value = serde_json::from_str(TEXT).expect("the committed schema is JSON");
        let validator = jsonschema::draft202012::options().build(&root).expect("the committed schema compiles");
        let mut schema = Schema { root, validator, settings: Vec::new() };
        let mut settings = Vec::new();
        schema.derive(&schema.view(&schema.root), &mut Vec::new(), &mut settings);
        schema.settings = settings;
        schema
    }

    /// A node with its `$ref` chain followed.
    pub fn view<'a>(&'a self, node: &'a Value) -> View<'a> {
        let mut parts = Vec::new();
        let mut defs = Vec::new();
        let mut current = node;
        while let Some(object) = current.as_object() {
            parts.push(object);
            let Some(Value::String(reference)) = object.get("$ref") else { break };
            let name = reference.strip_prefix("#/$defs/").expect("the schema refers only to its own $defs");
            defs.push(name);
            current = &self.root["$defs"][name];
        }
        View { parts, defs }
    }

    /// The schema of one property of an object, looking into `oneOf`
    /// branches too, or of a map entry.
    pub fn child<'a>(&'a self, view: &View<'a>, name: &str) -> Option<View<'a>> {
        if let Some(node) = view.properties().find_map(|properties| properties.get(name)) {
            return Some(self.view(node));
        }
        let entry = if name.parse::<usize>().is_ok() { view.get("items") } else { view.get("additionalProperties") };
        entry.filter(|node| node.is_object()).map(|node| self.view(node))
    }

    /// Whether a name is one of the schema's own.
    pub fn knows(&self, name: &str) -> bool {
        fn defines(node: &Value, name: &str) -> bool {
            match node {
                Value::Object(object) => {
                    object.get("properties").is_some_and(|properties| properties.get(name).is_some())
                        || object.values().any(|child| defines(child, name))
                }
                Value::Array(items) => items.iter().any(|child| defines(child, name)),
                _ => false,
            }
        }
        defines(&self.root, name)
    }

    /// Every named property of an object, the object's own first, then each
    /// `oneOf` branch's, each name once.
    pub fn children<'a>(&'a self, view: &View<'a>) -> Vec<(&'a str, View<'a>)> {
        let mut seen = Vec::<&str>::new();
        let mut children = Vec::new();
        for properties in view.properties() {
            for (name, node) in properties {
                if !seen.contains(&name.as_str()) {
                    seen.push(name);
                    children.push((name.as_str(), self.view(node)));
                }
            }
        }
        children
    }

    /// The view at a path from the root, if the schema defines it.
    pub fn at<'a>(&'a self, path: &[String]) -> Option<View<'a>> {
        let mut view = self.view(&self.root);
        for segment in path {
            view = self.child(&view, segment)?;
        }
        Some(view)
    }

    pub fn unit(&self, view: &View<'_>) -> Unit {
        if view.is("secret") {
            Unit::Secret
        } else if view.is("vault-auth") {
            Unit::Auth
        } else if view.get("properties").is_some() || matches!(view.get("additionalProperties"), Some(Value::Object(_))) {
            Unit::Mapping
        } else {
            Unit::Leaf
        }
    }

    /// The paths a merged configuration must hold, marked `x-vault-keyring-required`.
    pub fn required(&self) -> Vec<Vec<String>> {
        let mut required = Vec::new();
        self.walk_mappings(&self.view(&self.root), &mut Vec::new(), &mut |path, view| {
            if view.get("x-vault-keyring-required") == Some(&Value::Bool(true)) {
                required.push(path.to_vec());
            }
        });
        required
    }

    /// The defaults of settings outside secrets and `auth` mappings.
    pub fn defaults(&self) -> Vec<(Vec<String>, Value)> {
        let mut defaults = Vec::new();
        self.walk_mappings(&self.view(&self.root), &mut Vec::new(), &mut |path, view| {
            if let Some(default) = view.get("default") {
                defaults.push((path.to_vec(), default.clone()));
            }
        });
        defaults
    }

    /// Calls `visit` for every property reachable through plain mappings,
    /// without entering secrets, `auth` mappings or maps.
    fn walk_mappings<'a>(&'a self, view: &View<'a>, path: &mut Vec<String>, visit: &mut dyn FnMut(&[String], &View<'a>)) {
        for (name, child) in self.children(view) {
            path.push(name.to_owned());
            visit(path, &child);
            if self.unit(&child) == Unit::Mapping && child.get("properties").is_some() {
                self.walk_mappings(&child, path, visit);
            }
            path.pop();
        }
    }

    fn derive(&self, view: &View<'_>, path: &mut Vec<String>, settings: &mut Vec<Setting>) {
        let in_secret = view.is("secret");
        for (name, child) in self.children(view) {
            path.push(name.to_owned());
            if child.get("items").is_some_and(|items| items["type"] != "string") {
                // A list of mappings, such as the shared stores, is kept in files.
            } else if self.unit(&child) != Unit::Leaf {
                self.derive(&child, path, settings);
            } else {
                let kind = match child.get("type").and_then(Value::as_str) {
                    Some("boolean") => Kind::Bool,
                    Some("array") => Kind::StringList,
                    _ => Kind::String,
                };
                let env = format!("{ENV_PREFIX}{}", path.join("_").replace('-', "_").to_uppercase());
                let flag = (!(in_secret && name == "value")).then(|| path.join("-"));
                let aliases = string_list(child.get("x-vault-keyring-aliases"));
                let description = child.get("description").and_then(Value::as_str).map(str::to_owned);
                settings.push(Setting { path: path.clone(), kind, env, aliases, flag, description });
            }
            path.pop();
        }
    }

    /// The setting a flag name sets, without its leading dashes.
    pub fn setting_for_flag(&self, flag: &str) -> Option<&Setting> {
        self.settings.iter().find(|setting| setting.flag.as_deref() == Some(flag))
    }

    /// The environment variables that alias an `auth` mapping to a token.
    pub fn token_aliases(&self, path: &[String]) -> Vec<String> {
        self.at(path).map(|view| string_list(view.get("x-vault-keyring-token-aliases"))).unwrap_or_default()
    }

    /// The paths of `auth` mappings that have token aliases.
    pub fn token_alias_paths(&self) -> Vec<Vec<String>> {
        let mut paths = Vec::new();
        self.walk_mappings(&self.view(&self.root), &mut Vec::new(), &mut |path, view| {
            if view.get("x-vault-keyring-token-aliases").is_some() {
                paths.push(path.to_vec());
            }
        });
        paths
    }
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

/// A schema node seen through its `$ref` chain: its own keywords first, then
/// each target's.
pub struct View<'a> {
    parts: Vec<&'a Map<String, Value>>,
    defs: Vec<&'a str>,
}

impl<'a> View<'a> {
    pub fn get(&self, keyword: &str) -> Option<&'a Value> {
        self.parts.iter().find_map(|part| part.get(keyword))
    }

    /// Whether the node is, or refers to, the named definition.
    pub fn is(&self, def: &str) -> bool {
        self.defs.contains(&def)
    }

    /// The `properties` of the node and of each of its `oneOf` branches.
    fn properties(&self) -> impl Iterator<Item = &'a Map<String, Value>> + '_ {
        let own = self.get("properties").and_then(Value::as_object);
        let branches =
            self.get("oneOf").and_then(Value::as_array).into_iter().flatten().filter_map(|branch| branch.get("properties")?.as_object());
        own.into_iter().chain(branches)
    }

    /// A `oneOf` branch, by index.
    pub fn branch(&self, index: usize) -> Option<&'a Value> {
        self.get("oneOf")?.get(index)
    }

    /// The `oneOf` branch whose `mode` is `mode`, by index.
    pub fn branch_for_mode(&self, mode: &str) -> Option<usize> {
        self.get("oneOf")?.as_array()?.iter().position(|branch| branch["properties"]["mode"]["const"] == mode)
    }
}
