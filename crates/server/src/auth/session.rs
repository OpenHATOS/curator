//! Admin web sessions. The cookie holds 32 random bytes; the database holds
//! only their SHA-256, so a leaked table cannot be replayed.

use std::time::Duration;

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{Duration as ChronoDuration, Utc};
use curator_core::api::{Login, Me};
use rand::Rng;
use serde_json::json;
use sqlx::{Executor, FromRow, PgConnection, PgPool, Postgres};

use super::{Principal, PrincipalKind, ReadPrincipal, Role, sha256_hex};
use crate::{audit, error::AppError, settings, state::AppState};

/// Name of the session cookie.
pub const SESSION_COOKIE: &str = "curator_session";
pub(super) const SESSION_LIFETIME_SECS: i64 = 7 * 24 * 60 * 60;
const FAILED_LOGIN_DELAY: Duration = Duration::from_millis(500);

/// The session cookie value from the request, if present.
#[must_use]
pub fn cookie_value(headers: &HeaderMap) -> Option<&str> {
    named_cookie(headers, SESSION_COOKIE)
}

/// The value of the cookie called `name` in the request, if present and not
/// empty.
pub(super) fn named_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|cookies| cookies.split(';'))
        .find_map(|pair| {
            let (found, value) = pair.trim().split_once('=')?;
            (found == name && !value.is_empty()).then_some(value)
        })
}

/// What a live session belongs to: the password admin's username, or a GitHub
/// user's id, login and stored role.
#[derive(Debug, FromRow)]
struct SessionRow {
    admin_username: Option<String>,
    user_id: Option<i64>,
    login: Option<String>,
    role: Option<String>,
}

/// The principal for a session cookie. A password session is an owner, but
/// only while password login is enabled (`password_login`): once it is turned
/// off, old password cookies stop working. A GitHub session carries the user's
/// role, and a user whose role is `none` gets no principal. An unknown or
/// expired cookie gets none.
///
/// # Errors
///
/// Returns an error if the query fails.
pub async fn principal(
    pool: &PgPool,
    cookie: &str,
    password_login: bool,
) -> anyhow::Result<Option<Principal>> {
    let row: Option<SessionRow> = sqlx::query_as(
        "SELECT a.username AS admin_username, u.id AS user_id, u.login, u.role \
         FROM sessions s \
         LEFT JOIN admin_user a ON a.id = s.admin_id \
         LEFT JOIN users u ON u.id = s.user_id \
         WHERE s.id = $1 AND s.expires_at > now()",
    )
    .bind(sha256_hex(cookie))
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    if row.admin_username.is_some() {
        return Ok(password_login.then(Principal::password_admin));
    }
    let (Some(user_id), Some(login), Some(role)) = (row.user_id, row.login, row.role) else {
        return Ok(None);
    };
    Ok(Role::from_db(&role).map(|role| Principal::github(user_id, &login, role)))
}

/// Starts a session for a GitHub user and returns the cookie value.
///
/// # Errors
///
/// Returns an error if the insert fails.
pub async fn create_for_user(pool: &PgPool, user_id: i64) -> anyhow::Result<String> {
    insert_session(pool, None, Some(user_id)).await
}

/// [`create_for_user`] inside the caller's transaction so session issuance is
/// atomic with the versioned role decision.
///
/// # Errors
///
/// Returns an error if the insert fails.
pub async fn create_for_user_in(conn: &mut PgConnection, user_id: i64) -> anyhow::Result<String> {
    insert_session(conn, None, Some(user_id)).await
}

/// Stores a new session for an admin or a user and returns the cookie value.
/// The database keeps only its hash.
async fn insert_session<'e, E>(
    executor: E,
    admin_id: Option<i64>,
    user_id: Option<i64>,
) -> anyhow::Result<String>
where
    E: Executor<'e, Database = Postgres>,
{
    let cookie = new_cookie_value();
    let expires_at = Utc::now() + ChronoDuration::seconds(SESSION_LIFETIME_SECS);
    sqlx::query("INSERT INTO sessions (id, admin_id, user_id, expires_at) VALUES ($1, $2, $3, $4)")
        .bind(sha256_hex(&cookie))
        .bind(admin_id)
        .bind(user_id)
        .bind(expires_at)
        .execute(executor)
        .await?;
    Ok(cookie)
}

