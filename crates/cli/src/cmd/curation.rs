//! `curator curation`: policy rules, waivers, the blocked list, evaluation and
//! the `RustSec` advisory database. `curator crate dependents` and
//! `dependencies` live here too, because they print the same kind of tree.

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use clap::{Subcommand, ValueEnum};
use curator_core::{
    api::{CreateWaiver, RuleView, UpdateRule, WaiverView},
    name::normalize,
};
use serde_json::{Map, Value};

use crate::{config::Ctx, output};

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Show the policy rules and their settings.
    Rules,
    /// Change one policy rule.
    #[command(subcommand)]
    Rule(RuleCommand),
    /// Manage waivers, which exempt a crate, or some of its versions, from a rule.
    #[command(subcommand)]
    Waiver(WaiverCommand),
    /// Show the policy verdict for one cached version, and why.
    Evaluate {
        /// The remote or virtual repo that caches the crate.
        repo: String,
        /// Crate name.
        name: String,
        /// Version to judge.
        version: String,
    },
    /// List cached versions that an enforcing rule blocks.
    Blocked {
        /// Only this repo.
        #[arg(long)]
        repo: Option<String>,
        /// Page number, from 1.
        #[arg(long)]
        page: Option<u32>,
    },
    /// Manage the `RustSec` advisory database.
    #[command(subcommand)]
    Advisories(AdvisoryCommand),
}

#[derive(Subcommand, Debug)]
pub enum RuleCommand {
    /// Change a rule's settings. Only the options you give are changed.
    Set {
        /// vulnerable, unmaintained, stale, `single_version` or immature.
        rule: String,
        /// Turn the rule on or off: `true` or `false`.
        #[arg(long, value_name = "BOOL", value_parser = clap::value_parser!(bool))]
        enabled: Option<bool>,
        /// `enforce` blocks; `dry-run` only reports what it would block.
        #[arg(long, value_enum)]
        mode: Option<ModeArg>,
        /// One parameter as KEY=VALUE, such as `min_age_days=5`. Repeat for more.
        #[arg(long = "param", value_name = "KEY=VALUE")]
        params: Vec<String>,
    },
}

#[derive(ValueEnum, Clone, Copy, Debug)]
pub enum ModeArg {
    Enforce,
    DryRun,
}

