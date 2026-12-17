//! Keeping GitHub org roles current: periodic re-checks, refresh-token rotation,
//! the outage rule, and token scopes capped by the creator. Time is moved with
//! SQL on the `users` and `api_tokens` rows, never with sleeps. Background
//! checks are awaited with `wait_until`.

mod common;

use std::time::Duration;

use curator_core::{
    api::{AuthMethods, Me},
    scope::Scope,
};
use curator_server::{
    auth::{Role, tokens, users},
    config::GithubConfig,
    github::crypto::Sealer,
    settings,
};
use futures::future::join_all;
use reqwest::{Method, StatusCode, header};
use serde_json::{Value, json};
use sqlx::PgPool;
use url::Url;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{any, body_string_contains, method, path, path_regex},
};

use common::{
    TEST_CLIENT_SECRET, TestApp, get_index, github_login, insert_github_user,
    insert_github_user_with_authority, mock_github_set_role, mock_github_user, publish, spawn,
    spawn_with, spawn_with_github, spawn_with_github_config, test_github_config, token_body,
    wait_until,
};

const ME: &str = "/api/v1/auth/me";
const AUDIT: &str = "/api/v1/admin/audit";
const REPOS: &str = "/api/v1/admin/repos";
const TOKENS: &str = "/api/v1/admin/tokens";
const WAIT: Duration = Duration::from_secs(5);

fn gh(app: &TestApp) -> &MockServer {
    app.github.as_ref().expect("GitHub mock")
}

async fn status_with_cookie(app: &TestApp, cookie: &str, path: &str) -> StatusCode {
    reqwest::Client::new()
        .get(format!("{}{path}", app.base))
        .header(header::COOKIE, format!("curator_session={cookie}"))
        .send()
        .await
        .expect("request")
        .status()
}

async fn status_with_token(app: &TestApp, token: &str, path: &str) -> StatusCode {
    reqwest::Client::new()
        .get(format!("{}{path}", app.base))
        .bearer_auth(token)
        .send()
        .await
        .expect("request")
        .status()
}

async fn me_role(app: &TestApp, cookie: &str) -> String {
    let me: Me = reqwest::Client::new()
        .get(format!("{}{ME}", app.base))
        .header(header::COOKIE, format!("curator_session={cookie}"))
        .send()
        .await
        .expect("request")
        .json()
        .await
        .expect("me body");
    me.role
}

/// Sets columns of one user row, to move time forward. `set` is SQL such as
/// `role_checked_at = now() - interval '2 hours'`.
async fn age_user(pool: &PgPool, user_id: i64, set: &str) {
    let sql = format!("UPDATE users SET {set} WHERE id = $1");
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(user_id)
        .execute(pool)
        .await
        .expect("age user");
}

/// A token made by `user_id` (or by no one, when `None`).
async fn token_for(pool: &PgPool, user_id: Option<i64>, scopes: &[Scope]) -> String {
    let (_, raw) = tokens::create(pool, user_id, "ci", scopes, None)
        .await
        .expect("token");
    raw
}

/// Every membership call the mock GitHub has received.
async fn membership_calls(github: &MockServer) -> usize {
    github
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|request| request.url.path().contains("/memberships/"))
        .count()
}

/// Makes every membership call fail with 500, which is what an outage looks
/// like. It outranks the default answers.
async fn github_down(github: &MockServer) {
    Mock::given(method("GET"))
        .and(path_regex(r"^/user/memberships/orgs/[^/]+$"))
        .respond_with(ResponseTemplate::new(500))
        .with_priority(1)
        .mount(github)
        .await;
}

/// Fails the test if GitHub is called at all.
async fn no_github_calls(github: &MockServer) {
    Mock::given(any())
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(github)
        .await;
}

fn role_check_done(user_id: i64) -> String {
    format!("SELECT role_checked_at > now() - interval '1 hour' FROM users WHERE id = {user_id}")
}

#[sqlx::test]
async fn fresh_role_makes_no_github_call(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    no_github_calls(gh(&app)).await;
    let (_, cookie) = insert_github_user(&app, "octo", Role::Owner).await;

    assert_eq!(
        status_with_cookie(&app, &cookie, AUDIT).await,
        StatusCode::OK
    );
    assert_eq!(me_role(&app, &cookie).await, "owner");
}

#[sqlx::test]
async fn stale_role_served_then_rechecked_in_background(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    mock_github_user(gh(&app), "octo", 1, "member").await;
    let (user_id, cookie) = insert_github_user(&app, "octo", Role::Owner).await;
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '2 hours'",
    )
    .await;

    // Served on the stored role while the check runs in the background.
    assert_eq!(me_role(&app, &cookie).await, "owner");
    wait_until(
        &pool,
        &format!("SELECT role = 'member' FROM users WHERE id = {user_id}"),
        WAIT,
    )
    .await;
    assert_eq!(me_role(&app, &cookie).await, "member");
    assert_eq!(
        status_with_cookie(&app, &cookie, AUDIT).await,
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test]
async fn demotion_drops_admin(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    mock_github_user(gh(&app), "octo", 1, "admin").await;
    let (user_id, cookie) = insert_github_user(&app, "octo", Role::Owner).await;
    let admin_token = token_for(&pool, Some(user_id), &[Scope::Admin]).await;
    let legacy_token = token_for(&pool, None, &[Scope::Admin]).await;
    // Stale for more than a day: the request waits for the check.
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '25 hours'",
    )
    .await;
    mock_github_set_role(gh(&app), "acme", "member").await;

    assert_eq!(
        status_with_cookie(&app, &cookie, AUDIT).await,
        StatusCode::FORBIDDEN,
        "the demoted owner loses admin at once"
    );
    assert_eq!(
        status_with_cookie(&app, &cookie, REPOS).await,
        StatusCode::OK
    );
    // The owner's admin token is capped to what the owner now holds.
    assert_eq!(
        status_with_token(&app, &admin_token, AUDIT).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status_with_token(&app, &admin_token, REPOS).await,
        StatusCode::OK
    );
    // A token with no creator keeps its scopes.
    assert_eq!(
        status_with_token(&app, &legacy_token, AUDIT).await,
        StatusCode::OK
    );
}

#[sqlx::test]
async fn removal_deletes_sessions_and_blocks_tokens(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    mock_github_user(gh(&app), "mona", 2, "none").await;
    let (user_id, cookie) = insert_github_user(&app, "mona", Role::Member).await;
    let token = token_for(&pool, Some(user_id), &[Scope::Read]).await;
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '25 hours'",
    )
    .await;

    assert_eq!(
        status_with_cookie(&app, &cookie, REPOS).await,
        StatusCode::UNAUTHORIZED,
        "the session is refused once GitHub reports the removal"
    );
    assert_eq!(
        status_with_token(&app, &token, REPOS).await,
        StatusCode::FORBIDDEN,
        "the token of a removed creator is refused"
    );
    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions WHERE user_id = $1")
        .bind(user_id)
        .fetch_one(&pool)
        .await
        .expect("count sessions");
    assert_eq!(sessions, 0);
    let audited: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'auth.role_lost'")
            .fetch_one(&pool)
            .await
            .expect("count audit");
    assert_eq!(audited, 1);
}

