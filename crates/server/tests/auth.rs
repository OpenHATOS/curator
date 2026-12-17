mod common;

use std::time::{Duration, Instant};

use chrono::{Duration as ChronoDuration, Utc};
use curator_core::{
    api::{Login, Me},
    scope::Scope,
};
use curator_server::{
    auth::{self, MaybePrincipal, sha256_hex, tokens},
    config::Config,
    settings,
    state::AppState,
};
use reqwest::header;
use sqlx::PgPool;

const ADMIN_TOKENS: &str = "/api/v1/admin/tokens";
const LOGIN: &str = "/api/v1/auth/login";
const ME: &str = "/api/v1/auth/me";
const LOGOUT: &str = "/api/v1/auth/logout";

fn login_body(password: &str) -> Login {
    Login {
        username: "admin".into(),
        password: password.into(),
    }
}

#[sqlx::test]
async fn token_scopes_enforced(pool: PgPool) {
    let app = common::spawn(pool.clone()).await;
    let (_, read_token) = tokens::create(&pool, None, "reader", &[Scope::Read], None)
        .await
        .unwrap();
    let (_, publish_token) = tokens::create(&pool, None, "publisher", &[Scope::Publish], None)
        .await
        .unwrap();
    let c = reqwest::Client::new();
    let url = format!("{}{ADMIN_TOKENS}", app.base);

    let r = c.get(&url).bearer_auth(&read_token).send().await.unwrap();
    assert_eq!(r.status(), 403);
    let r = c
        .get(&url)
        .bearer_auth(&publish_token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    let r = c
        .get(&url)
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let r = c.get(&url).send().await.unwrap();
    assert_eq!(r.status(), 401);
}

#[sqlx::test]
async fn raw_token_without_bearer_prefix_accepted(pool: PgPool) {
    let app = common::spawn(pool.clone()).await;
    let c = reqwest::Client::new();
    let r = c
        .get(format!("{}{ADMIN_TOKENS}", app.base))
        .header(header::AUTHORIZATION, &app.admin_token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
}

#[sqlx::test]
async fn revoked_token_rejected(pool: PgPool) {
    let app = common::spawn(pool.clone()).await;
    let (info, token) = tokens::create(&pool, None, "gone", &[Scope::Admin], None)
        .await
        .unwrap();
    let c = reqwest::Client::new();
    let url = format!("{}{ADMIN_TOKENS}", app.base);

    let r = c.get(&url).bearer_auth(&token).send().await.unwrap();
    assert_eq!(r.status(), 200);

    assert!(tokens::revoke(&pool, info.id, None).await.unwrap());
    let r = c.get(&url).bearer_auth(&token).send().await.unwrap();
    assert_eq!(r.status(), 401);
}

#[sqlx::test]
async fn expired_token_rejected(pool: PgPool) {
    let app = common::spawn(pool.clone()).await;
    let c = reqwest::Client::new();
    let url = format!("{}{ADMIN_TOKENS}", app.base);

    let (_, expired) = tokens::create(
        &pool,
        None,
        "old",
        &[Scope::Admin],
        Some(Utc::now() - ChronoDuration::minutes(1)),
    )
    .await
    .unwrap();
    let r = c.get(&url).bearer_auth(&expired).send().await.unwrap();
    assert_eq!(r.status(), 401);

    let (_, valid) = tokens::create(
        &pool,
        None,
        "new",
        &[Scope::Admin],
        Some(Utc::now() + ChronoDuration::minutes(10)),
    )
    .await
    .unwrap();
    let r = c.get(&url).bearer_auth(&valid).send().await.unwrap();
    assert_eq!(r.status(), 200);
}

#[sqlx::test]
async fn login_sets_cookie_and_me_works(pool: PgPool) {
    let app = common::spawn(pool.clone()).await;
    let c = reqwest::Client::new();

    let r = c
        .post(format!("{}{LOGIN}", app.base))
        .json(&login_body("test-pass"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let set_cookie = r
        .headers()
        .get(header::SET_COOKIE)
        .expect("login sets a cookie")
        .to_str()
        .unwrap()
        .to_owned();
    assert!(set_cookie.starts_with("curator_session="), "{set_cookie}");
    for attr in ["HttpOnly", "SameSite=Strict", "Path=/", "Max-Age=604800"] {
        assert!(set_cookie.contains(attr), "missing {attr} in {set_cookie}");
    }
    assert!(!set_cookie.contains("Secure"), "{set_cookie}");

    let pair = set_cookie.split(';').next().unwrap().to_owned();
    let value = pair.trim_start_matches("curator_session=");
    assert_eq!(
        value.len(),
        43,
        "32 random bytes, base64url without padding"
    );

    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions WHERE id = $1")
        .bind(sha256_hex(value))
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored, 1, "sessions store the sha256 of the cookie value");

    let me: Me = c
        .get(format!("{}{ME}", app.base))
        .header(header::COOKIE, &pair)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(me.username, "admin");

    let r = c
        .get(format!("{}{ADMIN_TOKENS}", app.base))
        .header(header::COOKIE, &pair)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200, "a session carries admin scope");

    let logins: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'admin.login'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(logins, 1);
}

#[sqlx::test]
async fn bad_password_401(pool: PgPool) {
    let app = common::spawn(pool.clone()).await;
    let c = reqwest::Client::new();

    let started = Instant::now();
    let r = c
        .post(format!("{}{LOGIN}", app.base))
        .json(&login_body("wrong"))
        .send()
        .await
        .unwrap();
    assert!(started.elapsed() >= Duration::from_millis(500));
    assert_eq!(r.status(), 401);
    assert!(r.headers().get(header::SET_COOKIE).is_none());
}

#[sqlx::test]
async fn logout_invalidates_session(pool: PgPool) {
    let app = common::spawn(pool.clone()).await;
    let c = reqwest::Client::new();
    let r = c
        .post(format!("{}{LOGIN}", app.base))
        .json(&login_body("test-pass"))
        .send()
        .await
        .unwrap();
    let pair = r
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    let r = c
        .post(format!("{}{LOGOUT}", app.base))
        .header(header::COOKIE, &pair)
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success());
    let cleared = r
        .headers()
        .get(header::SET_COOKIE)
        .expect("logout clears the cookie")
        .to_str()
        .unwrap();
    assert!(cleared.contains("Max-Age=0"), "{cleared}");

    let r = c
        .get(format!("{}{ME}", app.base))
        .header(header::COOKIE, &pair)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
}

#[sqlx::test]
async fn session_cookie_is_secure_on_https_base(pool: PgPool) {
    let app = common::spawn_with(pool, |cfg| {
        cfg.public_url = Some(url::Url::parse("https://curator.example/").unwrap());
    })
    .await;
    let r = reqwest::Client::new()
        .post(format!("{}{LOGIN}", app.base))
        .json(&login_body("test-pass"))
        .send()
        .await
        .unwrap();
    let set_cookie = r
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(set_cookie.contains("; Secure"), "{set_cookie}");
}

#[sqlx::test]
async fn me_works_with_token(pool: PgPool) {
    let app = common::spawn(pool.clone()).await;
    let (_, token) = tokens::create(&pool, None, "ci", &[Scope::Read], None)
        .await
        .unwrap();
    let c = reqwest::Client::new();

    let me: Me = c
        .get(format!("{}{ME}", app.base))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(me.username, "token:ci");

    let r = c.get(format!("{}{ME}", app.base)).send().await.unwrap();
    assert_eq!(r.status(), 401);
}

#[sqlx::test]
async fn last_used_updated_at_most_once_a_minute(pool: PgPool) {
    let _app = common::spawn(pool.clone()).await;
    let (info, token) = tokens::create(&pool, None, "usage", &[Scope::Read], None)
        .await
        .unwrap();
    assert!(info.last_used_at.is_none());

    tokens::verify(&pool, &token).await.unwrap().unwrap();
    let first: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar("SELECT last_used_at FROM api_tokens WHERE id = $1")
            .bind(info.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(first.is_some());

    tokens::verify(&pool, &token).await.unwrap().unwrap();
    let second: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar("SELECT last_used_at FROM api_tokens WHERE id = $1")
            .bind(info.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        first, second,
        "a second use within a minute does not rewrite it"
    );
}

#[sqlx::test]
async fn require_read_follows_setting(pool: PgPool) {
    let _app = common::spawn(pool.clone()).await;
    let config = Config {
        database_url: String::new(),
        listen_addr: "127.0.0.1:0".parse().unwrap(),
        public_url: None,
        data_dir: "data".into(),
        static_dir: None,
        max_publish_bytes: 1,
        upstream_timeout_secs: 1,
        advisory_db_url: url::Url::parse("https://advisory-db.invalid/tar.gz").expect("valid URL"),
        advisory_sync_interval_secs: 0,
        crates_io_api_url: None,
        publish_date_timeout_secs: 3,
        publish_date_min_interval_ms: 0,
        crates_io_user_agent: "curator".into(),
        admin_password: None,
        github: None,
    };
    let state = AppState::new(pool.clone(), config).unwrap();
    let anonymous = MaybePrincipal(None);

    assert!(auth::require_read(&state, &anonymous).await.is_err());

    let mut saved = settings::get(&pool).await.unwrap();
    saved.require_auth_for_read = false;
    settings::put(&pool, &saved).await.unwrap();
    assert!(auth::require_read(&state, &anonymous).await.is_ok());
}

#[sqlx::test]
async fn bearer_scheme_is_case_insensitive(pool: PgPool) {
    let app = common::spawn(pool.clone()).await;
    let c = reqwest::Client::new();
    for scheme in ["bearer", "BEARER", "Bearer"] {
        let r = c
            .get(format!("{}{ADMIN_TOKENS}", app.base))
            .header(
                header::AUTHORIZATION,
                format!("{scheme} {}", app.admin_token),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200, "scheme {scheme}");
    }
}

/// A failed `last_used_at` write is logged, and the request still succeeds.
#[sqlx::test]
async fn failed_last_used_write_does_not_reject(pool: PgPool) {
    let app = common::spawn(pool.clone()).await;
    sqlx::raw_sql(
        "CREATE FUNCTION fail_token_update() RETURNS trigger AS $$ \
         BEGIN RAISE EXCEPTION 'token writes are blocked'; END $$ LANGUAGE plpgsql; \
         CREATE TRIGGER fail_token_update BEFORE UPDATE ON api_tokens \
         FOR EACH ROW EXECUTE FUNCTION fail_token_update();",
    )
    .execute(&pool)
    .await
    .unwrap();

    let r = reqwest::Client::new()
        .get(format!("{}{ME}", app.base))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
}
