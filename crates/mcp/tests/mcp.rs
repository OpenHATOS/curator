//! Drives `CuratorMcp` through a real MCP client over an in-memory pipe, against
//! a server spawned by the `testing` harness.

use curator_client::Client;
use curator_mcp::CuratorMcp;
use curator_server::testing::{TestApp, publish, spawn};
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::RunningService;
use rmcp::{RoleClient, ServiceExt};
use serde_json::{Value, json};
use sqlx::PgPool;
use url::Url;

fn client(app: &TestApp) -> Client {
    Client::new(
        Url::parse(&app.base).expect("base URL"),
        Some(app.admin_token.clone()),
    )
}

async fn connect(client: Client) -> RunningService<RoleClient, ()> {
    let (server_io, client_io) = tokio::io::duplex(65_536);
    tokio::spawn(async move {
        let running = CuratorMcp::new(client, false)
            .serve(server_io)
            .await
            .expect("server starts");
        let _ = running.waiting().await;
    });
    ().serve(client_io).await.expect("client connects")
}

fn args(value: &Value) -> serde_json::Map<String, Value> {
    value.as_object().expect("object arguments").clone()
}

async fn call(
    mcp: &RunningService<RoleClient, ()>,
    name: &'static str,
    arguments: Value,
) -> CallToolResult {
    mcp.call_tool(CallToolRequestParams::new(name).with_arguments(args(&arguments)))
        .await
        .expect("tool call succeeds at the protocol level")
}

fn first_text(result: &CallToolResult) -> String {
    result
        .content
        .first()
        .and_then(|content| content.as_text())
        .map(|text| text.text.clone())
        .expect("text content")
}

#[sqlx::test(migrations = "../server/migrations")]
async fn lists_read_tools(pool: PgPool) {
    let app = spawn(pool).await;
    let mcp = connect(client(&app)).await;

    let mut names: Vec<String> = mcp
        .list_all_tools()
        .await
        .expect("tools/list")
        .into_iter()
        .map(|tool| tool.name.to_string())
        .collect();
    names.sort();

    assert_eq!(
        names,
        [
            "audit_log",
            "crate_detail",
            "get_repository",
            "list_repositories",
            "resolve_crate",
            "search_crates",
            "stats",
        ]
    );
}

#[sqlx::test(migrations = "../server/migrations")]
async fn list_repositories_returns_defaults(pool: PgPool) {
    let app = spawn(pool).await;
    let mcp = connect(client(&app)).await;

    let result = call(&mcp, "list_repositories", json!({})).await;

    assert_ne!(result.is_error, Some(true), "{}", first_text(&result));
    let repos: Value = serde_json::from_str(&first_text(&result)).expect("JSON");
    let names: Vec<&str> = repos
        .as_array()
        .expect("array of repos")
        .iter()
        .filter_map(|repo| repo["name"].as_str())
        .collect();
    for expected in ["crates-io", "private", "rust"] {
        assert!(
            names.contains(&expected),
            "{expected} missing from {names:?}"
        );
    }
}

#[sqlx::test(migrations = "../server/migrations")]
async fn resolve_tool_reports_owner(pool: PgPool) {
    let app = spawn(pool).await;
    let response = publish(&app, "private", "demo", "0.1.0", "[]", &app.admin_token).await;
    assert!(response.status().is_success(), "publish failed");
    let mcp = connect(client(&app)).await;

    let result = call(
        &mcp,
        "resolve_crate",
        json!({"virtual_repo": "rust", "crate_name": "demo"}),
    )
    .await;

    assert_ne!(result.is_error, Some(true), "{}", first_text(&result));
    let resolved: Value = serde_json::from_str(&first_text(&result)).expect("JSON");
    assert_eq!(resolved["owner"], "private");
}

#[sqlx::test(migrations = "../server/migrations")]
async fn tool_error_not_panic(pool: PgPool) {
    let app = spawn(pool).await;
    let mcp = connect(client(&app)).await;

    let result = call(&mcp, "get_repository", json!({"name": "nope"})).await;

    assert_eq!(result.is_error, Some(true));
    assert!(!first_text(&result).is_empty(), "error text is empty");
}
