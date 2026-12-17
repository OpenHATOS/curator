//! MCP server for a curator registry.
//!
//! Read tools list repositories, search crates, explain ownership, or show stats
//! and the audit log. They are always registered. Write tools change membership
//! or yank state, and are registered only when the server starts with
//! `--allow-writes`; without it they are unknown tools.

use std::collections::HashMap;

use curator_client::{Client, ClientError, precedence_warnings};
use curator_core::api::{Repo, RepoKind};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{ErrorData, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

const INSTRUCTIONS: &str = "Access to a curator registry, which hosts remote repositories \
(a crates.io cache), local repositories (privately published crates) and virtual repositories. \
A virtual repository resolves each crate name from its ordered members: the highest member that has \
the name owns it. If a higher member cannot answer, the virtual repository fails closed instead of \
serving a lower member. Use resolve_crate to explain which member owns a crate name. Write tools, \
when present, change a virtual repository's member order, which changes which repository supplies \
each crate, or force a version's yank state.";

/// Arguments for `get_repository`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct RepositoryArgs {
    /// Repository name, as `list_repositories` returns it.
    pub name: String,
}

/// Arguments for `search_crates`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SearchCratesArgs {
    /// Name fragment to search for. Optional.
    pub query: Option<String>,
    /// Limit the search to one repository. Optional.
    pub repo: Option<String>,
    /// Page number, from 1. Optional.
    pub page: Option<u32>,
}

/// Arguments for `crate_detail`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct CrateDetailArgs {
    /// Repository that holds the crate.
    pub repo: String,
    /// Crate name.
    pub name: String,
}

/// Arguments for `resolve_crate`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ResolveCrateArgs {
    /// The virtual repository to resolve through.
    pub virtual_repo: String,
    /// Crate name to look up.
    pub crate_name: String,
}

/// Arguments for `audit_log`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct AuditLogArgs {
    /// Keep only entries with this action. Optional.
    pub action: Option<String>,
    /// Page number, from 1. Optional.
    pub page: Option<u32>,
}

/// Arguments for `curation_evaluate`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct CurationEvaluateArgs {
    /// Repository that caches the crate: a remote repo, or a virtual repo.
    pub repo: String,
    /// Crate name.
    pub name: String,
    /// Exact version, such as `0.1.0`.
    pub version: String,
}

/// Arguments for `curation_blocked`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct CurationBlockedArgs {
    /// Limit the list to one repository. Optional.
    pub repo: Option<String>,
    /// Page number, from 1. Optional.
    pub page: Option<u32>,
}

/// Arguments for `set_virtual_members`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetVirtualMembersArgs {
    /// The virtual repository to change.
    pub virtual_repo: String,
    /// Member repository names, highest precedence first.
    pub members: Vec<String>,
}

/// Arguments for `set_yank_override`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetYankOverrideArgs {
    /// Repository that holds the version.
    pub repo: String,
    /// Crate name.
    pub name: String,
    /// Exact version, such as `0.1.0`.
    pub version: String,
    /// `true` forces yanked, `false` forces not-yanked, omit or `null` clears
    /// the override.
    pub yanked: Option<bool>,
}

/// MCP server exposing a curator registry's admin API.
#[derive(Debug)]
pub struct CuratorMcp {
    client: Client,
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl CuratorMcp {
    /// Creates a server that talks to the registry through `client`. Write
    /// tools are registered only when `allow_writes` is true.
    #[must_use]
    pub fn new(client: Client, allow_writes: bool) -> Self {
        let mut tool_router = Self::tool_router();
        if allow_writes {
            tool_router.merge(Self::write_tool_router());
        }
        Self {
            client,
            tool_router,
        }
    }

    #[tool(
        description = "List every repository with its kind, settings and, for virtual repos, members. Read-only."
    )]
    async fn list_repositories(&self) -> Result<CallToolResult, ErrorData> {
        Ok(json_result(self.client.list_repos().await))
    }

    #[tool(description = "Show one repository by name. Read-only.")]
    async fn get_repository(
        &self,
        Parameters(args): Parameters<RepositoryArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(json_result(self.client.get_repo(&args.name).await))
    }

    #[tool(
        description = "Search crate names across repositories, optionally by fragment or one repository. Read-only."
    )]
    async fn search_crates(
        &self,
        Parameters(args): Parameters<SearchCratesArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(json_result(
            self.client
                .search_crates(args.query.as_deref(), args.repo.as_deref(), args.page, None)
                .await,
        ))
    }

    #[tool(
        description = "Show one crate in one repository with its versions and yank state. Read-only."
    )]
    async fn crate_detail(
        &self,
        Parameters(args): Parameters<CrateDetailArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(json_result(
            self.client.crate_detail(&args.repo, &args.name).await,
        ))
    }

    #[tool(
        description = "Explain which member of a virtual repository owns a crate name, and where resolution stops if a member cannot answer. Read-only."
    )]
    async fn resolve_crate(
        &self,
        Parameters(args): Parameters<ResolveCrateArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(json_result(
            self.client
                .resolve(&args.virtual_repo, &args.crate_name)
                .await,
        ))
    }

    #[tool(description = "Show registry counts and upstream health. Read-only.")]
    async fn stats(&self) -> Result<CallToolResult, ErrorData> {
        Ok(json_result(self.client.stats().await))
    }

    #[tool(description = "Show the audit log, newest first, optionally for one action. Read-only.")]
    async fn audit_log(
        &self,
        Parameters(args): Parameters<AuditLogArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(json_result(
            self.client
                .audit(args.page, None, args.action.as_deref())
                .await,
        ))
    }

    #[tool(
        description = "Explain the policy verdict for one cached crate version: which rules block it, which dry-run rules would, and which waivers lifted a reason. Read-only; records nothing."
    )]
    async fn curation_evaluate(
        &self,
        Parameters(args): Parameters<CurationEvaluateArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(json_result(
            self.client
                .evaluate(&args.repo, &args.name, &args.version)
                .await,
        ))
    }

    #[tool(
        description = "List cached crate versions that an enforcing policy rule blocks, most recently blocked first, optionally for one repository. Read-only."
    )]
    async fn curation_blocked(
        &self,
        Parameters(args): Parameters<CurationBlockedArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(json_result(
            self.client.blocked(args.repo.as_deref(), args.page).await,
        ))
    }
}

