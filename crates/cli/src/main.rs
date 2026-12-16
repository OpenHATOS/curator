//! `curator`: command-line client for a curator registry server.

mod cmd;
mod config;
mod output;

use std::process::ExitCode;

use clap::Parser;
use curator_client::ClientError;

#[derive(Parser, Debug)]
#[command(name = "curator", version, about = "Manage a curator registry server")]
pub struct Cli {
    /// Server URL. Overrides `CURATOR_URL` and the config file.
    #[arg(long, global = true, value_name = "URL")]
    url: Option<String>,
    /// API token. Overrides `CURATOR_TOKEN` and the config file.
    #[arg(long, global = true, value_name = "TOKEN")]
    token: Option<String>,
    /// Print API responses as JSON.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: cmd::Command,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            // Help and version exit 0. A usage error is an error like any other: exit 1.
            let failed = err.use_stderr();
            let _ = err.print();
            return if failed {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            };
        }
    };
    match cmd::run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {}", message(&err));
            ExitCode::FAILURE
        }
    }
}

/// The text after `error: `. A client error is shown as its own message,
/// because its source chain repeats the URL and adds nothing for the user.
fn message(err: &anyhow::Error) -> String {
    match err.downcast_ref::<ClientError>() {
        Some(client) => client.to_string(),
        None => format!("{err:#}"),
    }
}
