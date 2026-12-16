mod common;

use std::{borrow::Cow, time::Duration};

use curator_core::{
    api::{AuthMethods, Login, Me},
    scope::Scope,
};
use curator_server::{
    auth::{Role, session, sha256_hex, tokens, users},
    github::{challenge_for, crypto::Sealer},
};
use reqwest::{Method, StatusCode, header};
use serde_json::{Value, json};
use sqlx::PgPool;
use url::Url;
use wiremock::MockServer;
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{method, path, path_regex},
};

use common::{
    TestApp, finish_sign_in, github_login, insert_github_user, mock_github_set_role,
    mock_github_user, publish, spawn, spawn_with, spawn_with_github, start_sign_in,
    test_github_config,
};

const ME: &str = "/api/v1/auth/me";
const LOGIN: &str = "/api/v1/auth/login";

/// Sends one request with the given session cookie value and returns the
/// status and the parsed JSON body (`Null` for an empty body).
async fn send_as(
    app: &TestApp,
    cookie: &str,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = reqwest::Client::new()
        .request(method, format!("{}{path}", app.base))
        .header(header::COOKIE, format!("curator_session={cookie}"));
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.expect("request");
    let status = response.status();
    let text = response.text().await.expect("body");
    let value = if text.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    };
    (status, value)
}

async fn get_as(app: &TestApp, cookie: &str, path: &str) -> (StatusCode, Value) {
    send_as(app, cookie, Method::GET, path, None).await
}

/// Creates a local repo `private` and one published crate `demo`, so the
/// crate routes have something to show.
async fn seed_crate(app: &TestApp) {
    let response = publish(app, "private", "demo", "1.0.0", "[]", &app.admin_token).await;
    assert!(
        response.status().is_success(),
        "publish failed: {}",
        response.status()
    );
}

#[sqlx::test]
async fn member_session_reads_admin_get_routes(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    seed_crate(&app).await;
    let (_, cookie) = insert_github_user(&app, "mona", Role::Member).await;

    for path in [
        "/api/v1/admin/repos",
        "/api/v1/admin/repos/private",
        "/api/v1/admin/crates",
        "/api/v1/admin/repos/private/crates/demo",
        "/api/v1/admin/resolve/rust/demo",
        "/api/v1/admin/stats",
    ] {
        let (status, _) = get_as(&app, &cookie, path).await;
        assert_eq!(status, StatusCode::OK, "GET {path}");
    }
}