#[sqlx::test]
async fn refresh_rejected_is_lost(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let github = gh(&app);
    Mock::given(method("POST"))
        .and(path("/login/oauth/access_token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "error": "bad_refresh_token",
            "error_description": "The refresh token is invalid",
        })))
        .with_priority(1)
        .expect(1)
        .mount(github)
        .await;
    let (user_id, cookie) = insert_github_user(&app, "mona", Role::Member).await;
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '25 hours', \
         access_token_expires_at = now() - interval '1 minute'",
    )
    .await;

    assert_eq!(
        status_with_cookie(&app, &cookie, ME).await,
        StatusCode::UNAUTHORIZED
    );
    let reason: String = sqlx::query_scalar(
        "SELECT details->>'reason' FROM audit_log WHERE action = 'auth.role_lost'",
    )
    .fetch_one(&pool)
    .await
    .expect("audit row");
    assert!(reason.contains("bad_refresh_token"), "{reason}");
}

#[sqlx::test]
async fn outage_within_grace_keeps_owner(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    github_down(gh(&app)).await;
    let (user_id, cookie) = insert_github_user(&app, "octo", Role::Owner).await;
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '2 hours'",
    )
    .await;

    assert_eq!(
        status_with_cookie(&app, &cookie, AUDIT).await,
        StatusCode::OK,
        "last good check is recent, so admin is kept"
    );
    wait_until(&pool, &role_check_done(user_id), WAIT).await;
    assert_eq!(
        status_with_cookie(&app, &cookie, AUDIT).await,
        StatusCode::OK,
        "still within the grace period after the failed check"
    );
    assert_eq!(me_role(&app, &cookie).await, "owner");
}

#[sqlx::test]
async fn outage_past_grace_keeps_read_drops_publish(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    github_down(gh(&app)).await;
    let (user_id, cookie) = insert_github_user(&app, "octo", Role::Owner).await;
    let token = token_for(&pool, Some(user_id), &[Scope::Read, Scope::Publish]).await;
    assert!(
        publish(&app, "private", "demo", "0.1.0", "[]", &token)
            .await
            .status()
            .is_success(),
        "the owner's publish token works before the outage"
    );
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '2 hours', \
         last_ok_check_at = now() - interval '25 hours'",
    )
    .await;

    assert_eq!(
        status_with_cookie(&app, &cookie, REPOS).await,
        StatusCode::OK,
        "read never expires during an outage"
    );
    assert_eq!(
        status_with_cookie(&app, &cookie, AUDIT).await,
        StatusCode::FORBIDDEN,
        "admin expires after the grace period"
    );
    assert_eq!(status_with_token(&app, &token, REPOS).await, StatusCode::OK);
    assert_eq!(
        publish(&app, "private", "demo", "0.2.0", "[]", &token)
            .await
            .status(),
        StatusCode::FORBIDDEN,
        "publish expires after the grace period"
    );
}

#[sqlx::test]
async fn unreachable_backs_off_60s(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let github = gh(&app);
    github_down(github).await;
    let (user_id, cookie) = insert_github_user(&app, "octo", Role::Owner).await;
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '2 hours', \
         last_ok_check_at = now() - interval '2 hours'",
    )
    .await;

    assert_eq!(
        status_with_cookie(&app, &cookie, AUDIT).await,
        StatusCode::OK
    );
    wait_until(&pool, &role_check_done(user_id), WAIT).await;
    assert_eq!(membership_calls(github).await, 1);
    // The next check is due 60 s after the failed one, so the stored check
    // time is one hour minus 60 s old: fresh for a minute.
    let backoff: bool = sqlx::query_scalar(
        "SELECT role_checked_at BETWEEN now() - interval '3550 seconds' \
             AND now() - interval '3530 seconds' FROM users WHERE id = $1",
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await
    .expect("backoff");
    assert!(backoff, "unreachable sets only role_checked_at, 60 s short");
    let last_ok_unchanged: bool = sqlx::query_scalar(
        "SELECT last_ok_check_at < now() - interval '1 hour' FROM users WHERE id = $1",
    )
    .bind(user_id)
    .fetch_one(&pool)
    .await
    .expect("last ok");
    assert!(
        last_ok_unchanged,
        "last_ok_check_at is not moved by a failed check"
    );

    // Still inside the backoff: no new call.
    assert_eq!(
        status_with_cookie(&app, &cookie, AUDIT).await,
        StatusCode::OK
    );
    assert_eq!(membership_calls(github).await, 1);

    // Once the backoff has passed, the next request checks again.
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '3601 seconds'",
    )
    .await;
    assert_eq!(
        status_with_cookie(&app, &cookie, AUDIT).await,
        StatusCode::OK
    );
    wait_until(&pool, &role_check_done(user_id), WAIT).await;
    assert_eq!(membership_calls(github).await, 2);
}

