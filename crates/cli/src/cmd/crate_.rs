//! `curator crate`: search crates, inspect versions, and the destructive
//! version and name operations.

use anyhow::Result;
use clap::{Subcommand, ValueEnum};
use comfy_table::Table;
use curator_core::api::{CrateDetail, CrateSummary};

use super::curation;
use crate::{config::Ctx, output};

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Search crate names across repos.
    Search {
        /// Part of a crate name to match.
        query: Option<String>,
        /// Only this repo.
        #[arg(long)]
        repo: Option<String>,
        /// Page number, from 1.
        #[arg(long)]
        page: Option<u32>,
    },
    /// Show a crate's versions.
    #[command(visible_alias = "versions")]
    Show { repo: String, name: String },
    /// Override a version's yank state, or clear the override.
    YankOverride {
        repo: String,
        name: String,
        vers: String,
        /// `true` yanks, `false` unyanks, `clear` follows upstream again.
        #[arg(long = "set", value_enum)]
        set: YankArg,
    },
    /// Delete one version of a local crate. Its blob stays on disk.
    DeleteVersion {
        repo: String,
        name: String,
        vers: String,
        /// Delete without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Release a crate name from a local repo, deleting all of its versions.
    ReleaseName {
        repo: String,
        name: String,
        /// Release without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Show the cached versions that depend on a version, and through them, others.
    Dependents(curation::TreeArgs),
    /// Show the dependency tree of a version. Each requirement resolves to the
    /// highest cached version it matches.
    Dependencies(curation::TreeArgs),
}

#[derive(ValueEnum, Clone, Copy, Debug)]
pub enum YankArg {
    True,
    False,
    Clear,
}

pub async fn run(ctx: &Ctx, command: Command) -> Result<()> {
    match command {
        Command::Search { query, repo, page } => {
            let found = ctx
                .client
                .search_crates(query.as_deref(), repo.as_deref(), page, None)
                .await?;
            if ctx.json {
                return output::print_json(&found);
            }
            println!("{}", summary_table(&found.items));
            println!("{} crate names in total", found.total);
            Ok(())
        }
        Command::Show { repo, name } => {
            let detail = ctx.client.crate_detail(&repo, &name).await?;
            if ctx.json {
                return output::print_json(&detail);
            }
            println!("{}", version_table(&detail));
            Ok(())
        }
        Command::YankOverride {
            repo,
            name,
            vers,
            set,
        } => {
            let value = match set {
                YankArg::True => Some(true),
                YankArg::False => Some(false),
                YankArg::Clear => None,
            };
            ctx.client
                .set_yank_override(&repo, &name, &vers, value)
                .await?;
            let version = format!("{repo}/{name}@{vers}");
            let message = match value {
                Some(true) => format!("set yank override on {version} to yanked"),
                Some(false) => format!("set yank override on {version} to not yanked"),
                None => format!("cleared yank override on {version}"),
            };
            output::say(ctx.json, message);
            Ok(())
        }
        Command::DeleteVersion {
            repo,
            name,
            vers,
            yes,
        } => {
            output::confirm(&format!("delete {name} {vers} from {repo}?"), yes)?;
            ctx.client.delete_version(&repo, &name, &vers).await?;
            output::say(ctx.json, format!("deleted {name} {vers} from {repo}"));
            Ok(())
        }
        Command::ReleaseName { repo, name, yes } => {
            output::confirm(
                &format!("release the name {name} from {repo}, deleting all its versions?"),
                yes,
            )?;
            ctx.client.release_name(&repo, &name).await?;
            output::say(ctx.json, format!("released {name} from {repo}"));
            Ok(())
        }
        Command::Dependents(args) => curation::dependents(ctx, &args).await,
        Command::Dependencies(args) => curation::dependencies(ctx, &args).await,
    }
}

fn summary_table(crates: &[CrateSummary]) -> Table {
    let rows = crates
        .iter()
        .map(|item| {
            vec![
                item.repo.clone(),
                item.name.clone(),
                item.latest.clone().unwrap_or_else(|| "-".to_owned()),
                item.versions.to_string(),
            ]
        })
        .collect();
    output::table(&["repo", "name", "latest", "versions"], rows)
}

fn version_table(detail: &CrateDetail) -> Table {
    let rows = detail
        .versions
        .iter()
        .map(|version| {
            // `*` marks a yank state set by hand rather than taken from upstream.
            let star = if version.yank_override.is_some() {
                "*"
            } else {
                ""
            };
            let when = version.fetched_at.or(version.published_at);
            vec![
                version.version.clone(),
                format!("{}{star}", output::yes_no(version.yanked)),
                output::yes_no(version.cached).to_owned(),
                version.cksum.chars().take(12).collect(),
                output::opt_when(when),
            ]
        })
        .collect();
    output::table(
        &["version", "yanked", "cached", "cksum", "fetched/published"],
        rows,
    )
}