#[sqlx::test]
async fn member_session_forbidden_on_writes_audit_settings(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let (_, cookie) = insert_github_user(&app, "mona", Role::Member).await;

    let (status, _) = send_as(
        &app,
        &cookie,
        Method::POST,
        "/api/v1/admin/repos",
        Some(json!({ "name": "nope", "kind": "local" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "create repo");

    let (status, _) = send_as(
        &app,
        &cookie,
        Method::DELETE,
        "/api/v1/admin/repos/private",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "delete repo");

    let (status, _) = get_as(&app, &cookie, "/api/v1/admin/audit").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "audit");

    let (status, _) = get_as(&app, &cookie, "/api/v1/admin/settings").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "settings");

    let (status, listed) = get_as(&app, &cookie, "/api/v1/admin/tokens").await;
    assert_eq!(status, StatusCode::OK, "a member lists its own tokens");
    assert_eq!(listed, json!([]), "and has created none");

    let repos: i64 = sqlx::query_scalar("SELECT count(*) FROM repositories WHERE name = 'nope'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(repos, 0, "a refused write changes nothing");
}

#[sqlx::test]
async fn owner_session_has_admin(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let (_, cookie) = insert_github_user(&app, "octo", Role::Owner).await;

    let (status, _) = get_as(&app, &cookie, "/api/v1/admin/audit").await;
    assert_eq!(status, StatusCode::OK, "audit");

    let (status, _) = send_as(
        &app,
        &cookie,
        Method::POST,
        "/api/v1/admin/repos",
        Some(json!({ "name": "fresh", "kind": "local" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create repo");

    let actor: String =
        sqlx::query_scalar("SELECT actor FROM audit_log WHERE action = 'repo.create'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(actor, "github:octo", "GitHub users are audited by login");
}

#[sqlx::test]
async fn me_reports_role_and_kind(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let client = reqwest::Client::new();

    let (_, owner) = insert_github_user(&app, "octo", Role::Owner).await;
    let me = as_me(get_as(&app, &owner, ME).await.1);
    assert_eq!(
        (me.username.as_str(), me.role.as_str(), me.kind.as_str()),
        ("octo", "owner", "github"),
        "github owner shows the bare login"
    );

    let (_, member) = insert_github_user(&app, "mona", Role::Member).await;
    let me = as_me(get_as(&app, &member, ME).await.1);
    assert_eq!(
        (me.username.as_str(), me.role.as_str(), me.kind.as_str()),
        ("mona", "member", "github"),
        "github member shows the bare login"
    );

    let login = client
        .post(format!("{}{LOGIN}", app.base))
        .json(&Login {
            username: "admin".into(),
            password: "test-pass".into(),
        })
        .send()
        .await
        .unwrap();
    let pair = login
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let me: Me = client
        .get(format!("{}{ME}", app.base))
        .header(header::COOKIE, &pair)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        (me.username.as_str(), me.role.as_str(), me.kind.as_str()),
        ("admin", "owner", "password"),
        "password admin"
    );

    let (_, token) = tokens::create(&pool, None, "ci", &[Scope::Read], None)
        .await
        .unwrap();
    let me: Me = client
        .get(format!("{}{ME}", app.base))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        (me.username.as_str(), me.role.as_str(), me.kind.as_str()),
        ("token:ci", "owner", "token"),
        "token"
    );
}

#[sqlx::test]
async fn password_login_404_when_disabled(pool: PgPool) {
    let app = spawn_with(pool, |cfg| cfg.admin_password = None).await;
    let response = reqwest::Client::new()
        .post(format!("{}{LOGIN}", app.base))
        .json(&Login {
            username: "admin".into(),
            password: "anything".into(),
        })
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body: Value = response.json().await.unwrap();
    assert_eq!(
        body["errors"][0]["detail"], "password login is disabled",
        "{body}"
    );
}

#[sqlx::test(migrations = false)]
async fn migration_keeps_password_admin_tokens(pool: PgPool) {
    // Apply every migration except 0002, put in data the way 0001 left it,
    // then apply 0002 and check that the password admin and its token survive.
    let mut before = sqlx::migrate!("./migrations");
    let first: Vec<_> = before
        .migrations
        .iter()
        .filter(|m| m.version < 2)
        .cloned()
        .collect();
    before.migrations = Cow::Owned(first);
    before.run(&pool).await.unwrap();

    sqlx::query("INSERT INTO admin_user (username, password_hash) VALUES ('admin', 'hash')")
        .execute(&pool)
        .await
        .unwrap();
    // Written as migration 0001 leaves the table: there is no creator column yet.
    let token = "cur_old-token-from-0001";
    sqlx::query(
        "INSERT INTO api_tokens (name, token_hash, scopes) \
         VALUES ('old-token', $1, ARRAY['admin'])",
    )
    .bind(sha256_hex(token))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sessions (id, admin_id, expires_at) \
         VALUES ('old-session', (SELECT id FROM admin_user), now() + interval '1 day')",
    )
    .execute(&pool)
    .await
    .unwrap();

    sqlx::migrate!("./migrations").run(&pool).await.unwrap();

    assert!(
        tokens::verify(&pool, token).await.unwrap().is_some(),
        "existing tokens keep working"
    );
    let admins: i64 =
        sqlx::query_scalar("SELECT count(*) FROM admin_user WHERE username = 'admin'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(admins, 1, "the password admin row is kept");
    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(sessions, 0, "existing sessions are dropped once");
}

#[sqlx::test]
async fn lose_access_drops_role_sessions_and_audits(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let (user_id, cookie) = insert_github_user(&app, "mona", Role::Member).await;
    let (_, other) = insert_github_user(&app, "other", Role::Member).await;

    users::lose_access(&pool, user_id, "auth.role_lost", "membership removed")
        .await
        .unwrap();

    let row = users::get(&pool, user_id).await.unwrap().unwrap();
    assert_eq!(row.role, "none");
    let (status, _) = get_as(&app, &cookie, ME).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "the session is gone");
    let (status, _) = get_as(&app, &other, ME).await;
    assert_eq!(status, StatusCode::OK, "other users keep their sessions");

    let audit: (String, String) =
        sqlx::query_as("SELECT actor, target FROM audit_log WHERE action = 'auth.role_lost'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audit, ("github:mona".into(), "mona".into()));
}

#[sqlx::test]
async fn role_none_user_gets_no_principal(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    let (user_id, cookie) = insert_github_user(&app, "mona", Role::Owner).await;
    // A session made after the role was dropped must still get nothing.
    sqlx::query("UPDATE users SET role = 'none' WHERE id = $1")
        .bind(user_id)
        .execute(&pool)
        .await
        .unwrap();
    let fresh = session::create_for_user(&pool, user_id).await.unwrap();

    for cookie in [&cookie, &fresh] {
        let (status, _) = get_as(&app, cookie, "/api/v1/admin/repos").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}

#[sqlx::test]
async fn sealed_tokens_are_stored_not_plaintext(pool: PgPool) {
    let sealer = Sealer::new("test-client-secret");
    let pair = users::SealedPair {
        access_token_enc: sealer.seal("gho_plain_access"),
        access_expires_at: chrono::Utc::now() + chrono::Duration::hours(8),
        refresh_token_enc: sealer.seal("ghr_plain_refresh"),
        refresh_expires_at: chrono::Utc::now() + chrono::Duration::days(180),
    };
    let id = users::upsert(&pool, 42, "mona", Role::Member, &pair, Some("auth"))
        .await
        .unwrap();
    let stored: (String, String) =
        sqlx::query_as("SELECT access_token_enc, refresh_token_enc FROM users WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!stored.0.contains("gho_plain_access"));
    assert!(!stored.1.contains("ghr_plain_refresh"));

    // A second sign-in with the same GitHub id updates the same row.
    let again = users::upsert(&pool, 42, "mona-renamed", Role::Owner, &pair, Some("auth"))
        .await
        .unwrap();
    assert_eq!(again, id);
    let row = users::get(&pool, id).await.unwrap().unwrap();
    assert_eq!(
        (row.login.as_str(), row.role.as_str()),
        ("mona-renamed", "owner")
    );
}

/// Parses the body of a response that is known to be a `Me`.
fn as_me(value: Value) -> Me {
    serde_json::from_value(value).expect("Me body")
}

#[sqlx::test]
async fn password_session_refused_when_password_disabled(pool: PgPool) {
    // Sign in while password login is on, then serve the same database with
    // it off. The old admin cookie must stop working.
    let enabled = spawn(pool.clone()).await;
    let login = reqwest::Client::new()
        .post(format!("{}{LOGIN}", enabled.base))
        .json(&Login {
            username: "admin".into(),
            password: "test-pass".into(),
        })
        .send()
        .await
        .unwrap();
    let cookie = login
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .trim_start_matches("curator_session=")
        .to_owned();
    let (status, _) = get_as(&enabled, &cookie, ME).await;
    assert_eq!(status, StatusCode::OK, "works while enabled");

    let disabled = spawn_with(pool, |cfg| cfg.admin_password = None).await;
    let (status, _) = get_as(&disabled, &cookie, ME).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "old password cookie refused"
    );
    let (status, _) = get_as(&disabled, &cookie, "/api/v1/admin/tokens").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "admin routes refused too");
}

#[sqlx::test]
async fn sessions_need_exactly_one_principal(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    let (user_id, _) = insert_github_user(&app, "mona", Role::Member).await;
    let admin_id: i64 = sqlx::query_scalar("SELECT id FROM admin_user WHERE username = 'admin'")
        .fetch_one(&pool)
        .await
        .unwrap();

    let both = sqlx::query(
        "INSERT INTO sessions (id, admin_id, user_id, expires_at) \
         VALUES ('both', $1, $2, now() + interval '1 day')",
    )
    .bind(admin_id)
    .bind(user_id)
    .execute(&pool)
    .await;
    assert!(both.is_err(), "a session with both ids is refused");

    let neither = sqlx::query(
        "INSERT INTO sessions (id, admin_id, user_id, expires_at) \
         VALUES ('neither', NULL, NULL, now() + interval '1 day')",
    )
    .execute(&pool)
    .await;
    assert!(neither.is_err(), "a session with no id is refused");
}

const METHODS: &str = "/api/v1/auth/methods";
const START: &str = "/api/v1/auth/github/start";
const CALLBACK: &str = "/api/v1/auth/github/callback";
const EXPIRED: &str = "This sign-in link has expired. Start again.";
const NOT_MEMBER: &str = "Your GitHub account mona is not a member of acme.";

fn no_redirects() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client")
}

fn gh(app: &TestApp) -> &MockServer {
    app.github.as_ref().expect("GitHub mock")
}

fn set_cookies(response: &reqwest::Response) -> Vec<String> {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|value| value.to_str().expect("ASCII cookie").to_owned())
        .collect()
}

/// The full Set-Cookie header for `name`, with its attributes.
fn find_set_cookie<'a>(cookies: &'a [String], name: &str) -> Option<&'a str> {
    let prefix = format!("{name}=");
    cookies
        .iter()
        .map(String::as_str)
        .find(|cookie| cookie.starts_with(&prefix))
}

/// The value part of a Set-Cookie header.
fn cookie_value(set_cookie: &str) -> &str {
    set_cookie
        .split(';')
        .next()
        .and_then(|pair| pair.split_once('='))
        .map_or("", |(_, value)| value)
}

async fn body_detail(response: reqwest::Response) -> String {
    let body: Value = response.json().await.expect("JSON error body");
    body["errors"][0]["detail"]
        .as_str()
        .expect("detail")
        .to_owned()
}

#[sqlx::test]
async fn methods_reflect_config(pool: PgPool) {
    let both = spawn_with_github(pool.clone(), "acme").await;
    let body: AuthMethods = reqwest::get(format!("{}{METHODS}", both.base))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        body,
        AuthMethods {
            github: true,
            password: true
        }
    );

    let password = spawn(pool.clone()).await;
    let body: AuthMethods = reqwest::get(format!("{}{METHODS}", password.base))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!body.github, "no GitHub client without [github]");

    let none = spawn_with(pool, |cfg| cfg.admin_password = None).await;
    let body: AuthMethods = reqwest::get(format!("{}{METHODS}", none.base))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        body,
        AuthMethods {
            github: false,
            password: false
        }
    );
}

