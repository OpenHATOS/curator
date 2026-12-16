mod common;

use curator_core::{api::Settings, scope::Scope};
use curator_server::{
    auth::{sha256_hex, tokens},
    settings,
};
use reqwest::{StatusCode, header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use common::{
    TestApp, crate_bytes, get_index, publish, publish_body, raw_publish, spawn, spawn_with,
};

const NO_DEPS: &str = "[]";

fn first_line(index: &str) -> Value {
    serde_json::from_str(index.lines().next().expect("index has a line")).expect("index JSON")
}

async fn download(
    app: &TestApp,
    repo: &str,
    name: &str,
    vers: &str,
    token: &str,
) -> reqwest::Response {
    reqwest::Client::new()
        .get(format!(
            "{}/r/{repo}/api/v1/crates/{name}/{vers}/download",
            app.base
        ))
        .bearer_auth(token)
        .send()
        .await
        .expect("download request")
}

#[sqlx::test]
async fn config_json_shape(pool: PgPool) {
    let app = spawn(pool).await;
    let response = reqwest::get(format!("{}/r/private/index/config.json", app.base))
        .await
        .expect("config request");
    assert_eq!(response.status(), StatusCode::OK);
    let config: Value = response.json().await.expect("config JSON");
    assert!(
        config["dl"]
            .as_str()
            .expect("dl string")
            .ends_with("/r/private/api/v1/crates"),
        "{config}"
    );
    assert_eq!(config["auth-required"], json!(true));
}

#[sqlx::test]
async fn unknown_repo_is_404(pool: PgPool) {
    let app = spawn(pool).await;
    let (status, _) = get_index(&app, "nope", "demo", Some(&app.admin_token)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn index_requires_auth_by_default(pool: PgPool) {
    let app = spawn(pool).await;
    let response = reqwest::get(format!("{}/r/private/index/de/mo/demo", app.base))
        .await
        .expect("index request");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let challenge = response
        .headers()
        .get(header::WWW_AUTHENTICATE)
        .expect("WWW-Authenticate header")
        .to_str()
        .expect("ascii header");
    assert!(challenge.starts_with("Cargo login_url="), "{challenge}");
}

#[sqlx::test]
async fn publish_then_index_and_download(pool: PgPool) {
    let app = spawn(pool).await;
    let response = publish(&app, "private", "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);

    let (status, index) = get_index(&app, "private", "demo", Some(&app.admin_token)).await;
    assert_eq!(status, StatusCode::OK);
    let line = first_line(&index);
    let bytes = crate_bytes("demo", "0.1.0");
    assert_eq!(line["cksum"], json!(hex::encode(Sha256::digest(&bytes))));
    assert_eq!(line["yanked"], json!(false));

    let response = download(&app, "private", "demo", "0.1.0", &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/x-tar"
    );
    assert_eq!(
        response.bytes().await.expect("body").as_ref(),
        bytes.as_slice()
    );
}

#[sqlx::test]
async fn index_served_for_mixed_case_name(pool: PgPool) {
    let app = spawn(pool).await;
    let response = publish(
        &app,
        "private",
        "Foo_Bar",
        "1.0.0",
        NO_DEPS,
        &app.admin_token,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let response = reqwest::Client::new()
        .get(format!("{}/r/private/index/fo/o_/foo_bar", app.base))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("index request");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.text().await.expect("index body");
    assert_eq!(first_line(&body)["name"], json!("Foo_Bar"));
}

#[sqlx::test]
async fn publish_rejects_normalized_duplicate(pool: PgPool) {
    let app = spawn(pool).await;
    let token = &app.admin_token;
    let response = publish(&app, "private", "Foo_Bar", "1.0.0", NO_DEPS, token).await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = publish(&app, "private", "foo-bar", "2.0.0", NO_DEPS, token).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[sqlx::test]
async fn publish_rejects_duplicate_version(pool: PgPool) {
    let app = spawn(pool).await;
    let token = &app.admin_token;
    let response = publish(&app, "private", "demo", "0.1.0", NO_DEPS, token).await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = publish(&app, "private", "demo", "0.1.0", NO_DEPS, token).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[sqlx::test]
async fn publish_rejects_build_metadata_duplicate(pool: PgPool) {
    let app = spawn(pool).await;
    let token = &app.admin_token;
    let response = publish(&app, "private", "demo", "1.0.0+a", NO_DEPS, token).await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = publish(&app, "private", "demo", "1.0.0+b", NO_DEPS, token).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[sqlx::test]
async fn download_prerelease(pool: PgPool) {
    let app = spawn(pool).await;
    let token = &app.admin_token;
    let response = publish(&app, "private", "demo", "1.0.0-alpha.1", NO_DEPS, token).await;
    assert_eq!(response.status(), StatusCode::OK);

    let response = download(&app, "private", "demo", "1.0.0-alpha.1", token).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.bytes().await.expect("body").as_ref(),
        crate_bytes("demo", "1.0.0-alpha.1").as_slice()
    );
}

#[sqlx::test]
async fn publish_over_limit_returns_413(pool: PgPool) {
    let app = spawn_with(pool, |cfg| cfg.max_publish_bytes = 1024).await;
    let response = raw_publish(&app, "private", vec![0_u8; 4096], &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let body: Value = response.json().await.expect("cargo error JSON");
    assert!(
        body["errors"][0]["detail"]
            .as_str()
            .is_some_and(|d| !d.is_empty()),
        "{body}"
    );
}

#[sqlx::test]
async fn yank_and_unyank(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    let client = reqwest::Client::new();
    let response = publish(&app, "private", "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);
    let (_, read_token) = tokens::create(&pool, None, "reader", &[Scope::Read], None)
        .await
        .expect("read token");
    let yank_url = format!("{}/r/private/api/v1/crates/demo/0.1.0/yank", app.base);
    let unyank_url = format!("{}/r/private/api/v1/crates/demo/0.1.0/unyank", app.base);

    let response = client
        .delete(&yank_url)
        .bearer_auth(&read_token)
        .send()
        .await
        .expect("yank request");
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = client
        .delete(&yank_url)
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("yank request");
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await.expect("yank JSON");
    assert_eq!(body, json!({"ok": true}));
    let (_, index) = get_index(&app, "private", "demo", Some(&app.admin_token)).await;
    assert_eq!(first_line(&index)["yanked"], json!(true));

    let response = client
        .put(&unyank_url)
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("unyank request");
    assert_eq!(response.status(), StatusCode::OK);
    let (_, index) = get_index(&app, "private", "demo", Some(&app.admin_token)).await;
    assert_eq!(first_line(&index)["yanked"], json!(false));
}

#[sqlx::test]
async fn etag_304(pool: PgPool) {
    let app = spawn(pool).await;
    let client = reqwest::Client::new();
    let response = publish(&app, "private", "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);

    let url = format!("{}/r/private/index/de/mo/demo", app.base);
    let response = client
        .get(&url)
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("index request");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");
    let etag = response.headers()[header::ETAG]
        .to_str()
        .expect("ascii etag")
        .to_owned();
    let body = response.text().await.expect("index body");
    let expected = format!("\"{}\"", &sha256_hex(&body)[..32]);
    assert_eq!(etag, expected);

    let response = client
        .get(&url)
        .bearer_auth(&app.admin_token)
        .header(header::IF_NONE_MATCH, &etag)
        .send()
        .await
        .expect("conditional index request");
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
}

#[sqlx::test]
async fn search_finds_published(pool: PgPool) {
    let app = spawn(pool).await;
    let client = reqwest::Client::new();
    let token = &app.admin_token;
    publish(&app, "private", "demo", "0.1.0", NO_DEPS, token).await;
    publish(&app, "private", "demo", "0.2.0", NO_DEPS, token).await;
    publish(&app, "private", "other", "1.0.0", NO_DEPS, token).await;

    let search = |query: &'static str| {
        client
            .get(format!("{}/r/private/api/v1/crates?{query}", app.base))
            .bearer_auth(token)
            .send()
    };
    let body: Value = search("q=DEM&per_page=10")
        .await
        .expect("search request")
        .json()
        .await
        .expect("search JSON");
    assert_eq!(body["meta"]["total"], json!(1), "{body}");
    assert_eq!(body["crates"][0]["name"], json!("demo"));
    assert_eq!(body["crates"][0]["max_version"], json!("0.2.0"));
    assert_eq!(body["crates"][0]["description"], json!(""));

    yank_as_admin(&app, "demo", "0.2.0").await;
    let body: Value = search("q=demo")
        .await
        .expect("search request")
        .json()
        .await
        .expect("search JSON");
    assert_eq!(body["crates"][0]["max_version"], json!("0.1.0"), "{body}");
}

async fn yank_as_admin(app: &common::TestApp, name: &str, vers: &str) {
    let response = reqwest::Client::new()
        .delete(format!(
            "{}/r/private/api/v1/crates/{name}/{vers}/yank",
            app.base
        ))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("yank request");
    assert_eq!(response.status(), StatusCode::OK);
}

#[sqlx::test]
async fn anonymous_read_when_setting_disabled(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    let response = publish(&app, "private", "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);
    settings::put(
        &pool,
        &Settings {
            public_url: None,
            require_auth_for_read: false,
        },
    )
    .await
    .expect("save settings");

    let (status, index) = get_index(&app, "private", "demo", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first_line(&index)["name"], json!("demo"));
}

/// Sends a publish with no credentials at all.
async fn anonymous_publish(app: &TestApp, body: Vec<u8>) -> reqwest::Response {
    reqwest::Client::new()
        .put(format!("{}/r/private/api/v1/crates/new", app.base))
        .body(body)
        .send()
        .await
        .expect("publish request")
}

#[sqlx::test]
async fn publish_without_token_is_401(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    let response = anonymous_publish(&app, publish_body("demo", "0.1.0", NO_DEPS, b"x")).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(response.headers().contains_key("www-authenticate"));
}

/// The caller is checked before the body is read, so an anonymous over-limit
/// body gets the 401, not a 413.
#[sqlx::test]
async fn anonymous_over_limit_publish_is_401_not_413(pool: PgPool) {
    let app = spawn_with(pool, |cfg| cfg.max_publish_bytes = 1024).await;
    let response = anonymous_publish(&app, vec![0_u8; 4096]).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// The caller is checked before the body is read: an anonymous publish gets
/// its 401 while most of the declared body is still unsent.
#[sqlx::test]
async fn anonymous_publish_rejected_before_body_is_read(pool: PgPool) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let app = spawn(pool).await;
    let addr = app.base.trim_start_matches("http://").to_owned();
    let mut stream = tokio::net::TcpStream::connect(&addr)
        .await
        .expect("connect");
    stream
        .write_all(
            b"PUT /r/private/api/v1/crates/new HTTP/1.1\r\nHost: test\r\n\
              Content-Length: 1000000\r\n\r\nonly a few bytes",
        )
        .await
        .expect("send headers");

    let mut buf = vec![0_u8; 512];
    let read = tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut buf))
        .await
        .expect("401 arrives before the body does")
        .expect("read response");
    let head = String::from_utf8_lossy(&buf[..read]);
    assert!(head.starts_with("HTTP/1.1 401"), "{head}");
}

#[sqlx::test]
async fn bad_search_query_is_a_json_400(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    let response = reqwest::Client::new()
        .get(format!("{}/r/private/api/v1/crates?per_page=abc", app.base))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("search request");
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
async fn wrong_method_on_cargo_route_is_a_json_405(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    let response = reqwest::Client::new()
        .get(format!("{}/r/private/api/v1/crates/new", app.base))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert!(response.headers().contains_key(header::ALLOW));
    let body: Value = response.json().await.expect("JSON error body");
    assert_eq!(
        body["errors"][0]["detail"],
        json!("method not allowed"),
        "{body}"
    );
}
