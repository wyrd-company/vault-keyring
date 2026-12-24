//! The command line. `docs/specifications/command-line.yml` is the contract.

use std::path::PathBuf;
use std::sync::Arc;

use clap::{Args, Parser, Subcommand};

use crate::bus;
use crate::config::{Config, Inputs, Problems, StoreLocation, load};
use crate::keyring::{Keyring, Place};
use crate::store::kv::KvStore;
use crate::vault::VaultError;

pub mod config;
pub mod register;

/// The command did what it says.
const DONE: u8 = 0;
/// The command could not do it. The reason is on standard error.
const FAILED: u8 = 1;
/// The command line or the configuration is wrong.
const WRONG: u8 = 2;

/// A Linux keyring that keeps its entries in OpenBao.
///
/// Programs such as `gh` and `secret-tool` use it through the Secret Service
/// on the session bus. `vault-keyring register` sets it up, and the bus
/// starts it when a program first needs it.
#[derive(Debug, Parser)]
#[command(name = "vault-keyring", version, about, disable_help_subcommand = true)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

const REGISTER_HELP: &str = "Examples:
  vault-keyring register

Exit codes:
  0  The keyring is registered, and the bus starts it at the first request.
  1  It could not be registered; the reason is on standard error, and nothing was changed unless it says so.
  2  The command line or the configuration is wrong.";

const SERVE_HELP: &str = "Examples:
  vault-keyring serve
  vault-keyring serve --config config.yml --idle-timeout 1h

Exit codes:
  0  Nothing used the keyring for the idle timeout, or the bus closed.
  1  The keyring could not start, or failed; the reason is on standard error.
  2  The command line or the configuration is wrong.";

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Make this the keyring of the session bus, from the configuration files. Safe to run again.
    #[command(after_long_help = REGISTER_HELP)]
    Register,
    /// Answer programs on the session bus until none has used the keyring for a while. The bus runs this.
    #[command(after_long_help = SERVE_HELP)]
    Serve(ServeArgs),
    /// Check or print the configuration.
    Config {
        #[command(subcommand)]
        command: config::ConfigCommand,
    },
}

#[derive(Debug, Args)]
pub struct ServeArgs {
    /// Read this file in place of the default ones. Also `VAULT_KEYRING_CONFIG`.
    #[arg(long, short = 'c', value_name = "PATH")]
    pub config: Option<PathBuf>,
    #[command(flatten)]
    pub settings: config::SettingFlags,
}

/// `vault-keyring serve`.
pub async fn serve(args: ServeArgs) -> u8 {
    let config = match inputs(args.config, args.settings).and_then(|inputs| load(&inputs)) {
        Ok((config, _)) => config,
        Err(problems) => return report(&problems),
    };
    let idle_timeout = config.idle_timeout;
    let result = async {
        let keyring = keyring(&config)?;
        let connection = zbus::Connection::session().await.map_err(bus::ServeError::from)?;
        bus::serve(connection, keyring, idle_timeout).await?;
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    match result.await {
        Ok(()) => DONE,
        Err(error) => fail(&error.to_string()),
    }
}

/// The stores that the configuration names, on one OpenBao client.
fn keyring(config: &Config) -> Result<Keyring, VaultError> {
    let client = Arc::new(config.vault.client(config.request_timeout)?);
    let store = |location: &StoreLocation, name: String| {
        Box::new(KvStore::new(client.clone(), location.mount.clone(), location.path.clone(), name))
    };
    let shared = config
        .shared
        .iter()
        .map(|shared| {
            let store = store(&shared.location, format!("the shared store `{}`", shared.name));
            Place::shared(store, &shared.location, shared.rules.clone())
        })
        .collect();
    Ok(Keyring::new(shared, Place::private(store(&config.private, "the private store".to_owned()), &config.private)))
}

fn inputs(config_path: Option<PathBuf>, settings: config::SettingFlags) -> Result<Inputs, Problems> {
    let mut inputs = Inputs::from_process()?;
    inputs.config_path = config_path;
    inputs.flags = settings.given;
    Ok(inputs)
}

/// Prints what is wrong with the configuration.
fn report(problems: &Problems) -> u8 {
    for problem in &problems.0 {
        eprintln!("error: {problem}");
    }
    eprintln!("The configuration is not valid.");
    WRONG
}

fn fail(why: &str) -> u8 {
    eprintln!("error: {why}");
    FAILED
}
