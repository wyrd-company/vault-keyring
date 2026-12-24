//! Merging layers, lowest precedence first, keeping where each value came
//! from and which server each OpenBao `auth` mapping is bound to.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::layer::{Layer, Source, leaves, visit};
use super::schema::{Schema, Unit, View};
use crate::vault::VaultAddress;

/// The configuration after merging, before it is checked as a whole.
#[derive(Debug, Default)]
pub struct Merged {
    pub value: Value,
    pub origins: BTreeMap<Vec<String>, Source>,
    /// The server in effect where each `auth` mapping was declared, by the
    /// mapping's path. `None` is an unbound mapping, declared with no server
    /// in effect.
    pub bindings: BTreeMap<Vec<String>, Binding>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    /// The server, normalised; `None` when no server was in effect.
    pub server: Option<String>,
    /// The address as written, for messages.
    pub address: Option<String>,
    pub source: Option<Source>,
}

/// The path of the top-level OpenBao block.
pub fn vault_path() -> Vec<String> {
    vec!["vault".to_owned()]
}

impl Merged {
    pub fn new() -> Merged {
        Merged { value: Value::Object(Map::new()), ..Merged::default() }
    }

    pub fn merge(&mut self, schema: &Schema, layer: &Layer) {
        merge_into(schema, &schema.view(&schema.root), &mut self.value, &layer.value, &mut Vec::new(), &mut |path| {
            self.origins.retain(|at, _| !at.starts_with(path));
            self.bindings.retain(|at, _| !at.starts_with(path));
            for (at, source) in layer.origins.range(path.to_vec()..) {
                if !at.starts_with(path) {
                    break;
                }
                self.origins.insert(at.clone(), source.clone());
            }
        });
        let mut declared = Vec::new();
        visit(schema, &schema.view(&schema.root), &mut layer.value.clone(), &mut Vec::new(), &mut |view, _, path| {
            if schema.unit(view) == Unit::Auth {
                declared.push(path.to_vec());
            }
        });
        // An `auth` mapping is bound to the server in effect in the layer
        // that declared it: its own block's address in that layer, or else
        // the top-level address merged up to that layer.
        for path in declared {
            let block = &path[..path.len() - 1];
            let mut own = block.to_vec();
            own.push("address".to_owned());
            let address_path = if lookup(&layer.value, &own).is_some() || block == vault_path() {
                own
            } else {
                [vault_path(), vec!["address".to_owned()]].concat()
            };
            let address = lookup(&self.value, &address_path).and_then(Value::as_str).map(str::to_owned);
            let server = address.as_deref().and_then(|address| VaultAddress::parse(address).ok()).map(|address| address.server_id());
            let source = self.origins.get(&address_path).cloned();
            self.bindings.insert(path, Binding { server, address, source });
        }
    }

    /// Fills in the schema's defaults where no layer set a value.
    pub fn apply_defaults(&mut self, schema: &Schema) {
        for (path, default) in schema.defaults() {
            if lookup(&self.value, &path).is_none() {
                super::layer::insert(&mut self.value, &path, default.clone());
                let mut paths = Vec::new();
                leaves(&default, &mut path.clone(), &mut |at| paths.push(at.to_vec()));
                if paths.is_empty() || matches!(default, Value::Object(ref object) if object.is_empty()) {
                    paths.push(path.clone());
                }
                for at in paths {
                    self.origins.insert(at, Source::Default);
                }
            }
        }
    }
}

/// Merges `layer` into `target`: mappings key by key; secrets, `auth`
/// mappings, scalars and lists replaced whole. `replaced` is called with the
/// path of each value replaced.
fn merge_into<'a>(
    schema: &'a Schema,
    view: &View<'a>,
    target: &mut Value,
    layer: &Value,
    path: &mut Vec<String>,
    replaced: &mut dyn FnMut(&[String]),
) {
    let Value::Object(layer) = layer else { return };
    if !target.is_object() {
        *target = Value::Object(Map::new());
    }
    let target = target.as_object_mut().expect("made a mapping above");
    for (key, value) in layer {
        path.push(key.clone());
        let child = schema.child(view, key);
        let unit = child.as_ref().map_or(Unit::Leaf, |child| schema.unit(child));
        match (unit, child) {
            (Unit::Mapping, Some(child)) if value.is_object() => {
                merge_into(schema, &child, target.entry(key.clone()).or_insert(Value::Null), value, path, replaced);
            }
            _ => {
                target.insert(key.clone(), value.clone());
                replaced(path);
            }
        }
        path.pop();
    }
}

/// The value at `path`, if there is one.
pub fn lookup<'a>(value: &'a Value, path: &[String]) -> Option<&'a Value> {
    path.iter().try_fold(value, |current, segment| current.as_object()?.get(segment))
}
