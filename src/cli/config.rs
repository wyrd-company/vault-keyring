//! `vault-keyring config`, and the settings as command-line flags.

use std::path::PathBuf;

use clap::parser::ValueSource;
use clap::{Arg, ArgAction, ArgMatches, Args, FromArgMatches, Subcommand};
use serde_json::{Value, json};

use super::{DONE, WRONG, inputs};
use crate::config::{self, Effective, GivenFlag, Kind, Problems, Setting, Source};

const VALIDATE_HELP: &str = "Examples:
  vault-keyring config validate
  vault-keyring config validate --config config.yml --json

Exit codes:
  0  The configuration is valid.
  2  The command line or the configuration is wrong.";

const SHOW_HELP: &str = "Examples:
  vault-keyring config show

Exit codes:
  0  The configuration was printed.
  2  The command line or the configuration is wrong.";

/// The settings given as flags, one flag for each setting the schema
/// exposes, named from its YAML path. A list is a JSON array. No flag takes a
/// literal secret.
#[derive(Clone, Debug, Default)]
pub struct SettingFlags {
    pub given: Vec<GivenFlag>,
}

impl FromArgMatches for SettingFlags {
    fn from_arg_matches(matches: &ArgMatches) -> Result<Self, clap::Error> {
        let mut flags = SettingFlags::default();
        flags.update_from_arg_matches(matches)?;
        Ok(flags)
    }

    fn update_from_arg_matches(&mut self, matches: &ArgMatches) -> Result<(), clap::Error> {
        for flag in config::settings().iter().filter_map(|setting| setting.flag.as_ref()) {
            if matches.value_source(flag) == Some(ValueSource::CommandLine)
                && let Some(value) = matches.get_one::<String>(flag)
            {
                self.given.push(GivenFlag { name: flag.clone(), value: value.clone() });
            }
        }
        Ok(())
    }
}

impl Args for SettingFlags {
    fn augment_args(command: clap::Command) -> clap::Command {
        let mut command = command.next_help_heading("Settings (see `--help`)");
        for setting in config::settings() {
            let Some(flag) = &setting.flag else { continue };
            let help = setting.description.clone().unwrap_or_default();
            let help = format!("{} [{}]", help.split(". ").next().unwrap_or_default().trim_end_matches('.'), setting.env);
            command = command.arg(
                Arg::new(flag.clone())
                    .long(flag.clone())
                    .help(help)
                    .hide_short_help(true)
                    .value_name(value_name(setting))
                    .action(ArgAction::Set),
            );
        }
        command
    }

    fn augment_args_for_update(command: clap::Command) -> clap::Command {
        Self::augment_args(command)
    }
}

fn value_name(setting: &Setting) -> &'static str {
    match setting.path.last().map(String::as_str) {
        _ if setting.kind == Kind::StringList => "JSON",
        Some("file" | "ca-file") => "PATH",
        Some("address") => "URL",
        Some(last) if last.ends_with("timeout") => "DURATION",
        _ => "VALUE",
    }
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Check the configuration: each file, environment variable and flag on its own, then the merged result. Reads no secret and does not contact OpenBao.
    #[command(after_long_help = VALIDATE_HELP)]
    Validate(Inspect),
    /// Print the merged configuration and where each value came from. Never prints a secret, and reads none.
    #[command(after_long_help = SHOW_HELP)]
    Show(Inspect),
}

#[derive(Debug, Args)]
pub struct Inspect {
    /// Read this file in place of the default ones. Also `VAULT_KEYRING_CONFIG`.
    #[arg(long, short = 'c', value_name = "PATH")]
    pub config: Option<PathBuf>,
    /// Print the result as one JSON object.
    #[arg(long)]
    pub json: bool,
    #[command(flatten)]
    pub settings: SettingFlags,
}

/// Runs `vault-keyring config`.
pub fn run(command: ConfigCommand) -> u8 {
    let (inspect, show) = match command {
        ConfigCommand::Validate(inspect) => (inspect, false),
        ConfigCommand::Show(inspect) => (inspect, true),
    };
    match inputs(inspect.config, inspect.settings).and_then(|inputs| config::load(&inputs)) {
        Ok((_, effective)) if show => {
            if inspect.json {
                println!("{}", json!({ "files": effective.files, "configuration": effective.redacted(), "sources": sources(&effective) }));
            } else {
                print!("{}", render(&effective));
            }
            DONE
        }
        Ok((_, effective)) => {
            if inspect.json {
                println!("{}", json!({ "valid": true, "files": effective.files, "errors": [] }));
            } else {
                println!("The configuration is valid.");
                for file in &effective.files {
                    println!("Read {}", file.display());
                }
            }
            DONE
        }
        Err(problems) => {
            if inspect.json {
                println!("{}", errors(&problems));
            }
            super::report(&problems);
            WRONG
        }
    }
}

fn errors(problems: &Problems) -> Value {
    let errors: Vec<Value> = problems
        .0
        .iter()
        .map(|problem| json!({ "setting": problem.setting, "source": problem.source, "message": problem.message }))
        .collect();
    json!({ "valid": false, "errors": errors })
}

fn sources(effective: &Effective) -> Value {
    effective
        .sources()
        .into_iter()
        .map(|(path, source)| (path, Value::String(source.to_string())))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// The merged configuration as YAML, each value followed by its source.
fn render(effective: &Effective) -> String {
    let sources = effective.sources();
    let mut text = String::from("# The effective configuration.\n");
    if effective.files.is_empty() {
        text.push_str("# No configuration file was found.\n");
    }
    for file in &effective.files {
        text.push_str(&format!("# Read {}\n", file.display()));
    }
    render_mapping(&effective.redacted(), &mut Vec::new(), &sources, &mut text);
    text
}

fn render_mapping(value: &Value, path: &mut Vec<String>, sources: &std::collections::BTreeMap<String, Source>, text: &mut String) {
    let Value::Object(object) = value else { return };
    for (key, child) in object {
        path.push(key.clone());
        let indent = "  ".repeat(path.len() - 1);
        match child {
            Value::Object(inner) if !inner.is_empty() => {
                text.push_str(&format!("{indent}{key}:\n"));
                render_mapping(child, path, sources, text);
            }
            _ => {
                let source = sources.get(&path.join(".")).map(|source| format!("  # {source}")).unwrap_or_default();
                text.push_str(&format!("{indent}{key}: {child}{source}\n"));
            }
        }
        path.pop();
    }
}