#[sqlx::test]
async fn start_redirects_with_pkce_and_state(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let start = Url::parse_with_params(&format!("{}{START}", app.base), &[("next", "/repos")])
        .expect("start URL");
    let response = no_redirects().get(start).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::FOUND);

    let location = Url::parse(
        response
            .headers()
            .get(header::LOCATION)
            .expect("Location")
            .to_str()
            .unwrap(),
    )
    .unwrap();
    let mock_base = gh(&app).uri();
    assert!(
        location
            .as_str()
            .starts_with(&format!("{mock_base}/login/oauth/authorize?")),
        "{location}"
    );
    let query: std::collections::HashMap<String, String> =
        location.query_pairs().into_owned().collect();
    assert_eq!(query["client_id"], "test-client");
    assert_eq!(
        query["redirect_uri"],
        format!("{}/api/v1/auth/github/callback", app.base)
    );
    assert_eq!(query["code_challenge_method"], "S256");

    let (stored_state, verifier, next): (String, String, Option<String>) =
        sqlx::query_as("SELECT state, code_verifier, next FROM login_attempts")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored_state, query["state"]);
    assert_eq!(query["code_challenge"], challenge_for(&verifier));
    assert_eq!(next.as_deref(), Some("/repos"));

    let cookies = set_cookies(&response);
    let login = find_set_cookie(&cookies, "curator_login").expect("login cookie");
    let attempt: String = sqlx::query_scalar("SELECT id FROM login_attempts")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(cookie_value(login), attempt);
    for attribute in [
        "HttpOnly",
        "SameSite=Lax",
        "Path=/api/v1/auth/github",
        "Max-Age=600",
    ] {
        assert!(login.contains(attribute), "{login}");
    }
    assert!(!login.contains("Secure"), "http base URL: {login}");

    let remaining: f64 = sqlx::query_scalar(
        "SELECT (EXTRACT(EPOCH FROM expires_at - now()))::float8 FROM login_attempts",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!((590.0..=600.0).contains(&remaining), "{remaining}");
}