#[sqlx::test]
async fn refresh_is_single_flight_and_rotates(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let github = gh(&app);
    mock_github_user(github, "mona", 2, "member").await;
    // insert_github_user stores `ghr_test_refresh` as the refresh token.
    Mock::given(method("POST"))
        .and(path("/login/oauth/access_token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains("refresh_token=ghr_test_refresh"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(token_body("ghu_rotated_1", "ghr_rotated_1")),
        )
        .with_priority(1)
        .expect(1)
        .mount(github)
        .await;
    Mock::given(method("POST"))
        .and(path("/login/oauth/access_token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains("refresh_token=ghr_rotated_1"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(token_body("ghu_rotated_2", "ghr_rotated_2")),
        )
        .with_priority(1)
        .expect(1)
        .mount(github)
        .await;

    let (user_id, cookie) = insert_github_user(&app, "mona", Role::Member).await;
    let expired_and_stale = "role_checked_at = now() - interval '2 hours', \
         access_token_expires_at = now() - interval '1 minute'";
    age_user(&pool, user_id, expired_and_stale).await;

    let client = reqwest::Client::new();
    let requests = (0..10).map(|_| {
        let client = client.clone();
        let url = format!("{}{ME}", app.base);
        let cookie = cookie.clone();
        tokio::spawn(async move {
            client
                .get(url)
                .header(header::COOKIE, format!("curator_session={cookie}"))
                .send()
                .await
                .expect("request")
                .status()
        })
    });
    for status in join_all(requests).await {
        assert_eq!(status.expect("task"), StatusCode::OK);
    }
    wait_until(
        &pool,
        &format!(
            "SELECT role_checked_at > now() - interval '1 hour' \
                 AND access_token_expires_at > now() FROM users WHERE id = {user_id}"
        ),
        WAIT,
    )
    .await;

    // The next refresh must present the rotated token, not the original.
    age_user(&pool, user_id, expired_and_stale).await;
    assert_eq!(status_with_cookie(&app, &cookie, ME).await, StatusCode::OK);
    wait_until(
        &pool,
        &format!(
            "SELECT role_checked_at > now() - interval '1 hour' \
                 AND access_token_expires_at > now() FROM users WHERE id = {user_id}"
        ),
        WAIT,
    )
    .await;
    // Both refresh mocks expect exactly one call, checked when the server drops.
    github.verify().await;
}

#[sqlx::test]
async fn undecryptable_tokens_require_reauth(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    no_github_calls(gh(&app)).await;
    // A: the access token cannot be opened and is still valid.
    let (first, first_cookie) = insert_github_user(&app, "mona", Role::Member).await;
    age_user(
        &pool,
        first,
        "role_checked_at = now() - interval '25 hours', access_token_enc = 'not-sealed'",
    )
    .await;
    // B: the access token has expired and the refresh token cannot be opened.
    let (second, second_cookie) = insert_github_user(&app, "octo", Role::Member).await;
    age_user(
        &pool,
        second,
        "role_checked_at = now() - interval '25 hours', \
         access_token_expires_at = now() - interval '1 minute', \
         refresh_token_enc = 'not-sealed'",
    )
    .await;

    assert_eq!(
        status_with_cookie(&app, &first_cookie, ME).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status_with_cookie(&app, &second_cookie, ME).await,
        StatusCode::UNAUTHORIZED
    );
    let audited: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = 'auth.reauth_required'")
            .fetch_one(&pool)
            .await
            .expect("count audit");
    assert_eq!(audited, 2);
}

#[sqlx::test]
async fn anonymous_read_never_calls_github(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    no_github_calls(gh(&app)).await;
    let mut current = settings::get(&pool).await.expect("settings");
    current.require_auth_for_read = false;
    settings::put(&pool, &current).await.expect("save settings");

    let (status, _) = get_index(&app, "private", "serde", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "anonymous read is served");

    // A token whose creator has lost access is served as anonymous on a public
    // read, and GitHub is not asked.
    let (user_id, _) = insert_github_user(&app, "mona", Role::Member).await;
    let token = token_for(&pool, Some(user_id), &[Scope::Read]).await;
    users::lose_access(&pool, user_id, "auth.role_lost", "removed")
        .await
        .expect("lose access");
    let (status, _) = get_index(&app, "private", "serde", Some(&token)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "served as if anonymous");
}

/// The membership call answers 401, `times` times or always.
async fn membership_rejected(github: &MockServer, times: Option<u64>) {
    let mock = Mock::given(method("GET"))
        .and(path_regex(r"^/user/memberships/orgs/[^/]+$"))
        .respond_with(ResponseTemplate::new(401))
        .with_priority(1);
    let mock = match times {
        Some(n) => mock.up_to_n_times(n),
        None => mock,
    };
    mock.mount(github).await;
}

/// The refresh call for `presented` returns the pair `rotated`. Expected `times`
/// times, checked when the server is verified or dropped.
async fn mock_refresh(github: &MockServer, presented: &str, rotated: &str, times: u64) {
    Mock::given(method("POST"))
        .and(path("/login/oauth/access_token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains(format!("refresh_token={presented}")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(token_body(&format!("ghu_{rotated}"), rotated)),
        )
        .with_priority(1)
        .expect(times)
        .mount(github)
        .await;
}

async fn role_of(pool: &PgPool, user_id: i64) -> String {
    sqlx::query_scalar("SELECT role FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(pool)
        .await
        .expect("role")
}

async fn put_with_cookie(app: &TestApp, cookie: &str, path: &str, body: Value) -> StatusCode {
    reqwest::Client::new()
        .put(format!("{}{path}", app.base))
        .header(header::COOKIE, format!("curator_session={cookie}"))
        .json(&body)
        .send()
        .await
        .expect("request")
        .status()
}

#[sqlx::test]
async fn unauthorized_once_refreshes_and_keeps_role(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let github = gh(&app);
    mock_github_user(github, "octo", 1, "admin").await;
    membership_rejected(github, Some(1)).await;
    mock_refresh(github, "ghr_test_refresh", "ghr_after_401", 1).await;
    let (user_id, cookie) = insert_github_user(&app, "octo", Role::Owner).await;
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '2 hours'",
    )
    .await;

    assert_eq!(
        status_with_cookie(&app, &cookie, AUDIT).await,
        StatusCode::OK
    );
    wait_until(&pool, &role_check_done(user_id), WAIT).await;
    assert_eq!(role_of(&pool, user_id).await, "owner", "the role is kept");
    github.verify().await;
}

#[sqlx::test]
async fn unauthorized_after_refresh_is_lost(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let github = gh(&app);
    mock_github_user(github, "mona", 2, "member").await;
    membership_rejected(github, None).await;
    mock_refresh(github, "ghr_test_refresh", "ghr_after_401", 1).await;
    let (user_id, cookie) = insert_github_user(&app, "mona", Role::Member).await;
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '2 hours'",
    )
    .await;

    assert_eq!(status_with_cookie(&app, &cookie, ME).await, StatusCode::OK);
    wait_until(
        &pool,
        &format!("SELECT role = 'none' FROM users WHERE id = {user_id}"),
        WAIT,
    )
    .await;
    assert_eq!(
        status_with_cookie(&app, &cookie, ME).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(audit_count(&pool, "auth.role_lost").await, 1);
    github.verify().await;
}

#[sqlx::test]
async fn near_expiry_refresh_then_unauthorized_is_lost_with_one_refresh(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let github = gh(&app);
    mock_github_user(github, "mona", 2, "member").await;
    membership_rejected(github, None).await;
    // One proactive refresh; the 401 that follows must not cause a second.
    mock_refresh(github, "ghr_test_refresh", "ghr_after_expiry", 1).await;
    let (user_id, cookie) = insert_github_user(&app, "mona", Role::Member).await;
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '2 hours', \
         access_token_expires_at = now() + interval '1 minute'",
    )
    .await;

    assert_eq!(status_with_cookie(&app, &cookie, ME).await, StatusCode::OK);
    wait_until(
        &pool,
        &format!("SELECT role = 'none' FROM users WHERE id = {user_id}"),
        WAIT,
    )
    .await;
    assert_eq!(
        status_with_cookie(&app, &cookie, ME).await,
        StatusCode::UNAUTHORIZED
    );
    github.verify().await;
}

#[sqlx::test]
async fn very_stale_owner_with_hanging_github_gets_no_admin(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let github = gh(&app);
    mock_github_user(github, "octo", 1, "admin").await;
    // Membership answers admin, but only after the 5 s wait has ended.
    Mock::given(method("GET"))
        .and(path_regex(r"^/user/memberships/orgs/[^/]+$"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"state": "active", "role": "admin"}))
                .set_delay(Duration::from_secs(6)),
        )
        .with_priority(1)
        .mount(github)
        .await;
    let (user_id, cookie) = insert_github_user(&app, "octo", Role::Owner).await;
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '25 hours'",
    )
    .await;

    assert_eq!(
        put_with_cookie(
            &app,
            &cookie,
            "/api/v1/admin/settings",
            json!({"require_auth_for_read": true})
        )
        .await,
        StatusCode::FORBIDDEN,
        "an owner whose role cannot be confirmed gets no admin write"
    );
    // Let the timed-out check finish before the server goes away.
    wait_until(&pool, &role_check_done(user_id), Duration::from_secs(15)).await;
}