/// `POST /api/v1/auth/login`. Sets the session cookie on success.
///
/// # Errors
///
/// Returns `Unauthorized` (after a fixed delay) for a wrong username or
/// password. Returns `Internal` if the database or hashing fails.
#[utoipa::path(
    post,
    path = "/api/v1/auth/login",
    tag = "auth",
    request_body = Login,
    responses(
        (status = 200, description = "Signed in; the session cookie is set", body = Me),
        (status = 401, description = "Wrong username or password"),
        (status = 404, description = "Password login is disabled"),
    )
)]
pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Login>,
) -> Result<Response, AppError> {
    if state.config.admin_password.is_none() {
        return Err(AppError::NotFound("password login is disabled".into()));
    }
    let row: Option<(i64, String)> =
        sqlx::query_as("SELECT id, password_hash FROM admin_user WHERE username = $1")
            .bind(&body.username)
            .fetch_optional(&state.pool)
            .await
            .map_err(internal)?;

    let Some(admin_id) = authenticate(body.password.clone(), row).await? else {
        tokio::time::sleep(FAILED_LOGIN_DELAY).await;
        return Err(AppError::Unauthorized);
    };

    let cookie = insert_session(&state.pool, Some(admin_id), None)
        .await
        .map_err(AppError::Internal)?;
    audit::record(
        &state.pool,
        &body.username,
        "admin.login",
        &body.username,
        json!({}),
    )
    .await
    .map_err(AppError::Internal)?;

    let secure = cookies_secure(&state, &headers).await?;
    let set_cookie = set_cookie_header(&cookie, secure, SESSION_LIFETIME_SECS);
    let me = Me {
        username: body.username,
        role: Role::Owner.as_str().to_owned(),
        kind: PrincipalKind::Password.as_str().to_owned(),
    };
    Ok((StatusCode::OK, [(header::SET_COOKIE, set_cookie)], Json(me)).into_response())
}

/// `POST /api/v1/auth/logout`. Ends the session named by the cookie and clears
/// the cookie.
///
/// # Errors
///
/// Returns `Internal` if the database or settings lookup fails.
#[utoipa::path(
    post,
    path = "/api/v1/auth/logout",
    tag = "auth",
    responses((status = 204, description = "Signed out; the cookie is cleared"))
)]
pub async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Some(cookie) = cookie_value(&headers) {
        sqlx::query("DELETE FROM sessions WHERE id = $1")
            .bind(sha256_hex(cookie))
            .execute(&state.pool)
            .await
            .map_err(internal)?;
    }
    let secure = cookies_secure(&state, &headers).await?;
    let clear = set_cookie_header("", secure, 0);
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, clear)]).into_response())
}

/// `GET /api/v1/auth/me`. Returns the caller's actor name (`admin`,
/// `github:<login>` or `token:<name>`), its role and how it signed in.
///
/// # Errors
///
/// Returns `Unauthorized` when there is no valid session or token, and
/// `Forbidden` when a recognized token has no active read access.
#[utoipa::path(
    get,
    path = "/api/v1/auth/me",
    tag = "auth",
    responses(
        (status = 200, description = "The caller", body = Me),
        (status = 401, description = "No valid session or token"),
        (status = 403, description = "Token has no active access"),
    )
)]
pub async fn me(principal: ReadPrincipal) -> Result<Json<Me>, AppError> {
    let principal = super::require(&principal.0, curator_core::scope::Scope::Read)?;
    Ok(Json(Me {
        username: principal.username().to_owned(),
        role: principal.role.as_str().to_owned(),
        kind: principal.kind.as_str().to_owned(),
    }))
}

/// Verifies a password in a blocking thread and returns the admin id on
/// success. For an unknown user the password is hashed anyway, so the timing
/// does not reveal whether the username exists.
async fn authenticate(
    password: String,
    admin: Option<(i64, String)>,
) -> Result<Option<i64>, AppError> {
    tokio::task::spawn_blocking(move || {
        let argon2 = Argon2::default();
        let Some((id, hash)) = admin else {
            let _ = argon2.hash_password(password.as_bytes());
            return None;
        };
        let parsed = PasswordHash::new(&hash).ok()?;
        argon2
            .verify_password(password.as_bytes(), &parsed)
            .is_ok()
            .then_some(id)
    })
    .await
    .map_err(|err| AppError::Internal(err.into()))
}

pub(super) async fn cookies_secure(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<bool, AppError> {
    let settings = settings::get(&state.pool)
        .await
        .map_err(AppError::Internal)?;
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    Ok(settings::public_base(&settings, &state.config, host).starts_with("https://"))
}

fn new_cookie_value() -> String {
    let mut bytes = [0_u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(super) fn set_cookie_header(value: &str, secure: bool, max_age: i64) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!(
        "{SESSION_COOKIE}={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}{secure}"
    )
}

fn internal(err: sqlx::Error) -> AppError {
    AppError::Internal(err.into())
}