#[sqlx::test]
async fn start_requires_public_url(pool: PgPool) {
    let mock = MockServer::start().await;
    let mock_url = Url::parse(&mock.uri()).unwrap();
    // No public_url anywhere: spawn_with does not set one.
    let app = spawn_with(pool.clone(), |cfg| {
        cfg.github = Some(test_github_config("acme", &mock_url));
    })
    .await;
    let response = no_redirects()
        .get(format!("{}{START}", app.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        body_detail(response).await,
        "set public_url before using GitHub sign-in"
    );
    let attempts: i64 = sqlx::query_scalar("SELECT count(*) FROM login_attempts")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(attempts, 0, "no attempt without a redirect URI");
}

#[sqlx::test]
async fn callback_returns_page_not_redirect(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    mock_github_user(gh(&app), "octo", 1, "admin").await;
    let (attempt, state) = start_sign_in(&app, "/repos").await;

    let response = finish_sign_in(&app, &attempt, &state).await;
    assert_eq!(response.status(), StatusCode::OK, "a page, not a redirect");
    assert!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/html"),
    );
    assert_eq!(
        response.headers()[header::CONTENT_SECURITY_POLICY],
        "default-src 'none'"
    );
    let cookies = set_cookies(&response);
    let session = find_set_cookie(&cookies, "curator_session").expect("session cookie");
    assert!(session.contains("HttpOnly"), "{session}");
    let cleared = find_set_cookie(&cookies, "curator_login").expect("login cookie cleared");
    assert!(cleared.contains("Max-Age=0"), "{cleared}");

    let body = response.text().await.unwrap();
    assert!(
        body.contains(r#"<meta http-equiv="refresh" content="0;url=/repos">"#),
        "{body}"
    );
    assert!(!body.contains("<script"), "no inline script: {body}");
}

#[sqlx::test]
async fn owner_login_gets_admin(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    mock_github_user(gh(&app), "octo", 1, "admin").await;
    let cookie = github_login(&app, "octo").await;

    let (status, _) = get_as(&app, &cookie, "/api/v1/admin/audit").await;
    assert_eq!(status, StatusCode::OK, "owners reach admin routes");
    let role: String = sqlx::query_scalar("SELECT role FROM users WHERE login = 'octo'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(role, "owner");
}

#[sqlx::test]
async fn member_login_gets_read(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    seed_crate(&app).await;
    mock_github_user(gh(&app), "mona", 2, "member").await;
    let cookie = github_login(&app, "mona").await;

    let (status, _) = get_as(&app, &cookie, "/api/v1/admin/repos").await;
    assert_eq!(status, StatusCode::OK, "members read");
    let (status, _) = get_as(&app, &cookie, "/api/v1/admin/audit").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "members do not admin");
}

async fn assert_html_page(response: reqwest::Response, expected_status: StatusCode) -> String {
    assert_eq!(response.status(), expected_status);
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        content_type.starts_with("text/html"),
        "expected text/html content-type, got {content_type:?}"
    );
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .and_then(|v| v.to_str().ok()),
        Some("default-src 'none'")
    );
    let body = response.text().await.unwrap();
    assert!(
        body.starts_with("<!DOCTYPE html>"),
        "expected rendered HTML document, got: {body}"
    );
    body
}

