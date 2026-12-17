mod common;

use curator_core::scope::Scope;
use curator_server::auth::tokens;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{method, path},
};

use common::{TestApp, get_index, publish, spawn};

/// Sends one request to the admin API with the admin token and returns the
/// status and the parsed JSON body (`Null` for an empty body).
async fn send(
    app: &TestApp,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = reqwest::Client::new()
        .request(method, format!("{}{path}", app.base))
        .bearer_auth(&app.admin_token);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.expect("admin request");
    let status = response.status();
    let text = response.text().await.expect("response body");
    let value = if text.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    };
    (status, value)
}

async fn get(app: &TestApp, path: &str) -> (StatusCode, Value) {
    send(app, Method::GET, path, None).await
}

async fn create_local(app: &TestApp, name: &str) -> StatusCode {
    send(
        app,
        Method::POST,
        "/api/v1/admin/repos",
        Some(json!({ "name": name, "kind": "local" })),
    )
    .await
    .0
}

/// Serve the index file of `serde` from the mock upstream with one version.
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

#[sqlx::test]
async fn repo_crud_roundtrip(pool: PgPool) {
    let app = spawn(pool).await;

    let (status, body) = send(
        &app,
        Method::POST,
        "/api/v1/admin/repos",
        Some(json!({ "name": "team", "kind": "local" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["name"], "team");
    assert_eq!(body["kind"], "local");
    assert_eq!(body["members"], json!([]));
    assert!(body.get("remote").is_none());
    assert!(body.get("virtual").is_none());

    let (status, body) = get(&app, "/api/v1/admin/repos/team").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "team");

    let (status, body) = get(&app, "/api/v1/admin/repos").await;
    assert_eq!(status, StatusCode::OK);
    let names: Vec<&str> = body
        .as_array()
        .expect("repo list")
        .iter()
        .map(|repo| repo["name"].as_str().expect("name"))
        .collect();
    assert_eq!(names, ["crates-io", "private", "rust", "team"]);

    let (status, _) = send(&app, Method::DELETE, "/api/v1/admin/repos/team", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = get(&app, "/api/v1/admin/repos/team").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn create_repo_validates_name(pool: PgPool) {
    let app = spawn(pool).await;
    for bad in ["Bad", "-lead", "has_underscore", "", &"a".repeat(64)] {
        let (status, body) = send(
            &app,
            Method::POST,
            "/api/v1/admin/repos",
            Some(json!({ "name": bad, "kind": "local" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "name {bad:?}: {body}");
    }
    assert_eq!(create_local(&app, "ok-name-9").await, StatusCode::CREATED);
    assert_eq!(
        create_local(&app, "private").await,
        StatusCode::CONFLICT,
        "a duplicate name is a conflict"
    );
}

#[sqlx::test]
async fn delete_member_repo_conflicts(pool: PgPool) {
    let app = spawn(pool).await;

    let (status, body) = send(&app, Method::DELETE, "/api/v1/admin/repos/private", None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["errors"][0]["detail"],
        "repository \"private\" is a member of virtual \"rust\""
    );

    // A virtual repo can be deleted even though it has members.
    let (status, _) = send(&app, Method::DELETE, "/api/v1/admin/repos/rust", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = send(&app, Method::DELETE, "/api/v1/admin/repos/private", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[sqlx::test]
async fn set_members_reorders_and_audits(pool: PgPool) {
    let app = spawn(pool).await;

    let (status, body) = send(
        &app,
        Method::PUT,
        "/api/v1/admin/repos/rust/members",
        Some(json!({ "members": ["crates-io", "private"] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["members"], json!(["crates-io", "private"]));

    let (status, body) = get(&app, "/api/v1/admin/audit?action=virtual.members").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 1);
    let entry = &body["items"][0];
    assert_eq!(entry["action"], "virtual.members");
    assert_eq!(entry["target"], "rust");
    assert_eq!(entry["actor"], "token:test-admin");
    assert_eq!(entry["details"]["before"], json!(["private", "crates-io"]));
    assert_eq!(entry["details"]["after"], json!(["crates-io", "private"]));
}

#[sqlx::test]
async fn set_members_rejects_virtual_member(pool: PgPool) {
    let app = spawn(pool).await;
    let (status, _) = send(
        &app,
        Method::POST,
        "/api/v1/admin/repos",
        Some(json!({ "name": "inner", "kind": "virtual" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let members_path = "/api/v1/admin/repos/rust/members";
    let cases = [
        json!({ "members": ["inner"] }),
        json!({ "members": ["private", "private"] }),
        json!({ "members": ["private", "missing"] }),
    ];
    for case in cases {
        let (status, body) = send(&app, Method::PUT, members_path, Some(case.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{case}: {body}");
    }

    // Members are only settable on a virtual repo.
    let (status, _) = send(
        &app,
        Method::PUT,
        "/api/v1/admin/repos/private/members",
        Some(json!({ "members": [] })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn publish_target_must_be_local_member(pool: PgPool) {
    let app = spawn(pool).await;
    assert_eq!(create_local(&app, "other").await, StatusCode::CREATED);
    let repo_path = "/api/v1/admin/repos/rust";

    // Remote and non-member targets are refused.
    for target in ["crates-io", "other", "nowhere"] {
        let (status, body) = send(
            &app,
            Method::PATCH,
            repo_path,
            Some(json!({ "virtual": { "default_publish_target": target } })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "target {target}: {body}");
    }

    // A local member is accepted.
    let (status, body) = send(
        &app,
        Method::PATCH,
        repo_path,
        Some(json!({ "virtual": { "default_publish_target": "private" } })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["virtual"]["default_publish_target"], "private");

    // Removing the target from the members clears it.
    let (status, body) = send(
        &app,
        Method::PUT,
        "/api/v1/admin/repos/rust/members",
        Some(json!({ "members": ["crates-io"] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, repo) = get(&app, repo_path).await;
    assert!(
        repo["virtual"].get("default_publish_target").is_none(),
        "{repo}"
    );

    // Settings for another kind are refused.
    let (status, _) = send(
        &app,
        Method::PATCH,
        "/api/v1/admin/repos/private",
        Some(json!({ "virtual": { "default_publish_target": null } })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn crate_detail_shows_effective_yank(pool: PgPool) {
    let app = spawn(pool).await;
    mount_serde_index(&app).await;

    let response = publish(&app, "private", "demo", "0.1.0", "[]", &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);

    let (status, detail) = get(&app, "/api/v1/admin/repos/rust/crates/demo").await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(
        detail["repo"], "private",
        "a virtual repo reports its owner"
    );
    assert_eq!(detail["tombstone"], false);
    assert_eq!(detail["versions"][0]["version"], "0.1.0");
    assert_eq!(detail["versions"][0]["yanked"], false);

    // A yank through the cargo API shows as effective.
    let response = reqwest::Client::new()
        .delete(format!(
            "{}/r/private/api/v1/crates/demo/0.1.0/yank",
            app.base
        ))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("yank");
    assert_eq!(response.status(), StatusCode::OK);
    let (_, detail) = get(&app, "/api/v1/admin/repos/private/crates/demo").await;
    assert_eq!(detail["versions"][0]["yanked"], true);
    assert_eq!(detail["versions"][0]["upstream_yanked"], true);

    // A remote override shows as effective, next to the upstream value.
    let (status, _) = get(&app, "/api/v1/admin/repos/crates-io/crates/serde").await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(
        &app,
        Method::PUT,
        "/api/v1/admin/repos/crates-io/crates/serde/versions/1.0.0/yank-override",
        Some(json!({ "yanked": true })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, detail) = get(&app, "/api/v1/admin/repos/crates-io/crates/serde").await;
    let version = &detail["versions"][0];
    assert_eq!(version["yanked"], true);
    assert_eq!(version["upstream_yanked"], false);
    assert_eq!(version["yank_override"], true);

    let (status, _) = get(&app, "/api/v1/admin/repos/private/crates/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn yank_override_on_local_rejected_400(pool: PgPool) {
    let app = spawn(pool).await;
    let response = publish(&app, "private", "demo", "0.1.0", "[]", &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);

    let (status, body) = send(
        &app,
        Method::PUT,
        "/api/v1/admin/repos/private/crates/demo/versions/0.1.0/yank-override",
        Some(json!({ "yanked": true })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[sqlx::test]
async fn local_version_and_name_delete(pool: PgPool) {
    let app = spawn(pool).await;
    publish(&app, "private", "demo", "0.1.0", "[]", &app.admin_token).await;
    publish(&app, "private", "demo", "0.2.0", "[]", &app.admin_token).await;

    let (status, _) = send(
        &app,
        Method::DELETE,
        "/api/v1/admin/repos/private/crates/demo/versions/0.1.0",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, detail) = get(&app, "/api/v1/admin/repos/private/crates/demo").await;
    assert_eq!(detail["versions"].as_array().map(Vec::len), Some(1));

    let (status, _) = send(
        &app,
        Method::DELETE,
        "/api/v1/admin/repos/private/crates/demo",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = get(&app, "/api/v1/admin/repos/private/crates/demo").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Version and name deletes are local only.
    let (status, _) = send(
        &app,
        Method::DELETE,
        "/api/v1/admin/repos/crates-io/crates/serde",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn crates_list_summarizes_latest_non_yanked(pool: PgPool) {
    let app = spawn(pool).await;
    publish(&app, "private", "demo", "0.1.0", "[]", &app.admin_token).await;
    publish(&app, "private", "demo", "1.2.0", "[]", &app.admin_token).await;
    publish(&app, "private", "other", "0.3.0", "[]", &app.admin_token).await;
    reqwest::Client::new()
        .delete(format!(
            "{}/r/private/api/v1/crates/demo/1.2.0/yank",
            app.base
        ))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("yank");

    let (status, page) = get(&app, "/api/v1/admin/crates?repo=private&q=DEM").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["total"], 1);
    let item = &page["items"][0];
    assert_eq!(item["repo"], "private");
    assert_eq!(item["name"], "demo");
    assert_eq!(item["latest"], "0.1.0");
    assert_eq!(item["versions"], 2);

    let (_, page) = get(&app, "/api/v1/admin/crates?per_page=1&page=2").await;
    assert_eq!(page["total"], 2);
    assert_eq!(page["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(page["items"][0]["name"], "other");
}

#[sqlx::test]
async fn resolve_explains_members(pool: PgPool) {
    let app = spawn(pool).await;
    publish(&app, "private", "demo", "0.1.0", "[]", &app.admin_token).await;

    let (status, body) = get(&app, "/api/v1/admin/resolve/rust/demo").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["owner"], "private");
    assert_eq!(body["fail_closed"], false);
    assert_eq!(body["members"][0]["member"], "private");
    assert_eq!(body["members"][0]["state"], "owns");
    assert_eq!(body["members"][1]["member"], "crates-io");

    let (status, _) = get(&app, "/api/v1/admin/resolve/private/demo").await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "only virtual repos resolve"
    );
}

#[sqlx::test]
async fn tokens_create_list_revoke(pool: PgPool) {
    let app = spawn(pool).await;
    publish(&app, "private", "demo", "0.1.0", "[]", &app.admin_token).await;

    let (status, _) = send(
        &app,
        Method::POST,
        "/api/v1/admin/tokens",
        Some(json!({ "name": "empty", "scopes": [] })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, created) = send(
        &app,
        Method::POST,
        "/api/v1/admin/tokens",
        Some(json!({ "name": "ci", "scopes": ["read"] })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let secret = created["token"].as_str().expect("token").to_owned();
    let token_id = created["info"]["id"].as_i64().expect("id");
    assert_eq!(created["info"]["name"], "ci");

    let (_, listed) = get(&app, "/api/v1/admin/tokens").await;
    let names: Vec<&str> = listed
        .as_array()
        .expect("token list")
        .iter()
        .map(|token| token["name"].as_str().expect("name"))
        .collect();
    assert!(names.contains(&"ci"));
    assert!(
        !listed.to_string().contains(&secret),
        "list must not leak the secret"
    );

    let (status, _) = get(&app, "/api/v1/admin/tokens").await;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = get_index(&app, "private", "demo", Some(&secret)).await;
    assert_eq!(status, StatusCode::OK, "the new token reads the index");

    let (status, _) = send(
        &app,
        Method::DELETE,
        &format!("/api/v1/admin/tokens/{token_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = get_index(&app, "private", "demo", Some(&secret)).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a revoked token is refused"
    );
}

#[sqlx::test]
async fn settings_put_validates_url(pool: PgPool) {
    let app = spawn(pool).await;

    for bad in ["ftp://files.example", "not a url", "curator.example"] {
        let (status, body) = send(
            &app,
            Method::PUT,
            "/api/v1/admin/settings",
            Some(json!({ "public_url": bad, "require_auth_for_read": true })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }

    let (status, body) = send(
        &app,
        Method::PUT,
        "/api/v1/admin/settings",
        Some(
            json!({ "public_url": "  https://curator.example/  ", "require_auth_for_read": false }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["public_url"], "https://curator.example/");
    assert_eq!(body["require_auth_for_read"], false);

    let (_, body) = send(
        &app,
        Method::PUT,
        "/api/v1/admin/settings",
        Some(json!({ "public_url": "   ", "require_auth_for_read": true })),
    )
    .await;
    assert!(
        body.get("public_url").is_none(),
        "an empty url is cleared: {body}"
    );

    let (_, body) = get(&app, "/api/v1/admin/settings").await;
    assert_eq!(body["require_auth_for_read"], true);
}

#[sqlx::test]
async fn stats_counts(pool: PgPool) {
    let app = spawn(pool.clone()).await;

    // Nothing has been checked yet: healthy, and never checked.
    let (status, stats) = get(&app, "/api/v1/admin/stats").await;
    assert_eq!(status, StatusCode::OK, "{stats}");
    let upstreams = stats["upstreams"].as_array().expect("upstreams");
    assert_eq!(upstreams.len(), 1, "one entry per remote repo");
    assert_eq!(upstreams[0]["repo"], "crates-io");
    assert_eq!(upstreams[0]["ok"], true);
    assert!(upstreams[0]["last_checked_at"].is_null());

    // Publishing checks the lower-ranked upstream, which leaves a state row.
    publish(&app, "private", "alpha", "0.1.0", "[]", &app.admin_token).await;
    publish(&app, "private", "beta", "0.1.0", "[]", &app.admin_token).await;

    let (status, stats) = get(&app, "/api/v1/admin/stats").await;
    assert_eq!(status, StatusCode::OK, "{stats}");
    assert_eq!(stats["repos"], 3);
    assert_eq!(stats["crates"], 2);
    assert_eq!(stats["versions"], 2);
    assert_eq!(stats["cached_blobs"], 2);
    let expected_bytes: i64 =
        sqlx::query_scalar("SELECT COALESCE(SUM(size), 0)::bigint FROM blobs")
            .fetch_one(&pool)
            .await
            .expect("blob bytes");
    assert!(expected_bytes > 0);
    assert_eq!(stats["blob_bytes"], expected_bytes);
    assert_eq!(stats["upstreams"][0]["ok"], true);
    assert!(!stats["upstreams"][0]["last_checked_at"].is_null());
}

#[sqlx::test]
async fn audit_paging(pool: PgPool) {
    let app = spawn(pool).await;
    for name in ["one", "two", "three", "four", "five"] {
        assert_eq!(create_local(&app, name).await, StatusCode::CREATED);
    }

    let (status, first) = get(
        &app,
        "/api/v1/admin/audit?page=1&per_page=2&action=repo.create",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["total"], 5);
    let items = first["items"].as_array().expect("items");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["target"], "five", "newest first");
    assert_eq!(items[1]["target"], "four");

    let (_, last) = get(
        &app,
        "/api/v1/admin/audit?page=3&per_page=2&action=repo.create",
    )
    .await;
    let items = last["items"].as_array().expect("items");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["target"], "one");

    let (_, none) = get(&app, "/api/v1/admin/audit?action=no.such.action").await;
    assert_eq!(none["total"], 0);
    assert_eq!(none["items"], json!([]));
}

#[sqlx::test]
async fn admin_routes_require_admin(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    let client = reqwest::Client::new();
    let url = format!("{}/api/v1/admin/repos", app.base);

    let anonymous = client.get(&url).send().await.expect("anonymous");
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);

    let (_, read_only) = tokens::create(&pool, None, "reader", &[Scope::Read], None)
        .await
        .expect("read token");
    let read = client
        .get(&url)
        .bearer_auth(&read_only)
        .send()
        .await
        .expect("read-only GET");
    assert_eq!(read.status(), StatusCode::OK, "GET routes need read scope");

    let write = client
        .post(&url)
        .bearer_auth(&read_only)
        .json(&json!({ "name": "nope", "kind": "local" }))
        .send()
        .await
        .expect("read-only POST");
    assert_eq!(write.status(), StatusCode::FORBIDDEN, "writes need admin");
}

#[sqlx::test]
async fn read_scope_reads_but_cannot_audit_or_settings(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    let (_, read_only) = tokens::create(&pool, None, "reader", &[Scope::Read], None)
        .await
        .expect("read token");
    let client = reqwest::Client::new();
    for path in ["/api/v1/admin/audit", "/api/v1/admin/settings"] {
        let response = client
            .get(format!("{}{path}", app.base))
            .bearer_auth(&read_only)
            .send()
            .await
            .expect("request");
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "GET {path}");
    }
}

#[sqlx::test]
async fn openapi_lists_admin_paths(pool: PgPool) {
    let app = spawn(pool).await;
    // Unauthenticated on purpose.
    let response = reqwest::Client::new()
        .get(format!("{}/api/openapi.json", app.base))
        .send()
        .await
        .expect("openapi request");
    assert_eq!(response.status(), StatusCode::OK);
    let doc: Value = response.json().await.expect("openapi JSON");
    let paths = doc["paths"].as_object().expect("paths object");
    assert!(
        paths.contains_key("/api/v1/admin/repos"),
        "{:?}",
        paths.keys()
    );
    assert!(paths.contains_key("/api/v1/admin/resolve/{virtual}/{crate}"));
    assert!(
        paths.contains_key("/api/v1/auth/login"),
        "auth routes are included"
    );
    let schemas = doc["components"]["schemas"].as_object().expect("schemas");
    for name in ["Repo", "CrateDetail", "CreatedToken", "Stats", "AuditEntry"] {
        assert!(schemas.contains_key(name), "missing schema {name}");
    }
}

/// Every error body is the cargo error shape, including axum's own rejections.
#[sqlx::test]
async fn malformed_admin_json_is_a_json_error(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    let response = reqwest::Client::new()
        .post(format!("{}/api/v1/admin/repos", app.base))
        .bearer_auth(&app.admin_token)
        .header("content-type", "application/json")
        .body("{not json")
        .send()
        .await
        .expect("admin request");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body: Value = response.json().await.expect("JSON error body");
    assert!(
        body["errors"][0]["detail"]
            .as_str()
            .is_some_and(|d| !d.is_empty()),
        "{body}"
    );
}

#[sqlx::test]
async fn wrong_method_on_admin_route_is_a_json_405(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    let (status, body) = send(&app, Method::PATCH, "/api/v1/admin/repos", None).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        body["errors"][0]["detail"],
        json!("method not allowed"),
        "{body}"
    );
}

#[sqlx::test]
async fn null_creator_token_unchanged(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    let (status, created) = send(
        &app,
        Method::POST,
        "/api/v1/admin/tokens",
        Some(json!({ "name": "legacy", "scopes": ["admin"] })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["info"]["created_by"], "admin");
    let secret = created["token"].as_str().expect("token").to_owned();
    let creator: Option<i64> =
        sqlx::query_scalar("SELECT created_by_user_id FROM api_tokens WHERE id = $1")
            .bind(created["info"]["id"].as_i64().expect("id"))
            .fetch_one(&pool)
            .await
            .expect("creator");
    assert_eq!(creator, None, "the password admin's tokens have no creator");

    let response = reqwest::Client::new()
        .get(format!("{}/api/v1/admin/audit", app.base))
        .bearer_auth(&secret)
        .send()
        .await
        .expect("audit request");
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "a NULL-creator admin token keeps admin"
    );

    let (_, read_only) = tokens::create(&pool, None, "old-read", &[Scope::Read], None)
        .await
        .expect("token made before GitHub sign-in");
    let response = reqwest::Client::new()
        .get(format!("{}/api/v1/admin/repos", app.base))
        .bearer_auth(&read_only)
        .send()
        .await
        .expect("repos request");
    assert_eq!(response.status(), StatusCode::OK, "NULL-creator read token");
}
