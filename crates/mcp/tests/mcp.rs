//! Drives `CuratorMcp` through a real MCP client over an in-memory pipe, against
//! a server spawned by the `testing` harness.

use curator_client::Client;
use curator_mcp::CuratorMcp;
use curator_server::testing::{TestApp, publish, spawn};
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::RunningService;
use rmcp::{RoleClient, ServiceError, ServiceExt};
use serde_json::{Value, json};
use sqlx::PgPool;
use url::Url;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

fn client(app: &TestApp) -> Client {
    Client::new(
        Url::parse(&app.base).expect("base URL"),
        Some(app.admin_token.clone()),
    )
}

async fn connect(client: Client, allow_writes: bool) -> RunningService<RoleClient, ()> {
    let (server_io, client_io) = tokio::io::duplex(65_536);
    tokio::spawn(async move {
        let running = CuratorMcp::new(client, allow_writes)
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
    let mcp = connect(client(&app), false).await;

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
            "curation_blocked",
            "curation_evaluate",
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
    let mcp = connect(client(&app), false).await;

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
    let mcp = connect(client(&app), false).await;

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
    let mcp = connect(client(&app), false).await;

    let result = call(&mcp, "get_repository", json!({"name": "nope"})).await;

    assert_eq!(result.is_error, Some(true));
    assert!(!first_text(&result).is_empty(), "error text is empty");
}

async fn tool_names(mcp: &RunningService<RoleClient, ()>) -> Vec<String> {
    let mut names: Vec<String> = mcp
        .list_all_tools()
        .await
        .expect("tools/list")
        .into_iter()
        .map(|tool| tool.name.to_string())
        .collect();
    names.sort();
    names
}

async fn repo_members(mcp: &RunningService<RoleClient, ()>, name: &'static str) -> Value {
    let shown = call(mcp, "get_repository", json!({"name": name})).await;
    assert_ne!(shown.is_error, Some(true), "{}", first_text(&shown));
    let repo: Value = serde_json::from_str(&first_text(&shown)).expect("JSON");
    repo["members"].clone()
}

#[sqlx::test(migrations = "../server/migrations")]
async fn write_tools_hidden_by_default(pool: PgPool) {
    let app = spawn(pool).await;
    let mcp = connect(client(&app), false).await;

    let names = tool_names(&mcp).await;
    assert!(!names.iter().any(|name| name == "set_virtual_members"));
    assert!(!names.iter().any(|name| name == "set_yank_override"));

    let outcome = mcp
        .call_tool(
            CallToolRequestParams::new("set_virtual_members").with_arguments(args(&json!({
                "virtual_repo": "rust",
                "members": ["crates-io", "private"],
            }))),
        )
        .await;
    match outcome {
        Err(ServiceError::McpError(error)) => assert_eq!(error.message, "tool not found"),
        other => panic!("expected an unknown-tool error, got {other:?}"),
    }
    assert_eq!(
        repo_members(&mcp, "rust").await,
        json!(["private", "crates-io"]),
        "a hidden write tool must not change anything"
    );
}

#[sqlx::test(migrations = "../server/migrations")]
async fn write_tools_available_with_flag(pool: PgPool) {
    let app = spawn(pool).await;
    let mcp = connect(client(&app), true).await;

    let names = tool_names(&mcp).await;
    assert!(names.iter().any(|name| name == "set_virtual_members"));
    assert!(names.iter().any(|name| name == "set_yank_override"));

    let result = call(
        &mcp,
        "set_virtual_members",
        json!({"virtual_repo": "rust", "members": ["crates-io", "private"]}),
    )
    .await;
    assert_ne!(result.is_error, Some(true), "{}", first_text(&result));

    assert_eq!(
        repo_members(&mcp, "rust").await,
        json!(["crates-io", "private"])
    );
}

#[sqlx::test(migrations = "../server/migrations")]
async fn set_virtual_members_warns_when_remote_outranks_local(pool: PgPool) {
    let app = spawn(pool).await;
    let mcp = connect(client(&app), true).await;

    let result = call(
        &mcp,
        "set_virtual_members",
        json!({"virtual_repo": "rust", "members": ["crates-io", "private"]}),
    )
    .await;

    assert_ne!(result.is_error, Some(true), "{}", first_text(&result));
    assert_eq!(
        result.content.len(),
        2,
        "repo block, then one warning block"
    );
    let warning = result.content[1]
        .as_text()
        .expect("warning is text")
        .text
        .clone();
    assert_eq!(
        warning,
        "warning: remote \"crates-io\" ranks above local \"private\""
    );
}

#[sqlx::test(migrations = "../server/migrations")]
async fn set_virtual_members_has_no_warning_for_a_safe_order(pool: PgPool) {
    let app = spawn(pool).await;
    let mcp = connect(client(&app), true).await;

    let result = call(
        &mcp,
        "set_virtual_members",
        json!({"virtual_repo": "rust", "members": ["private", "crates-io"]}),
    )
    .await;

    assert_ne!(result.is_error, Some(true), "{}", first_text(&result));
    assert_eq!(
        result.content.len(),
        1,
        "no warning block for a local-first order"
    );
}

#[sqlx::test(migrations = "../server/migrations")]
async fn set_virtual_members_description_explains_the_remote_risk(pool: PgPool) {
    let app = spawn(pool).await;
    let mcp = connect(client(&app), true).await;

    let tools = mcp.list_all_tools().await.expect("tools/list");
    let tool = tools
        .iter()
        .find(|tool| tool.name == "set_virtual_members")
        .expect("write tool registered");
    let description = tool.description.as_deref().unwrap_or_default();
    assert!(
        description.contains("remote") && description.contains("publishes"),
        "{description}"
    );
}

#[sqlx::test(migrations = "../server/migrations")]
async fn unauthorized_tool_error_names_the_token_sources(pool: PgPool) {
    let app = spawn(pool).await;
    let anonymous = Client::new(Url::parse(&app.base).expect("base URL"), None);
    let mcp = connect(anonymous, false).await;

    let result = call(&mcp, "list_repositories", json!({})).await;

    assert_eq!(result.is_error, Some(true));
    assert_eq!(
        first_text(&result),
        "unauthorized (check CURATOR_TOKEN or --token)"
    );
}

async fn mount_serde_index(app: &TestApp) {
    let line = json!({
        "name": "serde",
        "vers": "1.0.0",
        "deps": [],
        "cksum": "00",
        "features": {},
        "yanked": false,
    });
    Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(ResponseTemplate::new(200).set_body_string(format!("{line}\n")))
        .mount(&app.upstream)
        .await;
}

#[sqlx::test(migrations = "../server/migrations")]
async fn curation_evaluate_explains_the_block(pool: PgPool) {
    let app = spawn(pool).await;
    mount_serde_index(&app).await;
    let mcp = connect(client(&app), false).await;
    // The crate detail call fetches the upstream index into the cache first.
    let fetched = call(
        &mcp,
        "crate_detail",
        json!({"repo": "crates-io", "name": "serde"}),
    )
    .await;
    assert_ne!(fetched.is_error, Some(true), "{}", first_text(&fetched));

    let verdict = call(
        &mcp,
        "curation_evaluate",
        json!({"repo": "crates-io", "name": "serde", "version": "1.0.0"}),
    )
    .await;

    assert_ne!(verdict.is_error, Some(true), "{}", first_text(&verdict));
    let reply: Value = serde_json::from_str(&first_text(&verdict)).expect("JSON");
    assert_eq!(reply["is_blocked"], true);
    let rules: Vec<&str> = reply["blocked"]
        .as_array()
        .expect("blocked reasons")
        .iter()
        .filter_map(|reason| reason["rule"].as_str())
        .collect();
    assert!(rules.contains(&"single_version"), "{rules:?}");
}

#[sqlx::test(migrations = "../server/migrations")]
async fn set_yank_override_forces_and_clears(pool: PgPool) {
    let app = spawn(pool).await;
    mount_serde_index(&app).await;
    let mcp = connect(client(&app), true).await;
    // The crate detail call fetches the upstream index into the cache first.
    let before = call(
        &mcp,
        "crate_detail",
        json!({"repo": "crates-io", "name": "serde"}),
    )
    .await;
    assert_ne!(before.is_error, Some(true), "{}", first_text(&before));

    let forced = call(
        &mcp,
        "set_yank_override",
        json!({"repo": "crates-io", "name": "serde", "version": "1.0.0", "yanked": true}),
    )
    .await;
    assert_ne!(forced.is_error, Some(true), "{}", first_text(&forced));
    let reply: Value = serde_json::from_str(&first_text(&forced)).expect("JSON");
    assert_eq!(reply["yank_override"], true);
    assert_eq!(reply["version"], "1.0.0");
    let detail = call(
        &mcp,
        "crate_detail",
        json!({"repo": "crates-io", "name": "serde"}),
    )
    .await;
    let detail: Value = serde_json::from_str(&first_text(&detail)).expect("JSON");
    assert_eq!(detail["versions"][0]["yanked"], true);
    assert_eq!(detail["versions"][0]["yank_override"], true);

    let cleared = call(
        &mcp,
        "set_yank_override",
        json!({"repo": "crates-io", "name": "serde", "version": "1.0.0", "yanked": null}),
    )
    .await;
    assert_ne!(cleared.is_error, Some(true), "{}", first_text(&cleared));
    let reply: Value = serde_json::from_str(&first_text(&cleared)).expect("JSON");
    assert!(reply["yank_override"].is_null());
    let detail = call(
        &mcp,
        "crate_detail",
        json!({"repo": "crates-io", "name": "serde"}),
    )
    .await;
    let detail: Value = serde_json::from_str(&first_text(&detail)).expect("JSON");
    assert_eq!(detail["versions"][0]["yanked"], false);
    assert!(detail["versions"][0]["yank_override"].is_null());
}