#[sqlx::test]
async fn non_member_refused_and_audited(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    mock_github_user(gh(&app), "mona", 2, "none").await;
    let (attempt, state) = start_sign_in(&app, "/").await;

    let response = finish_sign_in(&app, &attempt, &state).await;
    assert!(
        set_cookies(&response)
            .iter()
            .all(|c| !c.starts_with("curator_session="))
    );
    let body = assert_html_page(response, StatusCode::FORBIDDEN).await;
    assert!(body.contains(&format!("<p>{NOT_MEMBER}</p>")), "{body}");
    assert!(!body.contains("single sign-on"), "{body}");

    let users: i64 = sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(users, 0, "nothing is stored for a non-member");
    let audit: (String, String) =
        sqlx::query_as("SELECT actor, target FROM audit_log WHERE action = 'auth.denied'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audit, ("github:mona".into(), "mona".into()));
}

#[sqlx::test]
async fn pending_member_refused(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    mock_github_user(gh(&app), "mona", 2, "pending").await;
    let (attempt, state) = start_sign_in(&app, "/").await;

    let response = finish_sign_in(&app, &attempt, &state).await;
    let body = assert_html_page(response, StatusCode::FORBIDDEN).await;
    assert!(body.contains(&format!("<p>{NOT_MEMBER}</p>")), "{body}");
}

#[sqlx::test]
async fn sso_refusal_asks_for_authorisation(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    mock_github_user(gh(&app), "mona", 2, "sso").await;
    let (attempt, state) = start_sign_in(&app, "/").await;

    let response = finish_sign_in(&app, &attempt, &state).await;
    let body = assert_html_page(response, StatusCode::FORBIDDEN).await;
    assert!(body.contains(&format!("<p>{NOT_MEMBER}</p>")), "{body}");
    assert!(
        body.contains("<p>Authorise the curator app for acme's single sign-on and try again.</p>"),
        "{body}"
    );
}

#[sqlx::test]
async fn state_reuse_refused(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    mock_github_user(gh(&app), "octo", 1, "admin").await;
    let (attempt, state) = start_sign_in(&app, "/").await;
    assert_eq!(
        finish_sign_in(&app, &attempt, &state).await.status(),
        StatusCode::OK
    );

    let again = finish_sign_in(&app, &attempt, &state).await;
    let body = assert_html_page(again, StatusCode::BAD_REQUEST).await;
    assert!(body.contains(&format!("<p>{EXPIRED}</p>")), "{body}");
}

#[sqlx::test]
async fn state_mismatch_refused(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    mock_github_user(gh(&app), "octo", 1, "admin").await;
    let (attempt, state) = start_sign_in(&app, "/").await;

    let wrong = finish_sign_in(&app, &attempt, "not-the-state").await;
    let body = assert_html_page(wrong, StatusCode::BAD_REQUEST).await;
    assert!(body.contains(&format!("<p>{EXPIRED}</p>")), "{body}");

    // A mismatch still uses the attempt up.
    let right = finish_sign_in(&app, &attempt, &state).await;
    assert_html_page(right, StatusCode::BAD_REQUEST).await;
}

#[sqlx::test]
async fn callback_without_cookie_refused(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let response = no_redirects()
        .get(format!("{}{CALLBACK}?code=x&state=y", app.base))
        .send()
        .await
        .unwrap();
    let body = assert_html_page(response, StatusCode::BAD_REQUEST).await;
    assert!(body.contains(&format!("<p>{EXPIRED}</p>")), "{body}");
}

#[sqlx::test]
async fn callback_unreachable_is_503(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    mock_github_user(gh(&app), "octo", 1, "admin").await;
    Mock::given(method("POST"))
        .and(path("/login/oauth/access_token"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(gh(&app))
        .await;
    let (attempt, state) = start_sign_in(&app, "/").await;

    let response = finish_sign_in(&app, &attempt, &state).await;
    let body = assert_html_page(response, StatusCode::SERVICE_UNAVAILABLE).await;
    assert!(
        body.contains("<p>GitHub could not be reached. Try again in a moment.</p>"),
        "{body}"
    );
}

#[sqlx::test]
async fn callback_config_errors_remain_json(pool: PgPool) {
    let no_github = spawn(pool.clone()).await;
    let response = no_redirects()
        .get(format!("{}{CALLBACK}?code=x&state=y", no_github.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("application/json"))
    );
    assert_eq!(
        body_detail(response).await,
        "GitHub sign-in is not configured"
    );

    let mock = MockServer::start().await;
    let mock_url = Url::parse(&mock.uri()).unwrap();
    let no_public = spawn_with(pool.clone(), |cfg| {
        cfg.github = Some(test_github_config("acme", &mock_url));
    })
    .await;
    sqlx::query(
        "INSERT INTO login_attempts (id, state, code_verifier, next, expires_at) \
         VALUES ('attempt-1', 'state-1', 'verifier-1', '/', now() + interval '10 minutes')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let response = finish_sign_in(&no_public, "attempt-1", "state-1").await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("application/json"))
    );
    assert_eq!(
        body_detail(response).await,
        "set public_url before using GitHub sign-in"
    );
}

#[sqlx::test]
async fn next_is_sanitised(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    mock_github_user(gh(&app), "octo", 1, "admin").await;
    let (attempt, state) = start_sign_in(&app, "//evil.com").await;

    let response = finish_sign_in(&app, &attempt, &state).await;
    let body = response.text().await.unwrap();
    assert!(body.contains(r#"content="0;url=/">"#), "{body}");
    assert!(!body.contains("evil.com"), "{body}");
}

#[sqlx::test]
async fn login_attempts_capped(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    sqlx::query(
        "INSERT INTO login_attempts (id, state, code_verifier, next, expires_at) \
         SELECT 'open-' || g, 's', 'v', '/', now() + interval '10 minutes' \
         FROM generate_series(1, 1000) AS g",
    )
    .execute(&pool)
    .await
    .unwrap();

    let full = no_redirects()
        .get(format!("{}{START}", app.base))
        .send()
        .await
        .unwrap();
    assert_eq!(full.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body_detail(full).await, "too many pending sign-ins");

    // Expired rows are pruned on the next start, so they stop counting.
    sqlx::query("UPDATE login_attempts SET expires_at = now() - interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    let response = no_redirects()
        .get(format!("{}{START}", app.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FOUND);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM login_attempts")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 1, "expired rows pruned, the new one kept");
}

#[sqlx::test]
async fn rename_keeps_same_user(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    mock_github_user(gh(&app), "octo", 7, "admin").await;
    github_login(&app, "octo").await;
    let first: i64 = sqlx::query_scalar("SELECT id FROM users WHERE github_id = 7")
        .fetch_one(&pool)
        .await
        .unwrap();

    mock_github_user(gh(&app), "octo-renamed", 7, "admin").await;
    github_login(&app, "octo-renamed").await;

    let rows: Vec<(i64, String)> = sqlx::query_as("SELECT id, login FROM users")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(rows, vec![(first, "octo-renamed".to_owned())]);
}

#[sqlx::test]
async fn callback_denial_revokes_existing_user_access(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    mock_github_user(gh(&app), "octo", 1, "admin").await;
    let existing_cookie = github_login(&app, "octo").await;
    let (status, created) = send_as(
        &app,
        &existing_cookie,
        Method::POST,
        "/api/v1/admin/tokens",
        Some(json!({ "name": "ci", "scopes": ["read"] })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let token = created["token"].as_str().expect("token").to_owned();

    // octo is removed from the org and tries to sign in again.
    mock_github_user(gh(&app), "octo", 1, "none").await;
    let (attempt, state) = start_sign_in(&app, "/").await;
    let response = finish_sign_in(&app, &attempt, &state).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let (status, _) = get_as(&app, &existing_cookie, ME).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "callback denial must immediately end established sessions"
    );
    let token_status = reqwest::Client::new()
        .get(format!("{}/api/v1/admin/repos", app.base))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(
        token_status,
        StatusCode::FORBIDDEN,
        "callback denial must immediately revoke token access"
    );
    let role: String = sqlx::query_scalar("SELECT role FROM users WHERE github_id = 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(role, "none");
}

#[sqlx::test]
async fn member_reads_remote_repo_and_stats_without_upstream_userinfo(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    // Closed local port so index fetch fails with a reqwest transport error.
    let closed_port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port();
    let secret_url = format!("http://bot:supersecret@127.0.0.1:{closed_port}/index/");

    let (_, owner_cookie) = insert_github_user(&app, "octo", Role::Owner).await;
    let (member_id, member_cookie) = insert_github_user(&app, "mona", Role::Member).await;
    let (_, read_token) = tokens::create(&pool, Some(member_id), "ci", &[Scope::Read], None)
        .await
        .expect("token");

    let (status, _) = send_as(
        &app,
        &owner_cookie,
        Method::POST,
        "/api/v1/admin/repos",
        Some(json!({
            "name": "corp",
            "kind": "remote",
            "remote": {
                "upstream_index_url": secret_url,
                "metadata_ttl_secs": 600,
                "negative_ttl_secs": 300,
                "mirror_upstream_yanks": true
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Trigger an upstream fetch error that gets recorded into remote_index_state.
    let fetch = reqwest::Client::new()
        .get(format!("{}/r/corp/index/se/rd/serde", app.base))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .unwrap();
    assert_eq!(fetch.status(), StatusCode::SERVICE_UNAVAILABLE);

    // Also simulate a legacy error row stored before the fix.
    let (status, _) = send_as(
        &app,
        &owner_cookie,
        Method::POST,
        "/api/v1/admin/repos",
        Some(json!({
            "name": "legacy-corp",
            "kind": "remote",
            "remote": {
                "upstream_index_url": "https://user:legacysecret@upstream.example/index/",
                "metadata_ttl_secs": 600,
                "negative_ttl_secs": 300,
                "mirror_upstream_yanks": true
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let legacy_id: i64 =
        sqlx::query_scalar("SELECT id FROM repositories WHERE name = 'legacy-corp'")
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO remote_index_state (repo_id, name_lower, last_checked_at, status, last_error) \
         VALUES ($1, 'serde', now(), 'error', \
         'error sending request for url (https://user:legacysecret@upstream.example/index/se/rd/serde): connection refused')",
    )
    .bind(legacy_id)
    .execute(&pool)
    .await
    .unwrap();

    // Check both a member session and a read token on list, show, and stats.
    let client = reqwest::Client::new();
    for auth in ["cookie", "token"] {
        let get = |path: &str| {
            let req = client.get(format!("{}{path}", app.base));
            if auth == "cookie" {
                req.header(header::COOKIE, format!("curator_session={member_cookie}"))
            } else {
                req.bearer_auth(&read_token)
            }
        };

        let list: Value = get("/api/v1/admin/repos")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let list_text = list.to_string();
        assert!(
            !list_text.contains("supersecret"),
            "{auth} list leaked secret: {list_text}"
        );
        assert!(
            !list_text.contains("legacysecret"),
            "{auth} list leaked legacy secret: {list_text}"
        );
        let corp = list
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == "corp")
            .expect("corp in list");
        assert_eq!(
            corp["remote"]["upstream_index_url"],
            format!("http://127.0.0.1:{closed_port}/index/")
        );

        let show: Value = get("/api/v1/admin/repos/corp")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            show["remote"]["upstream_index_url"],
            format!("http://127.0.0.1:{closed_port}/index/")
        );

        let stats: Value = get("/api/v1/admin/stats")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let stats_text = stats.to_string();
        assert!(
            !stats_text.contains("supersecret"),
            "{auth} stats leaked secret: {stats_text}"
        );
        assert!(
            !stats_text.contains("legacysecret"),
            "{auth} stats leaked legacy secret: {stats_text}"
        );
        assert!(
            !stats_text.contains("bot:"),
            "{auth} stats leaked username: {stats_text}"
        );
    }
}

#[sqlx::test]
async fn delayed_callback_with_no_existing_user_does_not_beat_newer_denial(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let github = gh(&app);
    mock_github_user(github, "octo", 42, "admin").await;

    let (attempt_a, state_a) = start_sign_in(&app, "/").await;
    let (attempt_b, state_b) = start_sign_in(&app, "/").await;

    // First membership call (from callback A) takes 800ms and returns admin.
    Mock::given(method("GET"))
        .and(path_regex(r"^/user/memberships/orgs/[^/]+$"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"state": "active", "role": "admin"}))
                .set_delay(Duration::from_millis(800)),
        )
        .up_to_n_times(1)
        .with_priority(1)
        .mount(github)
        .await;

    let base = app.base.clone();
    let callback_a = tokio::spawn(async move {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("client");
        let callback = Url::parse_with_params(
            &format!("{base}/api/v1/auth/github/callback"),
            &[("code", "x"), ("state", state_a.as_str())],
        )
        .expect("callback URL");
        client
            .get(callback)
            .header(header::COOKIE, format!("curator_login={attempt_a}"))
            .send()
            .await
            .expect("callback A")
    });

    // Wait until callback A has called the membership endpoint (with no user row yet).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let requests = github.received_requests().await.expect("received requests");
        let membership_seen = requests
            .iter()
            .any(|req| req.url.path() == "/user/memberships/orgs/acme");
        if membership_seen {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for callback A membership call"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // While callback A is still waiting, octo is removed from the org and callback B is denied.
    mock_github_set_role(github, "acme", "none").await;
    let response_b = finish_sign_in(&app, &attempt_b, &state_b).await;
    assert_eq!(response_b.status(), StatusCode::FORBIDDEN);

    let response_a = callback_a.await.expect("callback A join");
    assert_eq!(
        response_a.status(),
        StatusCode::FORBIDDEN,
        "older in-flight callback must not win after a newer denial with no user row"
    );
    let user_count: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE github_id = 42")
        .fetch_one(&pool)
        .await
        .expect("user count");
    assert_eq!(
        user_count, 0,
        "denied account must not have a user row created by stale callback"
    );
    let session_count: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(&pool)
        .await
        .expect("session count");
    assert_eq!(session_count, 0, "no session may exist after denial");
}

#[sqlx::test]
async fn callback_session_and_login_audit_are_committed_with_decision(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let github = gh(&app);
    mock_github_user(github, "octo", 43, "admin").await;

    let (attempt_a, state_a) = start_sign_in(&app, "/").await;
    let (attempt_b, state_b) = start_sign_in(&app, "/").await;

    let callback_a = tokio::spawn({
        let base = app.base.clone();
        async move {
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("client");
            let url = Url::parse_with_params(
                &format!("{base}/api/v1/auth/github/callback"),
                &[("code", "x"), ("state", state_a.as_str())],
            )
            .expect("url");
            client
                .get(url)
                .header(header::COOKIE, format!("curator_login={attempt_a}"))
                .send()
                .await
                .expect("callback A")
        }
    });

    // Wait for A's login to finish or start overlapping denial B immediately.
    let resp_a = callback_a.await.expect("join A");
    assert_eq!(resp_a.status(), StatusCode::OK);
    let session_a = resp_a
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|c| c.strip_prefix("curator_session="))
        .and_then(|rest| rest.split(';').next())
        .expect("session cookie")
        .to_owned();

    // Verify both session and auth.login audit row exist immediately after callback returns.
    let sessions_after_a: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(&pool)
        .await
        .expect("sessions");
    assert_eq!(sessions_after_a, 1);
    let login_audit_id: i64 =
        sqlx::query_scalar("SELECT id FROM audit_log WHERE action = 'auth.login' ORDER BY id DESC LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("auth.login audit");

    // Denial B runs immediately after; A's session must be gone and ordered before denial.
    mock_github_set_role(github, "acme", "none").await;
    let resp_b = finish_sign_in(&app, &attempt_b, &state_b).await;
    assert_eq!(resp_b.status(), StatusCode::FORBIDDEN);
    let (me_status, _) = get_as(&app, &session_a, ME).await;
    assert_eq!(me_status, StatusCode::UNAUTHORIZED);
    let sessions_after_b: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(&pool)
        .await
        .expect("sessions");
    assert_eq!(sessions_after_b, 0);
    let lost_audit_id: i64 = sqlx::query_scalar(
        "SELECT id FROM audit_log WHERE action = 'auth.role_lost' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .expect("auth.role_lost audit");
    assert!(lost_audit_id > login_audit_id);
}

#[sqlx::test]
async fn stats_and_index_backoff_scrub_legacy_userinfo_with_legal_punctuation(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let (_, owner_cookie) = insert_github_user(&app, "octo", Role::Owner).await;
    let (member_id, member_cookie) = insert_github_user(&app, "mona", Role::Member).await;
    let (_, read_token) = tokens::create(&pool, Some(member_id), "ci", &[Scope::Read], None)
        .await
        .expect("token");

    let (status, _) = send_as(
        &app,
        &owner_cookie,
        Method::POST,
        "/api/v1/admin/repos",
        Some(json!({
            "name": "punct-corp",
            "kind": "remote",
            "remote": {
                "upstream_index_url": "https://user:p@ss;w,rd@upstream.example/index/",
                "metadata_ttl_secs": 600,
                "negative_ttl_secs": 300,
                "mirror_upstream_yanks": true
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let repo_id: i64 =
        sqlx::query_scalar("SELECT id FROM repositories WHERE name = 'punct-corp'")
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO remote_index_state (repo_id, name_lower, last_checked_at, status, last_error) \
         VALUES ($1, 'serde', now(), 'error', \
         'error sending request for url (https://user:p@ss;w,rd@upstream.example/index/se/rd/serde): connection refused')",
    )
    .bind(repo_id)
    .execute(&pool)
    .await
    .unwrap();

    // Stats endpoint must strip the entire userinfo including punctuation.
    let (status, stats) = get_as(&app, &member_cookie, "/api/v1/admin/stats").await;
    assert_eq!(status, StatusCode::OK);
    let stats_text = stats.to_string();
    for secret in ["user:", "p@ss", "w,rd"] {
        assert!(
            !stats_text.contains(secret),
            "stats leaked {secret}: {stats_text}"
        );
    }

    // Remote index backoff path must also scrub legacy last_error instead of replaying raw credentials.
    let index_resp = reqwest::Client::new()
        .get(format!("{}/r/punct-corp/index/se/rd/serde", app.base))
        .bearer_auth(&read_token)
        .send()
        .await
        .unwrap();
    assert_eq!(index_resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let index_body = index_resp.text().await.unwrap();
    for secret in ["user:", "p@ss", "w,rd"] {
        assert!(
            !index_body.contains(secret),
            "index backoff leaked {secret}: {index_body}"
        );
    }
    assert!(
        index_body.contains("https://upstream.example/index/se/rd/serde"),
        "{index_body}"
    );
}
