mod common;

use std::borrow::Cow;

use curator_core::{
    api::{Login, Me},
    scope::Scope,
};
use curator_server::{
    auth::{Role, session, tokens, users},
    github::crypto::Sealer,
};
use reqwest::{Method, StatusCode, header};
use serde_json::{Value, json};
use sqlx::PgPool;

use common::{TestApp, insert_github_user, publish, spawn, spawn_with};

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
    let app = spawn(pool.clone()).await;
    seed_crate(&app).await;
    let (_, cookie) = insert_github_user(&pool, "mona", Role::Member).await;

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
    let app = spawn(pool.clone()).await;
    let (_, cookie) = insert_github_user(&pool, "mona", Role::Member).await;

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

    let (status, _) = get_as(&app, &cookie, "/api/v1/admin/tokens").await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "token list keeps admin scope"
    );

    let repos: i64 = sqlx::query_scalar("SELECT count(*) FROM repositories WHERE name = 'nope'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(repos, 0, "a refused write changes nothing");
}

#[sqlx::test]
async fn owner_session_has_admin(pool: PgPool) {
    let app = spawn(pool.clone()).await;
    let (_, cookie) = insert_github_user(&pool, "octo", Role::Owner).await;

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
    let app = spawn(pool.clone()).await;
    let client = reqwest::Client::new();

    let (_, owner) = insert_github_user(&pool, "octo", Role::Owner).await;
    let me = as_me(get_as(&app, &owner, ME).await.1);
    assert_eq!(
        (me.username.as_str(), me.role.as_str(), me.kind.as_str()),
        ("octo", "owner", "github"),
        "github owner shows the bare login"
    );

    let (_, member) = insert_github_user(&pool, "mona", Role::Member).await;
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

    let (_, token) = tokens::create(&pool, "ci", &[Scope::Read], None)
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
    let (_, token) = tokens::create(&pool, "old-token", &[Scope::Admin], None)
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
        tokens::verify(&pool, &token).await.unwrap().is_some(),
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
    let app = spawn(pool.clone()).await;
    let (user_id, cookie) = insert_github_user(&pool, "mona", Role::Member).await;
    let (_, other) = insert_github_user(&pool, "other", Role::Member).await;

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
    let (user_id, cookie) = insert_github_user(&pool, "mona", Role::Owner).await;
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
    let id = users::upsert(&pool, 42, "mona", Role::Member, &pair)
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
    let again = users::upsert(&pool, 42, "mona-renamed", Role::Owner, &pair)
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
    let _app = spawn(pool.clone()).await;
    let (user_id, _) = insert_github_user(&pool, "mona", Role::Member).await;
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