#[sqlx::test]
async fn rotated_pair_survives_a_failed_verdict_write(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let github = gh(&app);
    // An Ok verdict writes last_ok_check_at, and the trigger below fails that write.
    mock_github_user(github, "mona", 2, "member").await;
    mock_refresh(github, "ghr_test_refresh", "ghr_rotated", 1).await;
    let (user_id, cookie) = insert_github_user(&app, "mona", Role::Member).await;
    sqlx::query(
        "CREATE FUNCTION fail_verdict_write() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'simulated verdict write failure'; END $$",
    )
    .execute(&pool)
    .await
    .expect("function");
    sqlx::query(
        "CREATE TRIGGER fail_verdict_write BEFORE UPDATE OF last_ok_check_at ON users \
         FOR EACH ROW EXECUTE FUNCTION fail_verdict_write()",
    )
    .execute(&pool)
    .await
    .expect("trigger");
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '25 hours', \
         access_token_expires_at = now() + interval '1 minute'",
    )
    .await;

    // The request waits for the round, which refreshes and then fails its verdict.
    assert_eq!(status_with_cookie(&app, &cookie, ME).await, StatusCode::OK);
    assert_eq!(role_of(&pool, user_id).await, "member");
    let stored: String = sqlx::query_scalar("SELECT refresh_token_enc FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&pool)
        .await
        .expect("refresh token");
    let opened = Sealer::new(TEST_CLIENT_SECRET).open(&stored).expect("open");
    assert_eq!(
        opened, "ghr_rotated",
        "the rotated refresh token was committed"
    );
    github.verify().await;
}

#[sqlx::test]
async fn restart_without_github_config_refuses_github_users(pool: PgPool) {
    let (_, owner_cookie) = insert_github_user_with_authority(
        &pool,
        Some("http://mock|http://mock|id|acme"),
        "octo",
        Role::Owner,
    )
    .await;
    let (member_id, member_cookie) = insert_github_user_with_authority(
        &pool,
        Some("http://mock|http://mock|id|acme"),
        "mona",
        Role::Member,
    )
    .await;
    let token = token_for(&pool, Some(member_id), &[Scope::Read]).await;

    // The same database, restarted with admin_password and no [github].
    let restarted = spawn(pool.clone()).await;
    assert_eq!(
        status_with_cookie(&restarted, &owner_cookie, ME).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status_with_cookie(&restarted, &member_cookie, ME).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status_with_token(&restarted, &token, AUDIT).await,
        StatusCode::FORBIDDEN,
        "a member's token loses every scope without GitHub"
    );
}

async fn audit_count(pool: &PgPool, action: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = $1")
        .bind(action)
        .fetch_one(pool)
        .await
        .expect("audit count")
}

