//! `curator virtual`: the ordered members of a virtual repo.

use std::collections::HashMap;

use anyhow::Result;
use clap::Subcommand;
use curator_client::precedence_warnings;
use curator_core::api::{Repo, RepoKind};

use crate::{
    config::Ctx,
    output::{self, kind_name},
};

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Show the members in precedence order, highest first.
    Members { name: String },
    /// Replace the member order. The first member has the highest precedence.
    Order {
        name: String,
        /// Every member, in the new order.
        #[arg(required = true)]
        members: Vec<String>,
    },
}

pub async fn run(ctx: &Ctx, command: Command) -> Result<()> {
    let repo = match command {
        Command::Members { name } => ctx.client.get_repo(&name).await?,
        Command::Order { name, members } => ctx.client.set_members(&name, &members).await?,
    };
    show(ctx, &repo).await
}

/// Prints the members with their kinds, then a warning for each remote that
/// ranks above a local. JSON output carries only the repo, so warnings go to
/// stderr there.
async fn show(ctx: &Ctx, repo: &Repo) -> Result<()> {
    let kinds: HashMap<String, RepoKind> = ctx
        .client
        .list_repos()
        .await?
        .into_iter()
        .map(|found| (found.name, found.kind))
        .collect();
    let members: Vec<(String, Option<RepoKind>)> = repo
        .members
        .iter()
        .map(|member| (member.clone(), kinds.get(member).copied()))
        .collect();
    let warnings = precedence_warnings(&members);

    if ctx.json {
        output::print_json(repo)?;
        for line in &warnings {
            eprintln!("{line}");
        }
        return Ok(());
    }
    let rows = members
        .iter()
        .enumerate()
        .map(|(index, (member, kind))| {
            vec![
                (index + 1).to_string(),
                member.clone(),
                kind.map_or("?", kind_name).to_owned(),
            ]
        })
        .collect();
    println!("{}", output::table(&["position", "member", "kind"], rows));
    for line in &warnings {
        println!("{line}");
    }
    Ok(())
}
