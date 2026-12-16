//! `curator-mcp`: read-only MCP server for a curator registry, over stdio.
//!
//! Reads the same `CURATOR_URL` and `CURATOR_TOKEN` environment variables and
//! config file as the `curator` CLI. Stdout carries only MCP protocol traffic;
//! errors go to stderr.

use std::process::ExitCode;

use clap::Parser;
use curator_client::{Client, config};
use curator_mcp::CuratorMcp;
use rmcp::ServiceExt;

#[derive(Parser, Debug)]
#[command(
    name = "curator-mcp",
    version,
    about = "Read-only MCP server for a curator registry"
)]
struct Cli {
    /// Server URL. Overrides `CURATOR_URL` and the config file.
    #[arg(long, value_name = "URL")]
    url: Option<String>,
    /// API token. Overrides `CURATOR_TOKEN` and the config file.
    #[arg(long, value_name = "TOKEN")]
    token: Option<String>,
    /// Register write tools as well. Without this flag they do not exist.
    #[arg(long)]
    allow_writes: bool,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    let (url, token) = config::load(cli.url.as_deref(), cli.token.as_deref())?;
    let server = CuratorMcp::new(Client::new(url, token), cli.allow_writes)
        .serve(rmcp::transport::stdio())
        .await?;
    server.waiting().await?;
    Ok(())
}