/// Who is calling a token route: a session cookie or a bearer token.
enum Auth<'a> {
    Cookie(&'a str),
    Bearer(&'a str),
}

/// Sends one request and returns the status and the parsed JSON body (`Null`
/// for an empty body).
async fn call(
    app: &TestApp,
    auth: Auth<'_>,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = reqwest::Client::new().request(method, format!("{}{path}", app.base));
    request = match auth {
        Auth::Cookie(cookie) => request.header(header::COOKIE, format!("curator_session={cookie}")),
        Auth::Bearer(token) => request.bearer_auth(token),
    };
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

/// Creates a token as the caller and returns its id and secret.
async fn create_as(app: &TestApp, cookie: &str, name: &str, scopes: &[&str]) -> (i64, String) {
    let (status, body) = call(
        app,
        Auth::Cookie(cookie),
        Method::POST,
        TOKENS,
        Some(json!({ "name": name, "scopes": scopes })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    (
        body["info"]["id"].as_i64().expect("id"),
        body["token"].as_str().expect("secret").to_owned(),
    )
}

/// The names of the tokens the caller can list.
async fn listed_names(app: &TestApp, cookie: &str) -> Vec<String> {
    let (status, body) = call(app, Auth::Cookie(cookie), Method::GET, TOKENS, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body.as_array()
        .expect("token list")
        .iter()
        .map(|token| token["name"].as_str().expect("name").to_owned())
        .collect()
}

#[sqlx::test]
async fn member_cannot_create_publish_token(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let (_, cookie) = insert_github_user(&app, "mona", Role::Member).await;

    let (status, body) = call(
        &app,
        Auth::Cookie(&cookie),
        Method::POST,
        TOKENS,
        Some(json!({ "name": "ci", "scopes": ["read", "publish"] })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        body["errors"][0]["detail"], "members can only create read tokens",
        "{body}"
    );
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM api_tokens WHERE name = 'ci'")
        .fetch_one(&pool)
        .await
        .expect("count tokens");
    assert_eq!(stored, 0, "a refused request stores nothing");
}

#[sqlx::test]
async fn member_creates_read_token(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let (user_id, cookie) = insert_github_user(&app, "mona", Role::Member).await;

    let (id, secret) = create_as(&app, &cookie, "ci", &["read"]).await;
    assert_eq!(
        status_with_token(&app, &secret, REPOS).await,
        StatusCode::OK,
        "the member's read token reads"
    );
    let creator: Option<i64> =
        sqlx::query_scalar("SELECT created_by_user_id FROM api_tokens WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .expect("creator");
    assert_eq!(creator, Some(user_id), "the creator is recorded");
    let me: Me = reqwest::Client::new()
        .get(format!("{}{ME}", app.base))
        .bearer_auth(&secret)
        .send()
        .await
        .expect("me request")
        .json()
        .await
        .expect("me body");
    assert_eq!(
        (me.username.as_str(), me.role.as_str(), me.kind.as_str()),
        ("token:ci", "member", "token"),
        "a token's role label is its creator's role"
    );
}

#[sqlx::test]
async fn member_lists_only_own_tokens(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let (_, owner) = insert_github_user(&app, "octo", Role::Owner).await;
    let (_, member) = insert_github_user(&app, "mona", Role::Member).await;
    create_as(&app, &owner, "octo-ci", &["read", "publish"]).await;
    create_as(&app, &member, "mona-ci", &["read"]).await;
    let (_, admin) = call(
        &app,
        Auth::Bearer(&app.admin_token),
        Method::POST,
        TOKENS,
        Some(json!({ "name": "from-admin", "scopes": ["read"] })),
    )
    .await;
    assert_eq!(admin["info"]["created_by"], "admin");

    assert_eq!(
        listed_names(&app, &member).await,
        vec!["mona-ci".to_owned()],
        "a member sees only the tokens it created"
    );
    let owner_view = listed_names(&app, &owner).await;
    for name in ["octo-ci", "mona-ci", "from-admin"] {
        assert!(owner_view.contains(&name.to_owned()), "owner sees {name}");
    }
}

#[sqlx::test]
async fn member_cannot_revoke_others(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let (_, owner) = insert_github_user(&app, "octo", Role::Owner).await;
    let (_, member) = insert_github_user(&app, "mona", Role::Member).await;
    let (owners_id, owners_secret) = create_as(&app, &owner, "octo-ci", &["read"]).await;
    let (own_id, own_secret) = create_as(&app, &member, "mona-ci", &["read"]).await;

    let (status, body) = call(
        &app,
        Auth::Cookie(&member),
        Method::DELETE,
        &format!("{TOKENS}/{owners_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(
        status_with_token(&app, &owners_secret, REPOS).await,
        StatusCode::OK,
        "the other user's token still works"
    );

    let (status, _) = call(
        &app,
        Auth::Cookie(&member),
        Method::DELETE,
        &format!("{TOKENS}/{own_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        status_with_token(&app, &own_secret, REPOS).await,
        StatusCode::UNAUTHORIZED,
        "a member's own token is revoked"
    );
}

#[sqlx::test]
async fn token_capped_by_creator_role(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let github = gh(&app);
    mock_github_user(github, "octo", 1, "admin").await;
    let (user_id, cookie) = insert_github_user(&app, "octo", Role::Owner).await;
    let (_, token) = create_as(&app, &cookie, "ci", &["read", "publish"]).await;
    assert!(
        publish(&app, "private", "demo", "0.1.0", "[]", &token)
            .await
            .status()
            .is_success(),
        "the owner's publish token publishes before the demotion"
    );

    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '25 hours'",
    )
    .await;
    mock_github_set_role(github, "acme", "member").await;

    assert_eq!(
        publish(&app, "private", "demo", "0.2.0", "[]", &token)
            .await
            .status(),
        StatusCode::FORBIDDEN,
        "the publish scope follows the creator's current role"
    );
    assert_eq!(
        status_with_token(&app, &token, REPOS).await,
        StatusCode::OK,
        "the read scope stays"
    );
}

#[sqlx::test]
async fn token_of_removed_creator_forbidden(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    mock_github_user(gh(&app), "mona", 2, "none").await;
    let (user_id, cookie) = insert_github_user(&app, "mona", Role::Member).await;
    let (_, token) = create_as(&app, &cookie, "ci", &["read"]).await;
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '25 hours'",
    )
    .await;

    assert_eq!(
        status_with_token(&app, &token, REPOS).await,
        StatusCode::FORBIDDEN,
        "a token whose creator has no access is refused"
    );
}

#[sqlx::test]
async fn token_info_shows_creator(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let (_, owner) = insert_github_user(&app, "octo", Role::Owner).await;
    let (_, member) = insert_github_user(&app, "mona", Role::Member).await;
    create_as(&app, &owner, "octo-ci", &["read"]).await;
    let (_, created) = call(
        &app,
        Auth::Cookie(&owner),
        Method::POST,
        TOKENS,
        Some(json!({ "name": "octo-two", "scopes": ["read"] })),
    )
    .await;
    assert_eq!(created["info"]["created_by"], "octo", "{created}");
    create_as(&app, &member, "mona-ci", &["read"]).await;

    let (status, listed) = call(
        &app,
        Auth::Bearer(&app.admin_token),
        Method::GET,
        TOKENS,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let creators: Vec<(String, Value)> = listed
        .as_array()
        .expect("list")
        .iter()
        .map(|token| {
            (
                token["name"].as_str().expect("name").to_owned(),
                token["created_by"].clone(),
            )
        })
        .collect();
    assert!(
        creators.contains(&("octo-ci".into(), json!("octo"))),
        "{creators:?}"
    );
    assert!(
        creators.contains(&("mona-ci".into(), json!("mona"))),
        "{creators:?}"
    );
}

#[sqlx::test]
async fn token_made_by_token_keeps_creator(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let github = gh(&app);
    mock_github_user(github, "octo", 1, "admin").await;
    let (user_id, cookie) = insert_github_user(&app, "octo", Role::Owner).await;
    let (_, minter) = create_as(&app, &cookie, "minter", &["admin"]).await;
    let (_, reader) = create_as(&app, &cookie, "reader", &["read"]).await;

    // The owner's admin token mints a publish token. It is recorded under the
    // owner, not left without a creator, so the demotion caps it too.
    let (status, created) = call(
        &app,
        Auth::Bearer(&minter),
        Method::POST,
        TOKENS,
        Some(json!({ "name": "child", "scopes": ["read", "publish"] })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["info"]["created_by"], "octo");
    let child = created["token"].as_str().expect("secret").to_owned();

    let (status, body) = call(&app, Auth::Bearer(&reader), Method::GET, TOKENS, None).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a read token manages nothing: {body}"
    );

    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '25 hours'",
    )
    .await;
    mock_github_set_role(github, "acme", "member").await;
    assert_eq!(
        publish(&app, "private", "demo", "0.1.0", "[]", &child)
            .await
            .status(),
        StatusCode::FORBIDDEN,
        "the minted token loses publish when its creator is demoted"
    );
    assert_eq!(status_with_token(&app, &child, REPOS).await, StatusCode::OK);
}

#[sqlx::test]
async fn grace_above_24h_caps_elevated_access_at_24h(pool: PgPool) {
    let app = spawn_with_github_config(pool.clone(), "acme", |cfg| {
        cfg.outage_grace_secs = 48 * 3600;
    })
    .await;
    github_down(gh(&app)).await;
    let (user_id, cookie) = insert_github_user(&app, "octo", Role::Owner).await;
    let token = token_for(&pool, Some(user_id), &[Scope::Read, Scope::Publish]).await;
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '25 hours', \
         last_ok_check_at = now() - interval '25 hours'",
    )
    .await;

    // An unreachable check moves role_checked_at for retry scheduling, yet
    // elevated access must remain capped at 24h after last_ok_check_at.
    assert_eq!(
        status_with_cookie(&app, &cookie, AUDIT).await,
        StatusCode::FORBIDDEN,
        "session admin expires at 24h even when outage_grace_secs is 48h"
    );
    assert_eq!(
        status_with_cookie(&app, &cookie, REPOS).await,
        StatusCode::OK,
        "session read stays available during outage"
    );
    assert_eq!(
        publish(&app, "private", "demo", "0.1.0", "[]", &token)
            .await
            .status(),
        StatusCode::FORBIDDEN,
        "creator-capped publish token expires at 24h even when outage_grace_secs is 48h"
    );
    assert_eq!(
        status_with_token(&app, &token, REPOS).await,
        StatusCode::OK,
        "creator-capped read stays available during outage"
    );
}

#[sqlx::test]
async fn check_interval_above_24h_still_checks_after_24h(pool: PgPool) {
    let app = spawn_with_github_config(pool.clone(), "acme", |cfg| {
        cfg.role_check_interval_secs = 48 * 3600;
        cfg.outage_grace_secs = 48 * 3600;
    })
    .await;
    let github = gh(&app);
    mock_github_user(github, "octo", 1, "member").await;
    let (user_id, cookie) = insert_github_user(&app, "octo", Role::Owner).await;
    let token = token_for(&pool, Some(user_id), &[Scope::Read, Scope::Publish]).await;
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '25 hours', \
         last_ok_check_at = now() - interval '25 hours'",
    )
    .await;

    // With interval > 24h, the 24h cap must still trigger a check and apply the
    // demotion rather than serving the stale owner grant.
    assert_eq!(
        status_with_cookie(&app, &cookie, AUDIT).await,
        StatusCode::FORBIDDEN,
        "demoted owner loses admin once 24h old even with 48h interval"
    );
    assert_eq!(me_role(&app, &cookie).await, "member");
    assert_eq!(
        publish(&app, "private", "demo", "0.1.0", "[]", &token)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(status_with_token(&app, &token, REPOS).await, StatusCode::OK);
}

#[sqlx::test]
async fn delayed_owner_check_does_not_overwrite_newer_member_sign_in(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let github = gh(&app);
    mock_github_user(github, "octo", 1, "admin").await;
    let old_cookie = github_login(&app, "octo").await;
    let user_id: i64 = sqlx::query_scalar("SELECT id FROM users WHERE github_id = 1")
        .fetch_one(&pool)
        .await
        .expect("user id");
    let before_calls = membership_calls(github).await;

    // Next membership check (from background round) takes 800ms and returns admin.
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
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '2 hours'",
    )
    .await;

    // Trigger the delayed background role check.
    assert_eq!(me_role(&app, &old_cookie).await, "owner");
    let deadline = tokio::time::Instant::now() + WAIT;
    while membership_calls(github).await <= before_calls {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for membership call"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Before the delayed admin answer returns, octo is demoted and signs in fresh.
    mock_github_set_role(github, "acme", "member").await;
    let new_cookie = github_login(&app, "octo").await;
    assert_eq!(role_of(&pool, user_id).await, "member");

    // Let the delayed old admin check finish and attempt its verdict write.
    tokio::time::sleep(Duration::from_millis(1000)).await;

    assert_eq!(
        role_of(&pool, user_id).await,
        "member",
        "delayed owner verdict must not overwrite newer member sign-in"
    );
    assert_eq!(me_role(&app, &new_cookie).await, "member");
    assert_eq!(
        status_with_cookie(&app, &new_cookie, AUDIT).await,
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test]
async fn delayed_loss_check_does_not_delete_newer_valid_session(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let github = gh(&app);
    mock_github_user(github, "mona", 2, "member").await;
    let old_cookie = github_login(&app, "mona").await;
    let user_id: i64 = sqlx::query_scalar("SELECT id FROM users WHERE github_id = 2")
        .fetch_one(&pool)
        .await
        .expect("user id");
    let before_calls = membership_calls(github).await;

    // Next membership check (from background round) takes 800ms and returns 404.
    Mock::given(method("GET"))
        .and(path_regex(r"^/user/memberships/orgs/[^/]+$"))
        .respond_with(ResponseTemplate::new(404).set_delay(Duration::from_millis(800)))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(github)
        .await;
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '2 hours'",
    )
    .await;

    assert_eq!(me_role(&app, &old_cookie).await, "member");
    let deadline = tokio::time::Instant::now() + WAIT;
    while membership_calls(github).await <= before_calls {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for membership call"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // While the old 404 is in flight, mona keeps membership and signs in fresh.
    mock_github_set_role(github, "acme", "member").await;
    let new_cookie = github_login(&app, "mona").await;
    assert_eq!(role_of(&pool, user_id).await, "member");

    // Let the delayed 404 verdict finish.
    tokio::time::sleep(Duration::from_millis(1000)).await;

    assert_eq!(
        role_of(&pool, user_id).await,
        "member",
        "delayed loss verdict must not revoke newer sign-in"
    );
    assert_eq!(
        status_with_cookie(&app, &new_cookie, ME).await,
        StatusCode::OK,
        "fresh valid session must survive the delayed loss verdict"
    );
}

#[sqlx::test]
async fn incomplete_github_block_disables_github_auth_and_cached_access(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    mock_github_user(gh(&app), "octo", 1, "admin").await;
    let cookie = github_login(&app, "octo").await;
    let (_, token) = create_as(&app, &cookie, "ci", &["read", "admin"]).await;

    // Restart with password fallback and an all-empty [github] block.
    let restarted = spawn_with(pool, |cfg| {
        cfg.admin_password = Some("test-pass".into());
        cfg.github = Some(GithubConfig {
            client_id: String::new(),
            client_secret: String::new(),
            org: String::new(),
            role_check_interval_secs: 3600,
            outage_grace_secs: 86400,
            web_url: Url::parse("https://github.com").expect("url"),
            api_url: Url::parse("https://api.github.com").expect("url"),
        });
    })
    .await;

    let methods: AuthMethods = reqwest::get(format!("{}/api/v1/auth/methods", restarted.base))
        .await
        .expect("methods request")
        .json()
        .await
        .expect("methods body");
    assert_eq!(
        methods,
        AuthMethods {
            github: false,
            password: true,
        },
        "incomplete [github] block must not advertise GitHub sign-in"
    );
    assert_eq!(
        status_with_cookie(&restarted, &cookie, ME).await,
        StatusCode::UNAUTHORIZED,
        "stored GitHub session must not work when [github] is incomplete"
    );
    assert_eq!(
        status_with_token(&restarted, &token, REPOS).await,
        StatusCode::FORBIDDEN,
        "stored GitHub token must not keep cached role when [github] is incomplete"
    );
}

#[sqlx::test]
async fn org_change_requires_confirmation_and_refuses_old_grant_during_outage(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let github = gh(&app);
    mock_github_user(github, "octo", 1, "admin").await;
    let cookie = github_login(&app, "octo").await;
    let (_, token) = create_as(&app, &cookie, "ci", &["read", "admin"]).await;
    let same_issuer_url = Url::parse(&github.uri()).expect("mock URL");

    // Restart with a different org under the SAME issuer while GitHub is unreachable (500).
    github.reset().await;
    github_down(github).await;
    let outage_restarted = spawn_with(pool.clone(), |cfg| {
        cfg.public_url = Some(Url::parse("http://127.0.0.1:18080").expect("url"));
        cfg.github = Some(test_github_config("other-org", &same_issuer_url));
    })
    .await;

    assert_eq!(
        status_with_cookie(&outage_restarted, &cookie, REPOS).await,
        StatusCode::UNAUTHORIZED,
        "cached role from previous org must not be served during outage before new org confirms"
    );
    assert_eq!(
        status_with_token(&outage_restarted, &token, REPOS).await,
        StatusCode::FORBIDDEN,
        "token from previous org must not keep read during outage before new org confirms"
    );

    // Once the same issuer answers for the new org (octo is only a member in other-org),
    // the existing token pair is reused and role becomes member.
    github.reset().await;
    mock_github_user(github, "octo", 1, "member").await;
    sqlx::query("UPDATE users SET attempted_at = now() - interval '61 seconds'")
        .execute(&pool)
        .await
        .ok();
    let confirmed_restarted = spawn_with(pool, |cfg| {
        cfg.public_url = Some(Url::parse("http://127.0.0.1:18080").expect("url"));
        cfg.github = Some(test_github_config("other-org", &same_issuer_url));
    })
    .await;

    assert_eq!(
        status_with_cookie(&confirmed_restarted, &cookie, REPOS).await,
        StatusCode::OK,
        "member confirmed in new org can read"
    );
    assert_eq!(
        status_with_cookie(&confirmed_restarted, &cookie, AUDIT).await,
        StatusCode::FORBIDDEN,
        "owner grant from old org must not survive org change"
    );
    assert_eq!(
        status_with_token(&confirmed_restarted, &token, AUDIT).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        status_with_token(&confirmed_restarted, &token, REPOS).await,
        StatusCode::OK
    );
}

#[sqlx::test]
async fn token_with_zero_effective_scopes_gets_403_on_me(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let (user_id, _) = insert_github_user(&app, "mona", Role::Member).await;
    let token = token_for(&pool, Some(user_id), &[Scope::Read]).await;
    users::lose_access(&pool, user_id, "auth.role_lost", "removed")
        .await
        .expect("lose access");

    assert_eq!(
        status_with_token(&app, &token, ME).await,
        StatusCode::FORBIDDEN,
        "recognized token with zero effective scopes must get 403 on /auth/me"
    );
    assert_eq!(
        status_with_token(&app, "cur_invalid", ME).await,
        StatusCode::UNAUTHORIZED,
        "invalid token must get 401 on /auth/me"
    );
    let anon = reqwest::Client::new()
        .get(format!("{}{ME}", app.base))
        .send()
        .await
        .expect("request")
        .status();
    assert_eq!(anon, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn stale_owner_read_returns_promptly_while_elevated_waits_and_fails_closed(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let github = gh(&app);
    mock_github_user(github, "octo", 1, "admin").await;
    let (user_id, cookie) = insert_github_user(&app, "octo", Role::Owner).await;
    let read_token = token_for(&pool, Some(user_id), &[Scope::Read]).await;
    let publish_token = token_for(&pool, Some(user_id), &[Scope::Read, Scope::Publish]).await;
    assert!(
        publish(&app, "private", "demo", "0.1.0", "[]", &publish_token)
            .await
            .status()
            .is_success()
    );

    // GitHub hangs longer than the 5s wait timeout.
    Mock::given(method("GET"))
        .and(path_regex(r"^/user/memberships/orgs/[^/]+$"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"state": "active", "role": "admin"}))
                .set_delay(Duration::from_secs(6)),
        )
        .with_priority(1)
        .mount(github)
        .await;

    // Elevated grant has lapsed (25h), while role_checked_at is only 2h old.
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '2 hours', \
         last_ok_check_at = now() - interval '25 hours'",
    )
    .await;

    let client = reqwest::Client::new();
    let started = tokio::time::Instant::now();
    let dl = client
        .get(format!(
            "{}/r/private/api/v1/crates/demo/0.1.0/download",
            app.base
        ))
        .bearer_auth(&read_token)
        .send()
        .await
        .expect("download");
    assert_eq!(dl.status(), StatusCode::OK);
    assert_eq!(
        status_with_token(&app, &publish_token, REPOS).await,
        StatusCode::OK
    );
    assert_eq!(
        status_with_cookie(&app, &cookie, REPOS).await,
        StatusCode::OK
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "usable read must not wait for expired elevated grant, took {:?}",
        started.elapsed()
    );

    // Wait for the spawned background check to finish before testing the
    // elevated wait, then re-age role_checked_at.
    wait_until(&pool, &role_check_done(user_id), Duration::from_secs(15)).await;
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '2 hours', \
         last_ok_check_at = now() - interval '25 hours'",
    )
    .await;

    // Elevated request waits on GitHub and fails closed once the 5s wait times out.
    let elevated_start = tokio::time::Instant::now();
    let pub_resp = publish(&app, "private", "demo", "0.2.0", "[]", &publish_token).await;
    assert_eq!(pub_resp.status(), StatusCode::FORBIDDEN);
    assert!(
        elevated_start.elapsed() >= Duration::from_secs(4),
        "elevated request should wait for check before failing closed, took {:?}",
        elevated_start.elapsed()
    );

    // 24h inactivity (very_stale) still waits even for a read request.
    wait_until(&pool, &role_check_done(user_id), Duration::from_secs(15)).await;
    github.reset().await;
    mock_github_user(github, "octo", 1, "none").await;
    age_user(
        &pool,
        user_id,
        "role_checked_at = now() - interval '25 hours'",
    )
    .await;
    assert_eq!(
        status_with_token(&app, &read_token, REPOS).await,
        StatusCode::FORBIDDEN,
        "read after 24h of inactivity must still wait and respect removal"
    );
}

#[sqlx::test]
async fn rotating_client_secret_immediately_refuses_cached_access_and_requires_reauth(
    pool: PgPool,
) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let github = gh(&app);
    mock_github_user(github, "octo", 1, "admin").await;
    let cookie = github_login(&app, "octo").await;
    let (_, token) = create_as(&app, &cookie, "ci", &["read", "admin"]).await;
    let github_url = Url::parse(&github.uri()).expect("mock URL");
    let calls_before = membership_calls(github).await;

    // Restart with a rotated client_secret while role_checked_at is still fresh.
    let restarted = spawn_with(pool.clone(), |cfg| {
        cfg.public_url = Some(Url::parse("http://127.0.0.1:18080").expect("url"));
        let mut gh_cfg = test_github_config("acme", &github_url);
        gh_cfg.client_secret = "rotated-secret".into();
        cfg.github = Some(gh_cfg);
    })
    .await;

    assert_eq!(
        status_with_cookie(&restarted, &cookie, ME).await,
        StatusCode::UNAUTHORIZED,
        "fresh cached grant must be refused immediately after client_secret rotation"
    );
    assert_eq!(
        status_with_token(&restarted, &token, REPOS).await,
        StatusCode::FORBIDDEN,
        "token must lose access immediately after client_secret rotation"
    );
    assert_eq!(
        membership_calls(github).await,
        calls_before,
        "rotated client_secret must not send old tokens to GitHub"
    );
    let role: String = sqlx::query_scalar("SELECT role FROM users WHERE github_id = 1")
        .fetch_one(&pool)
        .await
        .expect("role");
    assert_eq!(role, "none");
    assert_eq!(audit_count(&pool, "auth.reauth_required").await, 1);
}

#[sqlx::test]
async fn distinct_endpoint_trailing_slashes_do_not_share_authority(pool: PgPool) {
    let github = MockServer::start().await;
    mock_github_user(&github, "octo", 1, "admin").await;
    let base_url = github.uri();
    let api_single = Url::parse(&format!("{base_url}/v1/")).expect("url");
    let api_double = Url::parse(&format!("{base_url}/v1//")).expect("url");
    let web_url = Url::parse(&base_url).expect("url");

    let app = spawn_with(pool.clone(), |cfg| {
        cfg.public_url = Some(Url::parse("http://127.0.0.1:18080").expect("url"));
        let mut gh_cfg = test_github_config("acme", &web_url);
        gh_cfg.api_url = api_single.clone();
        cfg.github = Some(gh_cfg);
    })
    .await;
    let (_, cookie) = insert_github_user_with_authority(
        &pool,
        app.github_authority.as_deref(),
        "octo",
        Role::Owner,
    )
    .await;
    assert_eq!(status_with_cookie(&app, &cookie, ME).await, StatusCode::OK);

    // Restart with an extra trailing slash on api_url (which changes join_path URLs).
    let restarted = spawn_with(pool.clone(), |cfg| {
        cfg.public_url = Some(Url::parse("http://127.0.0.1:18080").expect("url"));
        let mut gh_cfg = test_github_config("acme", &web_url);
        gh_cfg.api_url = api_double.clone();
        cfg.github = Some(gh_cfg);
    })
    .await;

    assert_eq!(
        status_with_cookie(&restarted, &cookie, ME).await,
        StatusCode::UNAUTHORIZED,
        "distinct endpoint path with extra trailing slash must not share cached authority"
    );
    assert!(
        github.received_requests().await.expect("reqs").is_empty(),
        "endpoint change must require fresh sign-in without sending old tokens"
    );
}

#[sqlx::test]
async fn null_authority_outage_backs_off_without_blocking_every_request(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    let github = gh(&app);
    // Simulate a 0002-style user row whose role_authority is NULL.
    let (user_id, cookie) =
        insert_github_user_with_authority(&pool, None, "octo", Role::Owner).await;
    let token = token_for(&pool, Some(user_id), &[Scope::Read]).await;

    // GitHub hangs for 600ms and returns 500.
    Mock::given(method("GET"))
        .and(path_regex(r"^/user/memberships/orgs/[^/]+$"))
        .respond_with(ResponseTemplate::new(500).set_delay(Duration::from_millis(600)))
        .mount(github)
        .await;

    // First request attempts confirmation and waits on GitHub.
    assert_eq!(
        status_with_cookie(&app, &cookie, ME).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(membership_calls(github).await, 1);
    let authority_after_outage: Option<String> =
        sqlx::query_scalar("SELECT role_authority FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_one(&pool)
            .await
            .expect("authority");
    assert!(
        authority_after_outage.is_none(),
        "failed outage check must not mark authority as confirmed"
    );

    // Subsequent requests during the 60s backoff must NOT block on GitHub.
    let started = tokio::time::Instant::now();
    assert_eq!(
        status_with_cookie(&app, &cookie, ME).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status_with_token(&app, &token, REPOS).await,
        StatusCode::FORBIDDEN
    );
    assert!(
        started.elapsed() < Duration::from_millis(300),
        "requests during outage backoff must not block on GitHub, took {:?}",
        started.elapsed()
    );
    assert_eq!(
        membership_calls(github).await,
        1,
        "requests during outage backoff must not call GitHub again"
    );

    // Once backoff passes and GitHub recovers, confirmation succeeds.
    github.reset().await;
    mock_github_user(github, "octo", 1, "admin").await;
    age_user(
        &pool,
        user_id,
        "attempted_at = now() - interval '61 seconds'",
    )
    .await;
    assert_eq!(status_with_cookie(&app, &cookie, ME).await, StatusCode::OK);
    assert_eq!(status_with_token(&app, &token, REPOS).await, StatusCode::OK);
}

#[sqlx::test]
async fn endpoint_change_requires_fresh_sign_in_without_sending_old_tokens(pool: PgPool) {
    let app = spawn_with_github(pool.clone(), "acme").await;
    mock_github_user(gh(&app), "octo", 1, "admin").await;
    let cookie = github_login(&app, "octo").await;
    let (_, token) = create_as(&app, &cookie, "ci", &["read", "admin"]).await;

    // Restart pointing at a new GitHub endpoint.
    let new_github = MockServer::start().await;
    mock_github_user(&new_github, "octo", 1, "admin").await;
    let new_url = Url::parse(&new_github.uri()).expect("mock URL");
    let restarted = spawn_with(pool.clone(), |cfg| {
        cfg.public_url = Some(Url::parse("http://127.0.0.1:18080").expect("url"));
        cfg.github = Some(test_github_config("acme", &new_url));
    })
    .await;

    assert_eq!(
        status_with_cookie(&restarted, &cookie, ME).await,
        StatusCode::UNAUTHORIZED,
        "session issued by previous endpoint must require fresh sign-in"
    );
    assert_eq!(
        status_with_token(&restarted, &token, REPOS).await,
        StatusCode::FORBIDDEN,
        "token creator grant from previous endpoint must require fresh sign-in"
    );
    assert!(
        new_github
            .received_requests()
            .await
            .expect("requests")
            .is_empty(),
        "old token pair must never be sent to the new endpoint"
    );
    assert_eq!(audit_count(&pool, "auth.reauth_required").await, 1);
}
