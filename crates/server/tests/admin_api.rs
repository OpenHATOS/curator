mod common;

use curator_core::{api::RepoKind, scope::Scope};
use curator_server::{
    auth::tokens,
    curation::{advisory::normalize_crate_name, engine, graph},
    repos::model::{self, get_repo},
};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{method, path},
};

use common::{
    ADVISORY_DB_PATH, TestApp, advisory_file, get_index, publish, serve_advisory_snapshot, spawn,
};

/// Sends one request to the admin API with the admin token and returns the
/// status and the parsed JSON body (`Null` for an empty body).
async fn send(
    app: &TestApp,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    send_as(app, &app.admin_token, method, path, body).await
}

/// Like [`send`], with `token` as the bearer credential.
async fn send_as(
    app: &TestApp,
    token: &str,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = reqwest::Client::new()
        .request(method, format!("{}{path}", app.base))
        .bearer_auth(token);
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
async fn crate_detail_carries_policy_state_and_reasons(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    cache_crate(&pool, "crates-io", "serde", &["0.9.34", "1.0.0"]).await;
    insert_advisory(
        &pool,
        "RUSTSEC-2099-0012",
        "serde",
        "vulnerability",
        &[">=1.0.0"],
    )
    .await;
    quiet_fresh_crate_rules(&app).await;
    // The detail answers through the remote index, so the upstream must serve both versions.
    let mut lines = String::new();
    for vers in ["0.9.34", "1.0.0"] {
        let line = json!({ "name": "serde", "vers": vers, "deps": [], "cksum": "00", "features": {}, "yanked": false });
        lines.push_str(&line.to_string());
        lines.push('\n');
    }
    Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(ResponseTemplate::new(200).set_body_string(lines))
        .mount(&app.upstream)
        .await;
    let detail_path = "/api/v1/admin/repos/crates-io/crates/serde";

    let (status, detail) = get(&app, detail_path).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let old = &detail["versions"][0];
    assert_eq!(old["version"], "0.9.34");
    assert_eq!(old["policy"], "blocked");
    assert_eq!(rule_names(&old["blocked_reasons"]), ["vulnerable"]);
    assert_eq!(
        old["blocked_reasons"][0]["advisory_id"],
        "RUSTSEC-2099-0012"
    );
    assert_eq!(old["dry_run_reasons"], json!([]));
    assert_eq!(old["waived_reasons"], json!([]));
    let fixed = &detail["versions"][1];
    assert_eq!(fixed["version"], "1.0.0");
    assert_eq!(fixed["policy"], "allowed");
    assert_eq!(fixed["blocked_reasons"], json!([]));

    // A dry-run rule reports its reasons without blocking.
    let (status, body) = put_rule(&app, "vulnerable", true, "dry_run", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, detail) = get(&app, detail_path).await;
    let old = &detail["versions"][0];
    assert_eq!(old["policy"], "dry_run");
    assert_eq!(old["blocked_reasons"], json!([]));
    assert_eq!(rule_names(&old["dry_run_reasons"]), ["vulnerable"]);

    // A waiver lifts the firing rule, and the reasons say so.
    let (status, body) = put_rule(&app, "vulnerable", true, "enforce", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(
        &app,
        Method::POST,
        &format!("{CURATION}/waivers"),
        Some(json!({
            "repo": "crates-io",
            "crate": "serde",
            "rule": "vulnerable",
            "version_req": "=0.9.34",
            "reason": "vetted by the team",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (_, detail) = get(&app, detail_path).await;
    let old = &detail["versions"][0];
    assert_eq!(old["policy"], "waived");
    assert_eq!(old["blocked_reasons"], json!([]));
    assert_eq!(rule_names(&old["waived_reasons"]), ["vulnerable"]);

    // Local repos are never gated: no policy, and no reasons.
    publish(&app, "private", "demo", "0.1.0", "[]", &app.admin_token).await;
    let (_, detail) = get(&app, "/api/v1/admin/repos/private/crates/demo").await;
    let version = &detail["versions"][0];
    assert!(version.get("policy").is_none(), "{version}");
    assert_eq!(version["blocked_reasons"], json!([]));
    assert_eq!(version["dry_run_reasons"], json!([]));
    assert_eq!(version["waived_reasons"], json!([]));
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

// Curation admin API. These tests cache crates straight into the database, so
// no upstream is contacted unless a test mounts one.

const CURATION: &str = "/api/v1/admin/curation";

/// Caches `name` in the repo called `repo`, one row per version.
async fn cache_crate(pool: &PgPool, repo: &str, name: &str, versions: &[&str]) {
    let (repo_id,): (i64,) = sqlx::query_as("SELECT id FROM repositories WHERE name = $1")
        .bind(repo)
        .fetch_one(pool)
        .await
        .expect("repo exists");
    let (crate_id,): (i64,) = sqlx::query_as(
        "INSERT INTO crates (repo_id, name, name_lower, normalized_name) \
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(repo_id)
    .bind(name)
    .bind(name.to_lowercase())
    .bind(normalize_crate_name(name))
    .fetch_one(pool)
    .await
    .expect("insert crate");
    for version in versions {
        sqlx::query(
            "INSERT INTO crate_versions (crate_id, version, version_key, index_line, cksum) \
             VALUES ($1, $2, $2, '{}'::jsonb, 'deadbeef')",
        )
        .bind(crate_id)
        .bind(*version)
        .execute(pool)
        .await
        .expect("insert version");
    }
}

/// Inserts an advisory against `crate_name` that the versions matching
/// `patched` fix.
async fn insert_advisory(pool: &PgPool, id: &str, crate_name: &str, kind: &str, patched: &[&str]) {
    let patched: Vec<String> = patched.iter().map(|req| (*req).to_owned()).collect();
    sqlx::query(
        "INSERT INTO advisories \
         (id, crate_name_lower, normalized_name, kind, title, date, patched) \
         VALUES ($1, $2, $3, $4, $5, '2026-01-01', $6)",
    )
    .bind(id)
    .bind(crate_name.to_lowercase())
    .bind(normalize_crate_name(crate_name))
    .bind(kind)
    .bind(format!("{id} test advisory"))
    .bind(patched)
    .execute(pool)
    .await
    .expect("insert advisory");
}

/// Writes one rule's settings through the admin API.
async fn put_rule(
    app: &TestApp,
    rule: &str,
    enabled: bool,
    mode: &str,
    params: Value,
) -> (StatusCode, Value) {
    send(
        app,
        Method::PUT,
        &format!("{CURATION}/rules/{rule}"),
        Some(json!({ "enabled": enabled, "mode": mode, "params": params })),
    )
    .await
}

/// Turns off the two rules that fire on every freshly cached crate, so a test
/// sees only the rules it is about.
async fn quiet_fresh_crate_rules(app: &TestApp) {
    for rule in ["immature", "single_version"] {
        let (status, body) = put_rule(app, rule, false, "enforce", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
}

/// Records the current verdicts of `name` in `repo`, as an index request does.
async fn record_verdicts(app: &TestApp, repo: &str, name: &str) {
    let repo = get_repo(&app.pool, repo)
        .await
        .expect("repo query")
        .expect("repo exists");
    let verdicts = engine::evaluate_crate(&app.state, &repo, name)
        .await
        .expect("evaluate");
    engine::record_changes(&app.state, &repo, name, &verdicts)
        .await
        .expect("record verdicts");
}

async fn audit_count(pool: &PgPool, action: &str, target: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = $1 AND target = $2")
        .bind(action)
        .bind(target)
        .fetch_one(pool)
        .await
        .expect("count audit rows")
}

/// The `rule` names of a list of reasons, in order.
fn rule_names(reasons: &Value) -> Vec<&str> {
    reasons
        .as_array()
        .expect("reason list")
        .iter()
        .map(|reason| reason["rule"].as_str().expect("rule name"))
        .collect()
}

#[sqlx::test]
async fn rules_list_returns_five_defaults(pool: PgPool) {
    let app = spawn(pool).await;
    let (status, body) = get(&app, &format!("{CURATION}/rules")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rules = body.as_array().expect("rule list");
    let names: Vec<&str> = rules
        .iter()
        .map(|rule| rule["rule"].as_str().expect("rule name"))
        .collect();
    assert_eq!(
        names,
        [
            "immature",
            "single_version",
            "stale",
            "unmaintained",
            "vulnerable"
        ]
    );
    for rule in rules {
        assert_eq!(rule["enabled"], true, "{rule}");
        assert_eq!(rule["mode"], "enforce", "{rule}");
    }
    let params = |name: &str| {
        rules
            .iter()
            .find(|rule| rule["rule"] == name)
            .expect("seeded rule")["params"]
            .clone()
    };
    assert_eq!(
        params("immature"),
        json!({ "min_age_days": 2, "relax_cve": true, "relax_min_cvss": null })
    );
    assert_eq!(params("stale"), json!({ "max_age_months": 18 }));
    assert_eq!(params("vulnerable"), json!({ "include_unsound": false }));
    assert_eq!(params("unmaintained"), json!({}));
}

#[sqlx::test]
async fn rule_update_requires_admin_scope(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    cache_crate(&pool, "crates-io", "serde", &["1.0.0"]).await;
    let (_, read_only) = tokens::create(&pool, None, "reader", &[Scope::Read], None)
        .await
        .expect("read token");

    let (status, body) = send_as(
        &app,
        &read_only,
        Method::PUT,
        &format!("{CURATION}/rules/immature"),
        Some(json!({ "enabled": false, "mode": "enforce", "params": {} })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (_, rules) = get(&app, &format!("{CURATION}/rules")).await;
    assert_eq!(rules[0]["rule"], "immature");
    assert_eq!(rules[0]["enabled"], true, "a refused write changes nothing");

    // Reads need only the read scope.
    for read in [
        format!("{CURATION}/rules"),
        format!("{CURATION}/waivers"),
        format!("{CURATION}/blocked"),
        format!("{CURATION}/advisories"),
        format!("{CURATION}/advisories/status"),
    ] {
        let (status, body) = send_as(&app, &read_only, Method::GET, &read, None).await;
        assert_eq!(status, StatusCode::OK, "GET {read}: {body}");
    }
    // Not 403: the read scope is enough, and the crate is simply not cached.
    let (status, _) = send_as(
        &app,
        &read_only,
        Method::GET,
        &format!("{CURATION}/evaluate?repo=crates-io&crate=tokio&version=1.0.0"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Every write needs admin.
    let writes = [
        (
            Method::POST,
            format!("{CURATION}/waivers"),
            Some(json!({ "repo": "crates-io", "crate": "serde", "reason": "x" })),
        ),
        (Method::DELETE, format!("{CURATION}/waivers/1"), None),
        (Method::POST, format!("{CURATION}/advisories/sync"), None),
    ];
    for (verb, uri, body) in writes {
        let (status, _) = send_as(&app, &read_only, verb.clone(), &uri, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{verb} {uri} needs admin");
    }
    assert_eq!(
        audit_count(&pool, "curation.waiver.create", "serde").await,
        0
    );
}

#[sqlx::test]
async fn rule_update_validates_params(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    let cases = [
        ("immature", json!({ "min_age_days": -1 })),
        ("stale", json!({ "max_age_months": -3 })),
        ("immature", json!({ "relax_min_cvss": -0.5 })),
        ("immature", json!({ "relax_min_cvss": 11.0 })),
        ("immature", json!({ "min_age_day": 0 })),
        ("unmaintained", json!({ "anything": 1 })),
    ];
    for (rule, params) in cases {
        let (status, body) = put_rule(&app, rule, true, "enforce", params.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{rule} {params}: {body}");
    }
    let (status, _) = put_rule(&app, "bogus", true, "enforce", json!({})).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "an unknown rule is not found"
    );
    let (status, _) = put_rule(&app, "immature", true, "warn", json!({})).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "an unknown mode is refused"
    );

    let (_, rules) = get(&app, &format!("{CURATION}/rules")).await;
    assert_eq!(
        rules[0]["params"],
        json!({ "min_age_days": 2, "relax_cve": true, "relax_min_cvss": null }),
        "refused writes leave the stored parameters alone"
    );
    assert_eq!(
        audit_count(&pool, "curation.rule.update", "immature").await,
        0
    );

    let (status, body) = put_rule(
        &app,
        "immature",
        true,
        "dry_run",
        json!({ "min_age_days": 5, "relax_cve": false, "relax_min_cvss": 7.5 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "dry_run");
    assert_eq!(body["params"]["min_age_days"], 5);
    assert_eq!(
        audit_count(&pool, "curation.rule.update", "immature").await,
        1
    );

    let (status, body) = put_rule(&app, "unmaintained", true, "enforce", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["params"],
        json!({}),
        "null parameters are stored as {{}}"
    );
}

#[sqlx::test]
async fn waiver_create_via_virtual_repo_resolves_owner(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    cache_crate(&pool, "crates-io", "serde", &["0.9.34", "1.0.0"]).await;

    let (status, body) = send(
        &app,
        Method::POST,
        &format!("{CURATION}/waivers"),
        Some(json!({
            "repo": "rust",
            "crate": "serde",
            "rule": "vulnerable",
            "version_req": "<1.0.0",
            "reason": "vetted by the team",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        body["repo"], "crates-io",
        "the waiver belongs to the owning member"
    );
    assert_eq!(body["crate_name"], "serde");
    assert_eq!(body["rule"], "vulnerable");
    assert_eq!(body["version_req"], "<1.0.0");
    assert_eq!(body["active"], true);
    assert_eq!(
        audit_count(&pool, "curation.waiver.create", "serde").await,
        1
    );
}

#[sqlx::test]
async fn waiver_create_rejects_local_repo(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    cache_crate(&pool, "private", "tokio", &["1.0.0"]).await;

    for repo in ["private", "rust"] {
        let (status, body) = send(
            &app,
            Method::POST,
            &format!("{CURATION}/waivers"),
            Some(json!({ "repo": repo, "crate": "tokio", "reason": "x" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{repo}: {body}");
        assert!(
            body["errors"][0]["detail"]
                .as_str()
                .is_some_and(|detail| detail.contains("remote repositories")),
            "{repo}: {body}"
        );
    }
}

#[sqlx::test]
async fn waiver_create_validates_input(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    cache_crate(&pool, "crates-io", "serde", &["1.0.0"]).await;
    let cases = [
        json!({ "repo": "nope", "crate": "serde", "reason": "x" }),
        json!({ "repo": "crates-io", "crate": "serde", "reason": "   " }),
        json!({ "repo": "crates-io", "crate": "serde", "reason": "x", "version_req": "not a req" }),
        json!({ "repo": "crates-io", "crate": "serde", "reason": "x", "rule": "bogus" }),
        json!({ "repo": "crates-io", "crate": "serde", "reason": "x", "expires_at": "2020-01-01T00:00:00Z" }),
        json!({ "repo": "crates-io", "crate": "bad name!", "reason": "x" }),
    ];
    for case in cases {
        let (status, body) = send(
            &app,
            Method::POST,
            &format!("{CURATION}/waivers"),
            Some(case.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{case}: {body}");
    }
    let (status, body) = send(
        &app,
        Method::POST,
        &format!("{CURATION}/waivers"),
        Some(json!({ "repo": "crates-io", "crate": "tokio", "reason": "x" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "an uncached crate: {body}");
}

#[sqlx::test]
async fn waiver_create_matches_spelling_and_treats_blank_version_as_omitted(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    cache_crate(&pool, "crates-io", "serde_yaml", &["0.9.34"]).await;

    let (status, body) = send(
        &app,
        Method::POST,
        &format!("{CURATION}/waivers"),
        Some(json!({
            "repo": "crates-io",
            "crate": "serde-yaml",
            "version_req": "  ",
            "reason": "vetted by the team",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        body["crate_name"], "serde_yaml",
        "stored under the cached spelling"
    );
    assert_eq!(
        body["version_req"],
        Value::Null,
        "a blank requirement covers every version"
    );
    assert_eq!(body["rule"], Value::Null, "no rule covers every rule");
}

#[sqlx::test]
async fn waiver_list_and_revoke(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    cache_crate(&pool, "crates-io", "serde", &["1.0.0"]).await;
    let (status, body) = send(
        &app,
        Method::POST,
        &format!("{CURATION}/waivers"),
        Some(json!({ "repo": "crates-io", "crate": "serde", "reason": "vetted" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].as_i64().expect("waiver id");

    let (_, listed) = get(&app, &format!("{CURATION}/waivers?repo=crates-io")).await;
    assert_eq!(listed.as_array().expect("waiver list").len(), 1);
    let (_, other) = get(&app, &format!("{CURATION}/waivers?repo=private")).await;
    assert_eq!(other, json!([]), "the filter limits the list to one repo");
    let (status, _) = get(&app, &format!("{CURATION}/waivers?repo=nope")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = send(
        &app,
        Method::DELETE,
        &format!("{CURATION}/waivers/{id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        audit_count(&pool, "curation.waiver.revoke", "serde").await,
        1
    );

    let (_, active) = get(&app, &format!("{CURATION}/waivers?repo=crates-io")).await;
    assert_eq!(active, json!([]), "a revoked waiver is hidden by default");
    let (_, all) = get(
        &app,
        &format!("{CURATION}/waivers?repo=crates-io&include_inactive=true"),
    )
    .await;
    assert_eq!(all[0]["active"], false);

    let (status, _) = send(
        &app,
        Method::DELETE,
        &format!("{CURATION}/waivers/{id}"),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a second revoke finds nothing"
    );
}

#[sqlx::test]
async fn evaluate_endpoint_shows_waived_reasons(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    cache_crate(&pool, "crates-io", "serde", &["0.9.34", "1.0.0"]).await;
    cache_crate(&pool, "private", "tokio", &["1.0.0"]).await;
    insert_advisory(
        &pool,
        "RUSTSEC-2099-0010",
        "serde",
        "vulnerability",
        &[">=1.0.0"],
    )
    .await;
    let (status, _) = put_rule(&app, "single_version", false, "enforce", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    // Freshly cached versions are young: immature reports them without blocking.
    let (status, _) = put_rule(&app, "immature", true, "dry_run", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let evaluate = format!("{CURATION}/evaluate?repo=crates-io&crate=serde&version=0.9.34");

    let (status, body) = get(&app, &evaluate).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["is_blocked"], true);
    assert_eq!(rule_names(&body["blocked"]), ["vulnerable"]);
    assert_eq!(body["blocked"][0]["advisory_id"], "RUSTSEC-2099-0010");
    assert_eq!(rule_names(&body["dry_run"]), ["immature"]);
    assert_eq!(body["waived"], json!([]));

    let (status, body) = send(
        &app,
        Method::POST,
        &format!("{CURATION}/waivers"),
        Some(json!({
            "repo": "crates-io",
            "crate": "serde",
            "rule": "vulnerable",
            "version_req": "<1.0.0",
            "reason": "vetted by the team",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let (_, body) = get(&app, &evaluate).await;
    assert_eq!(body["is_blocked"], false, "{body}");
    assert_eq!(body["blocked"], json!([]));
    assert_eq!(rule_names(&body["waived"]), ["vulnerable"]);
    assert_eq!(rule_names(&body["dry_run"]), ["immature"]);

    let (_, through_virtual) = get(
        &app,
        &format!("{CURATION}/evaluate?repo=rust&crate=serde&version=0.9.34"),
    )
    .await;
    assert_eq!(through_virtual["repo"], "crates-io");
    assert_eq!(rule_names(&through_virtual["waived"]), ["vulnerable"]);

    let (status, _) = get(
        &app,
        &format!("{CURATION}/evaluate?repo=crates-io&crate=serde&version=9.9.9"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "an uncached version");

    // A local member owns tokio, so the virtual repo is not gated.
    let (status, body) = get(
        &app,
        &format!("{CURATION}/evaluate?repo=rust&crate=tokio&version=1.0.0"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["repo"], "private");
    assert_eq!(body["is_blocked"], false);
    assert_eq!(body["blocked"], json!([]));
}

#[sqlx::test]
async fn blocked_lists_enforced_blocks_only(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    cache_crate(&pool, "crates-io", "serde", &["0.9.34", "1.0.0"]).await;
    insert_advisory(
        &pool,
        "RUSTSEC-2099-0011",
        "serde",
        "vulnerability",
        &[">=1.0.0"],
    )
    .await;
    quiet_fresh_crate_rules(&app).await;
    record_verdicts(&app, "crates-io", "serde").await;

    let (status, body) = get(&app, &format!("{CURATION}/blocked?repo=crates-io")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 1, "{body}");
    assert_eq!(body["items"][0]["repo"], "crates-io");
    assert_eq!(body["items"][0]["crate_name"], "serde");
    assert_eq!(body["items"][0]["version"], "0.9.34");
    assert_eq!(body["items"][0]["rules"], json!(["vulnerable"]));

    // A dry-run hit reports but does not block, so it is not listed.
    let (status, _) = put_rule(&app, "vulnerable", true, "dry_run", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    record_verdicts(&app, "crates-io", "serde").await;
    let (_, body) = get(&app, &format!("{CURATION}/blocked")).await;
    assert_eq!(body["total"], 0, "{body}");
    assert_eq!(body["items"], json!([]));

    let (status, _) = get(&app, &format!("{CURATION}/blocked?repo=nope")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn advisory_sync_endpoint_runs_sync(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    let (status, body) = get(&app, &format!("{CURATION}/advisories/status")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "never");
    assert_eq!(body["synced_at"], Value::Null);
    assert_eq!(body["advisory_count"], 0);

    serve_advisory_snapshot(
        &app.advisory_db,
        "\"v1\"",
        &[(
            "serde_yaml/RUSTSEC-2024-0001.md",
            advisory_file("RUSTSEC-2024-0001", "serde_yaml"),
        )],
    )
    .await;
    let (status, body) = send(
        &app,
        Method::POST,
        &format!("{CURATION}/advisories/sync"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["advisories"], 1);
    assert_eq!(body["changed"], true);
    assert_eq!(
        audit_count(&pool, "curation.advisory.sync", "rustsec").await,
        1
    );

    let (_, body) = get(&app, &format!("{CURATION}/advisories/status")).await;
    assert_eq!(body["status"], "ok");
    assert_eq!(body["advisory_count"], 1);
    assert!(!body["synced_at"].is_null(), "{body}");

    let (_, body) = get(&app, &format!("{CURATION}/advisories?crate=serde-yaml")).await;
    assert_eq!(body["total"], 1, "{body}");
    assert_eq!(body["items"][0]["id"], "RUSTSEC-2024-0001");
    let (_, body) = get(&app, &format!("{CURATION}/advisories?crate=hyper")).await;
    assert_eq!(body["total"], 0);
}

#[sqlx::test]
async fn advisory_sync_failure_keeps_data_and_returns_503(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    serve_advisory_snapshot(
        &app.advisory_db,
        "\"v1\"",
        &[(
            "serde_yaml/RUSTSEC-2024-0001.md",
            advisory_file("RUSTSEC-2024-0001", "serde_yaml"),
        )],
    )
    .await;
    let sync = format!("{CURATION}/advisories/sync");
    let (status, body) = send(&app, Method::POST, &sync, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    Mock::given(method("GET"))
        .and(path(ADVISORY_DB_PATH))
        .respond_with(ResponseTemplate::new(500))
        .mount(&app.advisory_db)
        .await;
    let (status, body) = send(&app, Method::POST, &sync, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");

    let (_, status_body) = get(&app, &format!("{CURATION}/advisories/status")).await;
    assert_eq!(status_body["status"], "error");
    assert!(!status_body["error"].is_null(), "{status_body}");
    assert_eq!(
        status_body["advisory_count"], 1,
        "the last good rows are kept"
    );
    assert_eq!(
        audit_count(&pool, "curation.advisory.sync", "rustsec").await,
        2
    );
}

#[sqlx::test]
async fn openapi_lists_curation_paths(pool: PgPool) {
    let app = spawn(pool).await;
    let doc: Value = reqwest::Client::new()
        .get(format!("{}/api/openapi.json", app.base))
        .send()
        .await
        .expect("openapi request")
        .json()
        .await
        .expect("openapi JSON");
    let paths = doc["paths"].as_object().expect("paths object");
    for path in [
        "/api/v1/admin/curation/rules",
        "/api/v1/admin/curation/rules/{rule}",
        "/api/v1/admin/curation/waivers",
        "/api/v1/admin/curation/waivers/{id}",
        "/api/v1/admin/curation/evaluate",
        "/api/v1/admin/curation/blocked",
        "/api/v1/admin/curation/advisories",
        "/api/v1/admin/curation/advisories/status",
        "/api/v1/admin/curation/advisories/sync",
    ] {
        assert!(paths.contains_key(path), "missing {path}");
    }
    let schemas = doc["components"]["schemas"].as_object().expect("schemas");
    for name in [
        "RuleView",
        "WaiverView",
        "VerdictView",
        "ReasonView",
        "AdvisoryView",
        "SyncStatusView",
        "BlockedVersionView",
    ] {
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

// Dependency graph routes.

/// One dependency as an index line carries it.
fn dep(name: &str, req: &str) -> Value {
    json!({ "name": name, "req": req, "features": [], "optional": false, "kind": "normal" })
}

/// Writes the edges of an already cached version, as the cache does.
async fn link(pool: &PgPool, repo: &str, name: &str, vers: &str, deps: Value) {
    let (version_id,): (i64,) = sqlx::query_as(
        "SELECT cv.id FROM crate_versions cv \
         JOIN crates c ON c.id = cv.crate_id \
         JOIN repositories r ON r.id = c.repo_id \
         WHERE r.name = $1 AND c.name_lower = $2 AND cv.version = $3",
    )
    .bind(repo)
    .bind(name)
    .bind(vers)
    .fetch_one(pool)
    .await
    .expect("cached version");
    let line = json!({ "name": name, "vers": vers, "deps": deps });
    let mut tx = pool.begin().await.expect("begin");
    graph::write_edges(&mut tx, version_id, &line)
        .await
        .expect("write edges");
    tx.commit().await.expect("commit");
}

#[sqlx::test]
async fn graph_routes_404_for_unknown_repo_crate_or_version(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    cache_crate(&pool, "crates-io", "serde", &["1.0.0"]).await;
    for path in [
        "/api/v1/admin/repos/crates-io/crates/serde/versions/9.9.9/dependencies",
        "/api/v1/admin/repos/crates-io/crates/serde/versions/9.9.9/dependents",
        "/api/v1/admin/repos/crates-io/crates/nosuch/versions/1.0.0/dependencies",
        "/api/v1/admin/repos/nosuch/crates/serde/versions/1.0.0/dependencies",
    ] {
        let (status, body) = get(&app, path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
    }
}

#[sqlx::test]
async fn graph_routes_resolve_virtual_repo_to_its_owner(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    cache_crate(&pool, "crates-io", "serde", &["1.0.0"]).await;
    cache_crate(&pool, "crates-io", "app", &["1.0.0"]).await;
    link(
        &pool,
        "crates-io",
        "app",
        "1.0.0",
        json!([dep("serde", "^1.0")]),
    )
    .await;
    let upstream = get_repo(&pool, "crates-io")
        .await
        .expect("repo query")
        .expect("crates-io exists");
    let virtual_repo = model::create_repo(&pool, "all", RepoKind::Virtual, json!({}))
        .await
        .expect("virtual repo");
    model::set_members(&pool, virtual_repo.id, &[upstream.id])
        .await
        .expect("set members");

    let (status, body) = get(
        &app,
        "/api/v1/admin/repos/all/crates/app/versions/1.0.0/dependencies",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body[0]["crate_name"], "serde", "{body}");
    assert_eq!(body[0]["resolved_version"], "1.0.0", "{body}");
    assert_eq!(body[0]["approximate"], true, "{body}");

    let (status, body) = get(
        &app,
        "/api/v1/admin/repos/all/crates/serde/versions/1.0.0/dependents",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body[0]["crate_name"], "app", "{body}");
    assert_eq!(body[0]["version"], "1.0.0", "{body}");
}

#[sqlx::test]
async fn graph_depth_query_defaults_to_three_and_is_clamped(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    // link00 -> link01 -> ... -> link11
    for i in 0..12 {
        let name = format!("link{i:02}");
        cache_crate(&pool, "crates-io", &name, &["1.0.0"]).await;
        let deps = if i < 11 {
            json!([dep(&format!("link{:02}", i + 1), "1")])
        } else {
            json!([])
        };
        link(&pool, "crates-io", &name, "1.0.0", deps).await;
    }
    let base = "/api/v1/admin/repos/crates-io/crates/link00/versions/1.0.0/dependencies";

    let (status, body) = get(&app, base).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.as_array().map(Vec::len), Some(3), "default depth is 3");

    let (_, body) = get(&app, &format!("{base}?depth=99")).await;
    let nodes = body.as_array().expect("array");
    assert_eq!(nodes.len(), 10, "{body}");
    assert_eq!(
        nodes.iter().filter_map(|n| n["depth"].as_u64()).max(),
        Some(10)
    );

    let (_, body) = get(&app, &format!("{base}?depth=0")).await;
    assert_eq!(
        body.as_array().map(Vec::len),
        Some(1),
        "depth 0 is raised to 1"
    );
}

#[sqlx::test]
async fn impact_route_lists_affected_versions_or_404s(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    cache_crate(&pool, "crates-io", "serde", &["1.0.0"]).await;
    insert_advisory(
        &pool,
        "RUSTSEC-2099-0030",
        "serde",
        "vulnerability",
        &[">=2.0.0"],
    )
    .await;

    let (status, body) = get(
        &app,
        "/api/v1/admin/curation/advisories/RUSTSEC-2099-0030/impact",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body[0]["version"], "1.0.0", "{body}");
    assert_eq!(body[0]["repo"], "crates-io", "{body}");

    let (status, _) = get(
        &app,
        "/api/v1/admin/curation/advisories/RUSTSEC-2099-9999/impact",
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn graph_routes_match_hyphen_and_underscore_crate_names(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    // Cached under the underscore spelling, and depended on with a hyphen.
    cache_crate(&pool, "crates-io", "pretty_env", &["1.0.0", "1.0.1"]).await;
    cache_crate(&pool, "crates-io", "my-app", &["1.0.0"]).await;
    link(
        &pool,
        "crates-io",
        "my-app",
        "1.0.0",
        json!([dep("pretty-env", "^1.0")]),
    )
    .await;
    // Pinned to 1.0.0, so it is the dependent of the affected version.
    cache_crate(&pool, "crates-io", "legacy", &["1.0.0"]).await;
    link(
        &pool,
        "crates-io",
        "legacy",
        "1.0.0",
        json!([dep("pretty_env", "=1.0.0")]),
    )
    .await;
    insert_advisory(
        &pool,
        "RUSTSEC-2099-0031",
        "pretty-env",
        "vulnerability",
        &[">=1.0.1"],
    )
    .await;

    // Each spelling of the crate name reaches the same cached crate.
    for name in ["pretty_env", "pretty-env"] {
        let (status, body) = get(
            &app,
            &format!("/api/v1/admin/repos/crates-io/crates/{name}/versions/1.0.1/dependents"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{name}: {body}");
        assert_eq!(body[0]["crate_name"], "my-app", "{name}: {body}");
        assert_eq!(body[0]["depends_on_crate"], "pretty_env", "{name}: {body}");
        assert_eq!(body[0]["depends_on_version"], "1.0.1", "{name}: {body}");
    }

    let (status, body) = get(
        &app,
        "/api/v1/admin/repos/crates-io/crates/my_app/versions/1.0.0/dependencies",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body[0]["crate_name"], "pretty-env", "{body}");
    assert_eq!(body[0]["resolved_version"], "1.0.1", "{body}");

    // The advisory is spelled with a hyphen and the crate with an underscore.
    let (status, body) = get(
        &app,
        "/api/v1/admin/curation/advisories/RUSTSEC-2099-0031/impact",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body[0]["crate_name"], "pretty_env", "{body}");
    assert_eq!(body[0]["version"], "1.0.0", "{body}");
    assert_eq!(body[0]["dependents"][0]["crate_name"], "legacy", "{body}");
    assert_eq!(
        body[0]["dependents"][0]["depends_on_version"], "1.0.0",
        "{body}"
    );
}
