//! Read-only MCP server for a curator registry.
//!
//! Every tool here only reads: it lists repositories, searches crates, explains
//! ownership, or shows stats and the audit log. Write tools are registered only
//! when the server starts with `--allow-writes`.

use curator_client::{Client, ClientError};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{ErrorData, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const INSTRUCTIONS: &str = "Read-only access to a curator registry, which hosts remote repositories \
(a crates.io cache), local repositories (privately published crates) and virtual repositories. \
A virtual repository resolves each crate name from its ordered members: the highest member that has \
the name owns it. If a higher member cannot answer, the virtual repository fails closed instead of \
serving a lower member. Use resolve_crate to explain which member owns a crate name.";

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

/// MCP server exposing a curator registry's admin API, read-only by default.
#[derive(Debug)]
pub struct CuratorMcp {
    client: Client,
    /// Set by `--allow-writes`. Write tools are added in a later change; until
    /// then nothing reads it.
    #[allow(
        dead_code,
        reason = "read by the write tools added with --allow-writes"
    )]
    allow_writes: bool,
    #[expect(dead_code, reason = "read by the code #[tool_handler] generates")]
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl CuratorMcp {
    /// Creates a server that talks to the registry through `client`.
    #[must_use]
    pub fn new(client: Client, allow_writes: bool) -> Self {
        Self {
            client,
            allow_writes,
            tool_router: Self::tool_router(),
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
}

// The macro generates async trait methods that do not await.
#[allow(clippy::unused_async_trait_impl)]
#[tool_handler]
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
        Err(err) => CallToolResult::error(vec![ContentBlock::text(err.to_string())]),
    }
}
