//! Loading the configuration: `docs/specifications/configuration.yml`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;
use tempfile::TempDir;
use vault_keyring::config::{self, Config, GivenFlag, Inputs, Kind, SecretSource};
use vault_keyring::vault::{VaultAddress, VaultAuth};

const MINIMAL: &str = "
vault: { address: 'unix:///run/openbao/bao.sock', auth: { mode: none } }
private: { mount: kv, path: keyrings/machines/sample }
";

/// A machine's directories, with the system and user files that a test gives.
struct Machine {
    dir: TempDir,
    inputs: Inputs,
}

impl Machine {
    fn new(system: Option<&str>, user: Option<&str>) -> Machine {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let inputs = Inputs { cwd: root.join("cwd"), home: Some(root.join("home")), system_dir: root.join("etc"), ..Inputs::default() };
        let machine = Machine { dir, inputs };
        for (path, text) in [("etc/config.yml", system), ("home/.config/vault-keyring/config.yml", user)] {
            if let Some(text) = text {
                machine.write(path, text);
            }
        }
        machine
    }

    fn write(&self, path: &str, text: &str) -> PathBuf {
        let path = self.dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    fn env(mut self, name: &str, value: &str) -> Machine {
        self.inputs.env.insert(name.to_owned(), value.to_owned());
        self
    }

    fn flag(mut self, name: &str, value: &str) -> Machine {
        self.inputs.flags.push(GivenFlag { name: name.to_owned(), value: value.to_owned() });
        self
    }

    fn load(&self) -> Config {
        config::load(&self.inputs).unwrap_or_else(|problems| panic!("{problems}")).0
    }

    fn problems(&self) -> String {
        config::load(&self.inputs).expect_err("the configuration is refused").to_string()
    }
}

fn user(text: &str) -> Machine {
    Machine::new(None, Some(text))
}

fn with(extra: &str) -> String {
    format!("{MINIMAL}{extra}")
}

#[test]
fn the_committed_example_loads() {
    let mut machine = Machine::new(None, None);
    machine.inputs.config_path = Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/user/examples/config.yml"));
    let config = machine.load();
    assert_eq!(config.shared[0].name, "alice");
    assert_eq!((config.idle_timeout, config.request_timeout), (Duration::from_secs(60), Duration::from_secs(5)));
}

#[test]
fn the_smallest_configuration_has_no_shared_store_and_the_documented_defaults() {
    let config = user(MINIMAL).load();
    assert_eq!(config.vault.address, VaultAddress::Unix("/run/openbao/bao.sock".into()));
    assert!(matches!(config.vault.auth, VaultAuth::None));
    assert_eq!(config.private.path, "keyrings/machines/sample");
    assert!(config.shared.is_empty());
    assert_eq!((config.idle_timeout, config.request_timeout), (Duration::from_secs(60), Duration::from_secs(5)));
}

#[test]
fn each_layer_overrides_the_one_below_it() {
    let machine = Machine::new(Some(&with("idle-timeout: 1s\nrequest-timeout: 1s")), Some("idle-timeout: 2s"));
    assert_eq!(machine.load().idle_timeout, Duration::from_secs(2));
    let machine = machine.env("VAULT_KEYRING_IDLE_TIMEOUT", "3s");
    assert_eq!(machine.load().idle_timeout, Duration::from_secs(3));
    let machine = machine.flag("idle-timeout", "4s");
    assert_eq!((machine.load().idle_timeout, machine.load().request_timeout), (Duration::from_secs(4), Duration::from_secs(1)));
}

#[test]
fn an_explicit_file_replaces_the_default_ones_and_has_to_exist() {
    let mut machine = user("idle-timeout: broken");
    machine.inputs.config_path = Some(machine.write("cwd/other.yml", MINIMAL));
    machine.load();
    machine.inputs.config_path = Some("missing.yml".into());
    assert!(machine.problems().contains("missing.yml: cannot be read"), "{}", machine.problems());
}

#[test]
fn a_registered_process_is_checked_without_the_shell_s_settings() {
    let machine = user("private: { mount: kv, path: a }").env("BAO_ADDR", "unix:///s").env("VAULT_KEYRING_VAULT_AUTH_MODE", "none");
    machine.load();
    let files_only = Machine { inputs: machine.inputs.files_only(), dir: machine.dir };
    let problems = files_only.problems();
    assert!(problems.contains("vault.address: is required") && problems.contains("vault.auth: is required"), "{problems}");
}

#[test]
fn everything_missing_or_wrong_is_reported_together_with_where_it_came_from() {
    let problems = Machine::new(None, None).problems();
    for setting in ["vault.address", "vault.auth", "private.mount", "private.path"] {
        assert!(problems.contains(&format!("{setting}: is required")), "{problems}");
    }
    let machine = Machine::new(Some("idle_timeout: 5s"), Some(&with("request-timeout: 5"))).env("VAULT_KEYRING_PRIVATE_PATH", "/a");
    let problems = machine.problems();
    for expected in [
        "the settings are `idle-timeout`, `private`, `request-timeout`, `shared` and `vault`",
        "etc/config.yml",
        "request-timeout (from file",
        "private.path (from environment variable VAULT_KEYRING_PRIVATE_PATH)",
    ] {
        assert!(problems.contains(expected), "{expected} is not in: {problems}");
    }
}

#[test]
fn shared_stores_need_rules_and_a_name_and_place_of_their_own() {
    let shared = |stores: serde_json::Value| user(&with(&format!("shared: {stores}")));
    let store = |name: &str, path: &str| json!({ "name": name, "mount": "kv", "path": path, "match": [{ "service": "gh:*" }] });
    assert_eq!(shared(json!([store("a", "a"), store("b", "b")])).load().shared.len(), 2);
    for (stores, expected) in [
        (json!([store("a", "a"), store("a", "b")]), "same name as the shared store at position 0"),
        (json!([store("a", "a"), store("b", "a")]), "same mount and path as the shared store at position 0"),
        (json!([store("a", "keyrings/machines/sample")]), "same mount and path as the private store"),
        (json!([{ "name": "a", "mount": "kv", "path": "a", "match": [] }]), "shared.0.match"),
        (json!([{ "name": "a", "mount": "kv", "path": "a", "match": [{}] }]), "shared.0.match.0"),
        (json!([store("a", "a/../b")]), "shared.0.path"),
    ] {
        let problems = shared(stores).problems();
        assert!(problems.contains(expected), "{expected} is not in: {problems}");
    }
}

#[test]
fn a_token_comes_from_one_source_and_is_never_shown() {
    let auth = |token: &str| {
        format!("vault: {{ address: 'https://bao.test', auth: {{ mode: token, token: {token} }} }}\nprivate: {{ mount: kv, path: a }}")
    };
    let machine = user(&auth("{ file: ./token }"));
    let VaultAuth::Token(token) = machine.load().vault.auth else { panic!("a token is configured") };
    let expected = machine.dir.path().join("home/.config/vault-keyring/token");
    assert!(matches!(token.source, SecretSource::File(path) if path == expected));

    let problems = user(&auth("{ file: a, command: [b] }")).problems();
    assert!(problems.contains("a secret takes exactly one source"), "{problems}");
    assert!(user(&auth("{}")).problems().contains("sets no source"));

    let machine = user(&auth("{ value: hunter2 }"));
    let (config, effective) = config::load(&machine.inputs).unwrap();
    let shown = format!("{config:?} {effective:?} {}", effective.redacted());
    assert!(!shown.contains("hunter2") && shown.contains("<redacted>"), "{shown}");
}

#[test]
fn the_openbao_variables_are_aliases_in_their_documented_order() {
    let machine = user("private: { mount: kv, path: a }").env("VAULT_ADDR", "http://vault.test").env("VAULT_TOKEN", "v");
    assert_eq!(machine.load().vault.address.to_string(), "http://vault.test/");
    let machine = machine.env("BAO_ADDR", "http://bao.test").env("BAO_TOKEN", "b");
    let VaultAuth::Token(token) = machine.load().vault.auth else { panic!("a token is configured") };
    assert!(matches!(token.source, SecretSource::Value(value) if value.expose() == "b"));
    assert_eq!(machine.load().vault.address.to_string(), "http://bao.test/");
    let machine = user(MINIMAL).env("BAO_ADDR", "http://bao.test").env("VAULT_KEYRING_VAULT_AUTH_MODE", "none");
    assert_eq!(machine.load().vault.address.to_string(), "http://bao.test/");
    assert_eq!(machine.env("VAULT_KEYRING_VAULT_ADDRESS", "http://own.test").load().vault.address.to_string(), "http://own.test/");
}

#[test]
fn credentials_are_never_sent_to_a_server_they_were_not_set_for() {
    let token = "vault: { address: 'https://one.test', auth: { mode: token, token: { file: a } } }\nprivate: { mount: kv, path: a }";
    let problems = user(token).env("BAO_ADDR", "https://two.test").problems();
    assert!(problems.contains("is for the server that file ") && problems.contains("from environment variable BAO_ADDR"), "{problems}");
    let problems = user("vault: { auth: { mode: none } }\nprivate: { mount: kv, path: a }").env("BAO_ADDR", "https://two.test").problems();
    assert!(problems.contains("was set where no server was in effect"), "{problems}");
    user(token).env("BAO_ADDR", "https://ONE.test:443/").load();
}

#[test]
fn a_token_variable_goes_only_to_the_server_of_its_own_pair() {
    let machine = || user("private: { mount: kv, path: a }").env("VAULT_TOKEN", "v");
    let problems = machine().env("VAULT_ADDR", "http://vault.test").env("BAO_ADDR", "http://bao.test").problems();
    assert!(problems.contains("is for the server that environment variable VAULT_ADDR names"), "{problems}");
    assert!(problems.contains("from environment variable BAO_ADDR"), "{problems}");
    machine().env("VAULT_ADDR", "http://bao.test/").env("BAO_ADDR", "http://bao.test").load();
    // Alone, it is for the server in effect.
    machine().env("BAO_ADDR", "http://bao.test").load();
}

#[test]
fn a_token_that_is_out_of_place_is_not_repeated_in_a_problem() {
    let private = "private: { mount: kv, path: a }";
    for text in [
        format!("vault:\n  - address: http://bao.test\n    auth: {{ mode: token, token: {{ value: hunter2 }} }}\n{private}"),
        format!("vault: {{ address: {{ token: hunter2 }} }}\n{private}"),
        format!("vault: {{ address: http://bao.test, auth: hunter2 }}\n{private}"),
        "private: [hunter2]".to_owned(),
        // One long string, for want of a line break or a space.
        format!("vault: address=http://bao.test token=hunter2\n{private}"),
        format!("vault:\n  auth:{{mode:token,token:{{value:hunter2}}}}\n{private}"),
        "vault: { address: hunter2 }\nprivate: { mount: 'hunter2 ', path: hunter2/ }\nidle-timeout: hunter2".to_owned(),
        "hunter2".to_owned(),
        // A missing space makes the token a part of a name.
        format!("vault: {{ address: http://bao.test, auth: {{ mode: token, token: {{value:hunter2}} }} }}\n{private}"),
        format!("vault: {{ hunter2, hunter2 }}\n{private}"),
        format!("vault: {{ address: http://bao.test, auth: {{ mode: none, hunter2: a }} }}\n{private}"),
        "shared: [{ name: a, mount: kv, path: a, match: [{ hunter2: 1 }] }]".to_owned(),
        with(
            "shared: [{ name: hunter2, mount: kv, path: a, match: [{ a: b }] }, { name: hunter2, mount: kv, path: a, match: [{ a: b }] }]",
        ),
        "hunter2: hunter2".to_owned(),
        "vault: *hunter2".to_owned(),
        format!("vault: {{ address: 'http://a:hunter2@bao.test', auth: {{ mode: none }} }}\n{private}"),
        format!("vault: {{ address: http://bao.test, token: hunter2 }}\n{private}"),
    ] {
        let problems = user(&text).problems();
        assert!(!problems.contains("hunter2"), "{problems}");
    }
}

#[test]
fn a_name_made_of_digits_is_not_taken_for_a_position() {
    let problems = user(&with("shared: [{ name: a, mount: kv, path: a, match: [{ 271828: 1 }] }]")).problems();
    assert!(problems.contains("shared.0.match.0.<name>") && !problems.contains("271828"), "{problems}");
}

#[test]
fn an_address_is_never_repeated_even_when_a_higher_layer_replaces_it() {
    let file = |address: &str| {
        format!("vault: {{ address: '{address}', auth: {{ mode: token, token: {{ file: a }} }} }}\nprivate: {{ mount: kv, path: a }}")
    };
    let refused = ["http://a:hunter2@one.test", "http://hunter2@one.test", "http://one.test:hunter2"];
    for address in refused {
        for machine in [
            user(&file(address)),
            user(&file(address)).env("BAO_ADDR", "http://two.test"),
            // The address and the token of the environment replace both.
            user(&file(address)).env("BAO_ADDR", "http://two.test").env("BAO_TOKEN", "b"),
            user(&file("http://one.test")).env("BAO_ADDR", address).env("BAO_TOKEN", "b"),
            user(&file("http://one.test")).env("BAO_ADDR", "http://two.test").env("VAULT_ADDR", address).env("VAULT_TOKEN", "v"),
        ] {
            let problems = machine.problems();
            assert!(problems.contains("vault.address (from ") && !problems.contains("hunter2"), "{problems}");
            assert_eq!(problems.matches("vault.address").count(), 1, "{problems}");
        }
    }
    // An address that is right as far as anyone can tell.
    for address in ["http://one.test/hunter2", "http://hunter2", "unix:///hunter2"] {
        let problems = user(&file(address)).env("BAO_ADDR", "http://two.test/swordfish").problems();
        assert!(problems.contains("vault.auth (from ") && !problems.contains("hunter2") && !problems.contains("swordfish"), "{problems}");
    }
}

#[test]
fn a_setting_that_does_not_belong_to_a_mode_is_not_offered() {
    let auth = |auth: &str| user(&format!("vault: {{ address: 'http://bao.test', auth: {auth} }}\nprivate: {{ mount: kv, path: a }}"));
    let problems = auth("{ mode: none, token: { value: hunter2 } }").problems();
    assert!(problems.contains("the only setting is `mode`") && !problems.contains("`token`"), "{problems}");
    let problems = auth("{ mode: token, token: { file: a }, other: b }").problems();
    assert!(problems.contains("the settings are `mode` and `token`"), "{problems}");
}

#[test]
fn a_relative_socket_is_found_from_the_file_that_names_it() {
    let machine = user("vault: { address: 'unix://../bao.sock', auth: { mode: none } }\nprivate: { mount: kv, path: a }");
    assert_eq!(machine.load().vault.address, VaultAddress::Unix(machine.dir.path().join("home/.config/bao.sock")));
}

#[test]
fn every_scalar_setting_has_a_variable_and_a_flag_except_a_literal_secret() {
    let settings = config::settings();
    let names: BTreeSet<&str> = settings.iter().map(|setting| setting.env.as_str()).collect();
    assert_eq!(names.len(), settings.len());
    assert!(!names.contains("VAULT_KEYRING_CONFIG"));
    let without_flag: Vec<&str> = settings.iter().filter(|setting| setting.flag.is_none()).map(|setting| setting.env.as_str()).collect();
    assert_eq!(without_flag, ["VAULT_KEYRING_VAULT_AUTH_TOKEN_VALUE"]);
    let lists: Vec<&str> = settings.iter().filter(|setting| setting.kind == Kind::StringList).map(|setting| setting.env.as_str()).collect();
    assert_eq!(lists, ["VAULT_KEYRING_VAULT_AUTH_TOKEN_COMMAND"]);
    assert!(!names.iter().any(|name| name.contains("SHARED")));
}
