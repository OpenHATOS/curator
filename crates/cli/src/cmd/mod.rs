//! The subcommands. Each one is a thin wrapper over `curator_client::Client`.

pub mod audit;
pub mod crate_;
pub mod curation;
pub mod login;
pub mod repo;
pub mod resolve;
pub mod setup;
pub mod stats;
pub mod token;
pub mod virtual_;

use clap::Subcommand;

use crate::{Cli, config::Ctx};

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Store an API token for this machine: `--token <t>` to use an existing
    /// token, or sign in with a password when the server offers it.
    Login(login::Args),
    /// Show the signed-in user and server statistics.
    Status,
    /// Show repo, crate and version counts and upstream health.
    Stats,
    /// Manage repos.
    #[command(subcommand)]
    Repo(repo::Command),
    /// Manage the ordered members of a virtual repo.
    #[command(subcommand)]
    Virtual(virtual_::Command),
    /// Search and manage crates.
    #[command(subcommand)]
    Crate(crate_::Command),
    /// Show what each member of a virtual repo says about a crate name.
    Resolve(resolve::Args),
    /// Manage API tokens.
    #[command(subcommand)]
    Token(token::Command),
    /// Manage curation policies: rules, waivers, blocked versions and advisories.
    #[command(subcommand)]
    Curation(curation::Command),
    /// Show the audit log.
    Audit(audit::Args),
    /// Print the cargo configuration for a virtual repo.
    Setup(setup::Args),
}

pub async fn run(cli: Cli) -> anyhow::Result<()> {
    // Login needs no token, and overwrites the config file, so it must not read that file's token.
    let ctx = match &cli.command {
        Command::Login(_) => Ctx::for_login(cli.url.as_deref(), cli.json)?,
        _ => Ctx::from_flags(cli.url.as_deref(), cli.token.as_deref(), cli.json)?,
    };
    match cli.command {
        Command::Login(args) => login::run(&ctx, &args, cli.token.as_deref()).await,
        Command::Status => stats::status(&ctx).await,
        Command::Stats => stats::stats(&ctx).await,
        Command::Repo(command) => repo::run(&ctx, command).await,
        Command::Virtual(command) => virtual_::run(&ctx, command).await,
        Command::Crate(command) => crate_::run(&ctx, command).await,
        Command::Resolve(args) => resolve::run(&ctx, &args).await,
        Command::Token(command) => token::run(&ctx, command).await,
        Command::Curation(command) => curation::run(&ctx, command).await,
        Command::Audit(args) => audit::run(&ctx, &args).await,
        Command::Setup(args) => setup::run(&ctx, &args).await,
    }
}
