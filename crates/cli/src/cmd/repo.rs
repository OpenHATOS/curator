//! `curator repo`: list, show, create, update and delete repos.

use anyhow::{Result, bail};
use clap::{Args, Subcommand, ValueEnum};
use comfy_table::Table;
use curator_core::api::{CreateRepo, RemoteSettings, Repo, RepoKind, UpdateRepo, VirtualSettings};

use crate::{
    config::Ctx,
    output::{self, kind_name},
};

/// Upstream a new remote repo reads from, unless `--upstream` says otherwise.
const DEFAULT_UPSTREAM: &str = "https://index.crates.io/";
const DEFAULT_METADATA_TTL_SECS: u64 = 600;
const DEFAULT_NEGATIVE_TTL_SECS: u64 = 300;

#[derive(Subcommand, Debug)]
pub enum Command {
    /// List every repo.
    List,
    /// Show one repo.
    Show { name: String },
    /// Create a repo.
    Create {
        name: String,
        /// What kind of repo to create.
        #[arg(long, value_enum)]
        kind: KindArg,
        #[command(flatten)]
        options: Options,
    },
    /// Change a repo's settings. Only the options you give are changed.
    Update {
        name: String,
        #[command(flatten)]
        options: Options,
    },
    /// Delete a repo.
    Delete {
        name: String,
        /// Delete without asking.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(ValueEnum, Clone, Copy, Debug)]
pub enum KindArg {
    Remote,
    Local,
    Virtual,
}

impl From<KindArg> for RepoKind {
    fn from(kind: KindArg) -> Self {
        match kind {
            KindArg::Remote => RepoKind::Remote,
            KindArg::Local => RepoKind::Local,
            KindArg::Virtual => RepoKind::Virtual,
        }
    }
}

#[derive(Args, Debug)]
pub struct Options {
    /// Sparse index URL to read from (remote repos).
    #[arg(long, value_name = "URL")]
    upstream: Option<String>,
    /// Seconds a fetched index stays fresh (remote repos).
    #[arg(long, value_name = "SECS")]
    metadata_ttl: Option<u64>,
    /// Seconds a not-found answer is remembered (remote repos).
    #[arg(long, value_name = "SECS")]
    negative_ttl: Option<u64>,
    /// Mirror yanks made upstream, `true` or `false` (remote repos).
    #[arg(long, value_name = "BOOL", value_parser = clap::value_parser!(bool))]
    mirror_yanks: Option<bool>,
    /// Ordered member names, highest precedence first (virtual repos).
    #[arg(long, value_name = "A,B", value_delimiter = ',')]
    members: Option<Vec<String>>,
    /// Local member that receives publishes (virtual repos).
    #[arg(long, value_name = "REPO")]
    publish_target: Option<String>,
}

impl Options {
    fn remote_given(&self) -> bool {
        self.upstream.is_some()
            || self.metadata_ttl.is_some()
            || self.negative_ttl.is_some()
            || self.mirror_yanks.is_some()
    }

    /// The remote settings with these options applied over `base`, or over the
    /// defaults when there is no base (a new repo).
    fn remote_settings(&self, base: Option<&RemoteSettings>) -> RemoteSettings {
        RemoteSettings {
            upstream_index_url: self
                .upstream
                .clone()
                .or_else(|| base.map(|b| b.upstream_index_url.clone()))
                .unwrap_or_else(|| DEFAULT_UPSTREAM.to_owned()),
            metadata_ttl_secs: self
                .metadata_ttl
                .or_else(|| base.map(|b| b.metadata_ttl_secs))
                .unwrap_or(DEFAULT_METADATA_TTL_SECS),
            negative_ttl_secs: self
                .negative_ttl
                .or_else(|| base.map(|b| b.negative_ttl_secs))
                .unwrap_or(DEFAULT_NEGATIVE_TTL_SECS),
            mirror_upstream_yanks: self
                .mirror_yanks
                .or_else(|| base.map(|b| b.mirror_upstream_yanks))
                .unwrap_or(true),
        }
    }
}

pub async fn run(ctx: &Ctx, command: Command) -> Result<()> {
    match command {
        Command::List => {
            let repos = ctx.client.list_repos().await?;
            if ctx.json {
                return output::print_json(&repos);
            }
            println!("{}", repo_table(&repos));
            Ok(())
        }
        Command::Show { name } => {
            let repo = ctx.client.get_repo(&name).await?;
            if ctx.json {
                return output::print_json(&repo);
            }
            println!("{}", repo_table(std::slice::from_ref(&repo)));
            Ok(())
        }
        Command::Create {
            name,
            kind,
            options,
        } => create(ctx, &name, kind.into(), &options).await,
        Command::Update { name, options } => update(ctx, &name, &options).await,
        Command::Delete { name, yes } => {
            output::confirm(&format!("delete repo {name}?"), yes)?;
            ctx.client.delete_repo(&name).await?;
            output::say(ctx.json, format!("deleted repo {name}"));
            Ok(())
        }
    }
}

async fn create(ctx: &Ctx, name: &str, kind: RepoKind, options: &Options) -> Result<()> {
    check_options(kind, options)?;
    let body = CreateRepo {
        name: name.to_owned(),
        kind,
        remote: (kind == RepoKind::Remote).then(|| options.remote_settings(None)),
        // The server refuses a publish target on create, so it is set afterwards.
        virtual_: (kind == RepoKind::Virtual).then_some(VirtualSettings {
            default_publish_target: None,
        }),
    };
    let repo = ctx.client.create_repo(&body).await?;
    let repo = apply_virtual(ctx, repo, options).await?;
    print_repo(ctx, "created", &repo)
}

async fn update(ctx: &Ctx, name: &str, options: &Options) -> Result<()> {
    let mut repo = ctx.client.get_repo(name).await?;
    check_options(repo.kind, options)?;
    if repo.kind == RepoKind::Remote && options.remote_given() {
        let body = UpdateRepo {
            remote: Some(options.remote_settings(repo.remote.as_ref())),
            virtual_: None,
        };
        repo = ctx.client.update_repo(name, &body).await?;
    }
    let repo = apply_virtual(ctx, repo, options).await?;
    print_repo(ctx, "updated", &repo)
}

/// Applies `--members`, then `--publish-target`. The order matters: the server
/// accepts a publish target only once it is a member.
async fn apply_virtual(ctx: &Ctx, mut repo: Repo, options: &Options) -> Result<Repo> {
    let name = repo.name.clone();
    if let Some(members) = &options.members {
        repo = ctx.client.set_members(&name, members).await?;
    }
    if let Some(target) = &options.publish_target {
        let body = UpdateRepo {
            remote: None,
            virtual_: Some(VirtualSettings {
                default_publish_target: Some(target.clone()),
            }),
        };
        repo = ctx.client.update_repo(&name, &body).await?;
    }
    Ok(repo)
}

/// Refuses options that do not apply to a repo of `kind`.
fn check_options(kind: RepoKind, options: &Options) -> Result<()> {
    let problem = match kind {
        RepoKind::Remote if options.members.is_some() || options.publish_target.is_some() => {
            Some("--members and --publish-target apply to virtual repos only")
        }
        RepoKind::Local
            if options.remote_given()
                || options.members.is_some()
                || options.publish_target.is_some() =>
        {
            Some("local repos take no remote, member or publish-target options")
        }
        RepoKind::Virtual if options.remote_given() => Some(
            "--upstream, --metadata-ttl, --negative-ttl and --mirror-yanks apply to remote repos only",
        ),
        _ => None,
    };
    match problem {
        Some(problem) => bail!(problem),
        None => Ok(()),
    }
}

fn print_repo(ctx: &Ctx, verb: &str, repo: &Repo) -> Result<()> {
    if ctx.json {
        return output::print_json(repo);
    }
    println!("{verb} repo {}", repo.name);
    Ok(())
}

/// The table for `repo list` and `repo show`.
pub fn repo_table(repos: &[Repo]) -> Table {
    let rows = repos
        .iter()
        .map(|repo| {
            let members = if repo.members.is_empty() {
                "-".to_owned()
            } else {
                repo.members.join(", ")
            };
            vec![
                repo.name.clone(),
                kind_name(repo.kind).to_owned(),
                members,
                upstream_or_target(repo),
            ]
        })
        .collect();
    output::table(
        &["name", "kind", "members", "upstream / publish target"],
        rows,
    )
}

fn upstream_or_target(repo: &Repo) -> String {
    if let Some(remote) = &repo.remote {
        return remote.upstream_index_url.clone();
    }
    repo.virtual_
        .as_ref()
        .and_then(|settings| settings.default_publish_target.clone())
        .unwrap_or_else(|| "-".to_owned())
}