#[tool_router(router = write_tool_router)]
impl CuratorMcp {
    #[tool(
        description = "Replace the ordered member list of a virtual repository. Changing the order changes which repository supplies each crate name. A remote member ranked above a local member lets the remote own crate names the local publishes, so the result carries a warning block for each such pair. Returns the updated repository."
    )]
    async fn set_virtual_members(
        &self,
        Parameters(args): Parameters<SetVirtualMembersArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let outcome = self
            .client
            .set_members(&args.virtual_repo, &args.members)
            .await;
        let Ok(repo) = &outcome else {
            return Ok(json_result(outcome));
        };
        let mut result = json_result(Ok(repo));
        let warnings = self.order_warnings(repo).await;
        if !warnings.is_empty() {
            result.content.push(ContentBlock::text(warnings.join("\n")));
        }
        Ok(result)
    }

    #[tool(
        description = "Set or clear a yank override on one version of a remote repository. yanked true forces yanked, false forces not-yanked, omit or null clears the override. On success returns JSON with repo, name, version and yank_override (the value now set, or null when cleared)."
    )]
    async fn set_yank_override(
        &self,
        Parameters(args): Parameters<SetYankOverrideArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let outcome = self
            .client
            .set_yank_override(&args.repo, &args.name, &args.version, args.yanked)
            .await
            .map(|()| {
                json!({
                    "repo": args.repo,
                    "name": args.name,
                    "version": args.version,
                    "yank_override": args.yanked,
                })
            });
        Ok(json_result(outcome))
    }
}

impl CuratorMcp {
    /// Warnings for a virtual repo's member order, looked up against every
    /// repo's kind. The order is already saved when this runs, so a failed
    /// lookup means no warnings rather than a failed call.
    async fn order_warnings(&self, repo: &Repo) -> Vec<String> {
        let Ok(repos) = self.client.list_repos().await else {
            return Vec::new();
        };
        let kinds: HashMap<&str, RepoKind> = repos
            .iter()
            .map(|found| (found.name.as_str(), found.kind))
            .collect();
        let members: Vec<(String, Option<RepoKind>)> = repo
            .members
            .iter()
            .map(|member| (member.clone(), kinds.get(member.as_str()).copied()))
            .collect();
        precedence_warnings(&members)
    }
}

// The macro generates async trait methods that do not await.
#[allow(clippy::unused_async_trait_impl)]
#[tool_handler(router = self.tool_router)]
impl ServerHandler for CuratorMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("curator", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }
}

/// Pretty JSON of the value, or the client error as a tool error. Neither
/// case is a protocol error, so the client always sees the server's message.
fn json_result<T: Serialize>(outcome: Result<T, ClientError>) -> CallToolResult {
    match outcome {
        Ok(value) => match serde_json::to_string_pretty(&value) {
            Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
            Err(err) => CallToolResult::error(vec![ContentBlock::text(err.to_string())]),
        },
        Err(err) => CallToolResult::error(vec![ContentBlock::text(tool_message(&err))]),
    }
}

/// The text a tool error shows the client. An MCP client usually has no
/// `curator login` to run, so an unauthorized answer names the token sources.
fn tool_message(err: &ClientError) -> String {
    match err {
        ClientError::Unauthorized => "unauthorized (check CURATOR_TOKEN or --token)".to_owned(),
        other => other.to_string(),
    }
}