impl ModeArg {
    /// The name the API stores.
    fn api_name(self) -> &'static str {
        match self {
            Self::Enforce => "enforce",
            Self::DryRun => "dry_run",
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum WaiverCommand {
    /// List waivers. Revoked and expired ones are left out unless asked for.
    List {
        /// Only this repo.
        #[arg(long)]
        repo: Option<String>,
        /// Include revoked and expired waivers.
        #[arg(long)]
        include_inactive: bool,
    },
    /// Exempt a crate, or some of its versions, from one rule or from every rule.
    Add {
        /// The remote repo, or a virtual repo, that caches the crate.
        #[arg(long)]
        repo: String,
        /// The crate name.
        #[arg(long = "crate")]
        crate_name: String,
        /// A semver requirement such as `<1.0.0`. Omit it to cover every version.
        #[arg(long, value_name = "REQ")]
        version_req: Option<String>,
        /// Lift only this rule. Omit it to lift every rule.
        #[arg(long, value_name = "RULE")]
        rule: Option<String>,
        /// Why the exemption is granted.
        #[arg(long)]
        reason: String,
        /// When the waiver stops applying, as an RFC 3339 time such as 2027-06-30T00:00:00Z.
        #[arg(long, value_name = "TIME")]
        expires_at: Option<String>,
    },
    /// Revoke a waiver by id. It stops applying at once.
    Remove {
        /// The waiver's id, from `curation waiver list`.
        id: i64,
    },
}

#[derive(Subcommand, Debug)]
pub enum AdvisoryCommand {
    /// Fetch the advisory database now.
    Sync,
    /// Show when the advisory database was last synced.
    Status,
}

/// The arguments of `crate dependents` and `crate dependencies`.
#[derive(clap::Args, Debug)]
pub struct TreeArgs {
    /// The repo that caches the crate. A virtual repo answers through its owner.
    pub repo: String,
    /// Crate name.
    pub name: String,
    /// Exact version, such as `0.1.0`.
    pub version: String,
    /// Levels to walk, from 1 to 10. The server default is 3.
    #[arg(long)]
    pub depth: Option<u32>,
}

pub async fn run(ctx: &Ctx, command: Command) -> Result<()> {
    match command {
        Command::Rules => show_rules(ctx).await,
        Command::Rule(RuleCommand::Set {
            rule,
            enabled,
            mode,
            params,
        }) => set_rule(ctx, &rule, enabled, mode, &params).await,
        Command::Waiver(command) => waiver(ctx, command).await,
        Command::Evaluate {
            repo,
            name,
            version,
        } => evaluate(ctx, &repo, &name, &version).await,
        Command::Blocked { repo, page } => blocked(ctx, repo.as_deref(), page).await,
        Command::Advisories(command) => advisories(ctx, command).await,
    }
}

async fn show_rules(ctx: &Ctx) -> Result<()> {
    let rules = ctx.client.list_curation_rules().await?;
    if ctx.json {
        return output::print_json(&rules);
    }
    println!("{}", rules_table(&rules));
    Ok(())
}

/// Changes the options given and keeps the rest as stored. Parameters not
/// given keep their stored values too.
async fn set_rule(
    ctx: &Ctx,
    rule: &str,
    enabled: Option<bool>,
    mode: Option<ModeArg>,
    params: &[String],
) -> Result<()> {
    if enabled.is_none() && mode.is_none() && params.is_empty() {
        bail!("nothing to change: give --enabled, --mode or --param");
    }
    let current = ctx
        .client
        .list_curation_rules()
        .await?
        .into_iter()
        .find(|view| view.rule == rule)
        .ok_or_else(|| anyhow!("no policy rule named {rule:?}"))?;
    let mut settings = match current.params {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    for pair in params {
        let (key, value) = parse_param(pair)?;
        settings.insert(key, value);
    }
    let body = UpdateRule {
        enabled: enabled.unwrap_or(current.enabled),
        mode: mode.map_or(current.mode, |mode| mode.api_name().to_owned()),
        params: Value::Object(settings),
    };
    let saved = ctx.client.update_curation_rule(rule, &body).await?;
    if ctx.json {
        return output::print_json(&saved);
    }
    println!("{}", rules_table(std::slice::from_ref(&saved)));
    Ok(())
}

async fn waiver(ctx: &Ctx, command: WaiverCommand) -> Result<()> {
    match command {
        WaiverCommand::List {
            repo,
            include_inactive,
        } => {
            let waivers = ctx
                .client
                .list_waivers(repo.as_deref(), include_inactive)
                .await?;
            if ctx.json {
                return output::print_json(&waivers);
            }
            println!("{}", waivers_table(&waivers));
            Ok(())
        }
        WaiverCommand::Add {
            repo,
            crate_name,
            version_req,
            rule,
            reason,
            expires_at,
        } => {
            let expires_at = expires_at.as_deref().map(parse_time).transpose()?;
            let body = CreateWaiver {
                repo,
                crate_name,
                version_req,
                rule,
                reason,
                expires_at,
            };
            let created = ctx.client.create_waiver(&body).await?;
            if ctx.json {
                return output::print_json(&created);
            }
            println!(
                "added waiver {} for {}/{}",
                created.id, created.repo, created.crate_name
            );
            Ok(())
        }
        WaiverCommand::Remove { id } => {
            ctx.client.revoke_waiver(id).await?;
            output::say(ctx.json, format!("revoked waiver {id}"));
            Ok(())
        }
    }
}

async fn evaluate(ctx: &Ctx, repo: &str, name: &str, version: &str) -> Result<()> {
    let verdict = ctx.client.evaluate(repo, name, version).await?;
    if ctx.json {
        return output::print_json(&verdict);
    }
    let outcome = if verdict.is_blocked {
        "blocked"
    } else {
        "allowed"
    };
    println!(
        "{}/{} {}: {outcome}",
        verdict.repo, verdict.crate_name, verdict.version
    );
    let groups = [
        ("blocked", &verdict.blocked),
        ("dry-run", &verdict.dry_run),
        ("waived", &verdict.waived),
    ];
    let rows: Vec<Vec<String>> = groups
        .into_iter()
        .flat_map(|(label, reasons)| {
            reasons.iter().map(move |reason| {
                vec![
                    label.to_owned(),
                    reason.rule.clone(),
                    reason.advisory_id.clone().unwrap_or_else(|| "-".to_owned()),
                    reason.message.clone(),
                ]
            })
        })
        .collect();
    if !rows.is_empty() {
        println!(
            "{}",
            output::table(&["outcome", "rule", "advisory", "reason"], rows)
        );
    }
    Ok(())
}

async fn blocked(ctx: &Ctx, repo: Option<&str>, page: Option<u32>) -> Result<()> {
    let found = ctx.client.blocked(repo, page).await?;
    if ctx.json {
        return output::print_json(&found);
    }
    let rows = found
        .items
        .iter()
        .map(|item| {
            vec![
                item.repo.clone(),
                item.crate_name.clone(),
                item.version.clone(),
                item.rules.join(", "),
                output::when(item.blocked_at),
            ]
        })
        .collect();
    println!(
        "{}",
        output::table(&["repo", "crate", "version", "rules", "blocked at"], rows)
    );
    println!("{} blocked versions in total", found.total);
    Ok(())
}

async fn advisories(ctx: &Ctx, command: AdvisoryCommand) -> Result<()> {
    match command {
        AdvisoryCommand::Sync => {
            let outcome = ctx.client.sync_advisories().await?;
            if ctx.json {
                return output::print_json(&outcome);
            }
            let change = if outcome.changed {
                "updated"
            } else {
                "unchanged"
            };
            println!(
                "advisory database {change}: {} advisories stored",
                outcome.advisories
            );
            Ok(())
        }
        AdvisoryCommand::Status => {
            let status = ctx.client.advisory_status().await?;
            if ctx.json {
                return output::print_json(&status);
            }
            println!("status: {}", status.status);
            println!("last synced: {}", output::opt_when(status.synced_at));
            println!("advisories stored: {}", status.advisory_count);
            if let Some(error) = &status.error {
                println!("last error: {error}");
            }
            Ok(())
        }
    }
}

/// `crate dependents`: the cached versions that depend on a version.
pub async fn dependents(ctx: &Ctx, args: &TreeArgs) -> Result<()> {
    let nodes = ctx
        .client
        .dependents(&args.repo, &args.name, &args.version, args.depth)
        .await?;
    if ctx.json {
        return output::print_json(&nodes);
    }
    let edges: Vec<Edge> = nodes
        .iter()
        .map(|node| Edge {
            parent: key(
                &node.depends_on_crate,
                node.depends_on_version.as_deref().unwrap_or_default(),
            ),
            child: key(&node.crate_name, &node.version),
            text: format!(
                "{} {}  requires {}",
                node.crate_name,
                node.version,
                requirement(&node.req, &node.kind, node.optional)
            ),
        })
        .collect();
    match nodes.iter().find(|node| node.depth == 1) {
        Some(first) => {
            let version = first
                .depends_on_version
                .as_deref()
                .unwrap_or(args.version.as_str());
            let root = format!("{} {version}", first.depends_on_crate);
            print_tree(&key(&first.depends_on_crate, version), &root, &edges);
            println!("{APPROXIMATE}");
        }
        None => println!(
            "no cached version depends on {} {}",
            args.name, args.version
        ),
    }
    Ok(())
}

/// `crate dependencies`: the dependency tree of a version.
pub async fn dependencies(ctx: &Ctx, args: &TreeArgs) -> Result<()> {
    let nodes = ctx
        .client
        .dependencies(&args.repo, &args.name, &args.version, args.depth)
        .await?;
    if ctx.json {
        return output::print_json(&nodes);
    }
    let edges: Vec<Edge> = nodes
        .iter()
        .map(|node| {
            let resolved = node.resolved_version.as_deref();
            Edge {
                parent: key(&node.from_crate, &node.from_version),
                child: key(&node.crate_name, resolved.unwrap_or_default()),
                text: format!(
                    "{} {}  requires {}",
                    node.crate_name,
                    resolved.unwrap_or("(not cached)"),
                    requirement(&node.req, &node.kind, node.optional)
                ),
            }
        })
        .collect();
    match nodes.iter().find(|node| node.depth == 1) {
        Some(first) => {
            let root = format!("{} {}", first.from_crate, first.from_version);
            print_tree(&key(&first.from_crate, &first.from_version), &root, &edges);
            println!("{APPROXIMATE}");
        }
        None => println!("{} {} has no dependencies", args.name, args.version),
    }
    Ok(())
}

const APPROXIMATE: &str = "approximate: each requirement resolves to the highest cached \
non-yanked version it matches, which is not a lockfile pick";

/// One line of a tree. `parent` and `child` are [`key`]s: the line hangs
/// from `parent` and leads to `child`.
struct Edge {
    parent: String,
    child: String,
    text: String,
}

/// The identity of a node in a tree: a crate name and a version. The name is
/// normalized the way the server does (lowercase, `-` as `_`) before it is
/// used, so a parent's stored name and a child's requirement spelling link up.
/// Every call site, parent and child alike, goes through here.
fn key(name: &str, version: &str) -> String {
    format!("{}@{version}", normalize(name))
}

fn requirement(req: &str, kind: &str, optional: bool) -> String {
    if optional {
        format!("{req} ({kind}, optional)")
    } else {
        format!("{req} ({kind})")
    }
}

/// Prints `root_label`, then every edge below `root_key`, indented by level.
fn print_tree(root_key: &str, root_label: &str, edges: &[Edge]) {
    println!("{root_label}");
    let mut ancestors = vec![root_key.to_owned()];
    print_children(root_key, edges, "", &mut ancestors);
}

/// Prints the edges that hang from `parent`. An edge whose child is already
/// on the path from the root is printed but not expanded, so a cycle ends.
fn print_children(parent: &str, edges: &[Edge], prefix: &str, ancestors: &mut Vec<String>) {
    let children: Vec<&Edge> = edges.iter().filter(|edge| edge.parent == parent).collect();
    for (index, edge) in children.iter().enumerate() {
        let last = index + 1 == children.len();
        let (branch, indent) = if last {
            ("└── ", "    ")
        } else {
            ("├── ", "│   ")
        };
        println!("{prefix}{branch}{}", edge.text);
        if ancestors.contains(&edge.child) {
            continue;
        }
        ancestors.push(edge.child.clone());
        print_children(&edge.child, edges, &format!("{prefix}{indent}"), ancestors);
        ancestors.pop();
    }
}

/// `key=value`. The value is read as JSON when it parses (`5`, `true`,
/// `null`), and is a plain string otherwise.
fn parse_param(text: &str) -> Result<(String, Value)> {
    let (key, value) = text
        .split_once('=')
        .ok_or_else(|| anyhow!("--param {text:?} must be KEY=VALUE"))?;
    let key = key.trim();
    if key.is_empty() {
        bail!("--param {text:?} has no key");
    }
    let value = serde_json::from_str(value).unwrap_or_else(|_| Value::String(value.to_owned()));
    Ok((key.to_owned(), value))
}

/// An RFC 3339 timestamp, converted to UTC.
fn parse_time(text: &str) -> Result<DateTime<Utc>> {
    let parsed = DateTime::parse_from_rfc3339(text).with_context(|| {
        format!("invalid --expires-at {text:?}: use RFC 3339, such as 2027-06-30T00:00:00Z")
    })?;
    Ok(parsed.with_timezone(&Utc))
}

fn rules_table(rules: &[RuleView]) -> comfy_table::Table {
    let rows = rules
        .iter()
        .map(|rule| {
            vec![
                rule.rule.clone(),
                output::yes_no(rule.enabled).to_owned(),
                rule.mode.replace('_', "-"),
                rule.params.to_string(),
            ]
        })
        .collect();
    output::table(&["rule", "enabled", "mode", "params"], rows)
}

fn waivers_table(waivers: &[WaiverView]) -> comfy_table::Table {
    let rows = waivers
        .iter()
        .map(|waiver| {
            vec![
                waiver.id.to_string(),
                waiver.repo.clone(),
                waiver.crate_name.clone(),
                waiver.version_req.clone().unwrap_or_else(|| "-".to_owned()),
                waiver.rule.clone().unwrap_or_else(|| "all".to_owned()),
                waiver.reason.clone(),
                waiver.created_by.clone(),
                output::opt_when(waiver.expires_at),
                output::yes_no(waiver.active).to_owned(),
            ]
        })
        .collect();
    output::table(
        &[
            "id", "repo", "crate", "version", "rule", "reason", "by", "expires", "active",
        ],
        rows,
    )
}
