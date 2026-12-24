use clap::Parser;
use vault_keyring::cli::{self, Cli, Command};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let code = match Cli::parse().command {
        Command::Serve(args) => cli::serve(args).await,
        Command::Register => cli::register::run().await,
        Command::Config { command } => cli::config::run(command),
    };
    std::process::exit(code.into())
}
