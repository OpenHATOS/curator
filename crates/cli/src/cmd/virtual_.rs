//! `curator virtual`: the ordered members of a virtual repo.

use std::collections::HashMap;

use anyhow::Result;
use clap::Subcommand;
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

/// One line for each remote member that ranks above a local member. A remote
/// above a local wins every name the local holds, so it is worth a warning.
pub fn precedence_warnings(members: &[(String, Option<RepoKind>)]) -> Vec<String> {
    let mut lines = Vec::new();
    for (index, (remote, kind)) in members.iter().enumerate() {
        if *kind != Some(RepoKind::Remote) {
            continue;
        }
        for (local, local_kind) in &members[index + 1..] {
            if *local_kind == Some(RepoKind::Local) {
                lines.push(format!(
                    "warning: remote \"{remote}\" ranks above local \"{local}\""
                ));
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(name: &str, kind: RepoKind) -> (String, Option<RepoKind>) {
        (name.to_owned(), Some(kind))
    }

    #[test]
    fn remote_above_local_warns() {
        let members = vec![
            member("crates-io", RepoKind::Remote),
            member("private", RepoKind::Local),
        ];
        assert_eq!(
            precedence_warnings(&members),
            vec!["warning: remote \"crates-io\" ranks above local \"private\"".to_owned()]
        );
    }

    #[test]
    fn local_above_remote_is_quiet() {
        let members = vec![
            member("private", RepoKind::Local),
            member("crates-io", RepoKind::Remote),
        ];
        assert_eq!(precedence_warnings(&members), Vec::<String>::new());
    }

    #[test]
    fn unknown_member_is_not_warned_about() {
        let members = vec![
            ("ghost".to_owned(), None),
            member("private", RepoKind::Local),
        ];
        assert_eq!(precedence_warnings(&members), Vec::<String>::new());
    }
}
