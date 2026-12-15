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
use curator_core::{
    api::{Login, Me},
    scope::Scope,
};
use rand::Rng;
use serde_json::json;
use sqlx::PgPool;

use super::{MaybePrincipal, Principal, sha256_hex};
use crate::{audit, error::AppError, settings, state::AppState};

/// Name of the session cookie.
pub const SESSION_COOKIE: &str = "curator_session";
const SESSION_LIFETIME_SECS: i64 = 7 * 24 * 60 * 60;
const FAILED_LOGIN_DELAY: Duration = Duration::from_millis(500);
const ADMIN_ACTOR: &str = "admin";

/// The session cookie value from the request, if present.
#[must_use]
pub fn cookie_value(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|cookies| cookies.split(';'))
        .find_map(|pair| {
            let (name, value) = pair.trim().split_once('=')?;
            (name == SESSION_COOKIE && !value.is_empty()).then_some(value)
        })
}

/// The admin username for a live session, or `None` if the cookie is unknown
/// or expired.
///
/// # Errors
///
/// Returns an error if the query fails.
pub async fn lookup_username(pool: &PgPool, cookie: &str) -> anyhow::Result<Option<String>> {
    let username = sqlx::query_scalar(
        "SELECT u.username FROM sessions s JOIN admin_user u ON u.id = s.admin_id \
         WHERE s.id = $1 AND s.expires_at > now()",
    )
    .bind(sha256_hex(cookie))
    .fetch_optional(pool)
    .await?;
    Ok(username)
}

/// The principal for a session cookie: an admin session carries `admin` scope.
///
/// # Errors
///
/// Returns an error if the query fails.
pub async fn principal(pool: &PgPool, cookie: &str) -> anyhow::Result<Option<Principal>> {
    Ok(lookup_username(pool, cookie).await?.map(|_| Principal {
        actor: ADMIN_ACTOR.to_owned(),
        scopes: vec![Scope::Admin],
    }))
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
    )
)]
pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Login>,
) -> Result<Response, AppError> {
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

    let cookie = new_cookie_value();
    let expires_at = Utc::now() + ChronoDuration::seconds(SESSION_LIFETIME_SECS);
    sqlx::query("INSERT INTO sessions (id, admin_id, expires_at) VALUES ($1, $2, $3)")
        .bind(sha256_hex(&cookie))
        .bind(admin_id)
        .bind(expires_at)
        .execute(&state.pool)
        .await
        .map_err(internal)?;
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

/// `GET /api/v1/auth/me`. Returns the caller: the admin username for a session
/// (`"admin"`), or `token:<name>` for an API token.
///
/// # Errors
///
/// Returns `Unauthorized` when there is no valid session or token.
#[utoipa::path(
    get,
    path = "/api/v1/auth/me",
    tag = "auth",
    responses(
        (status = 200, description = "The caller", body = Me),
        (status = 401, description = "No valid session or token"),
    )
)]
pub async fn me(principal: MaybePrincipal) -> Result<Json<Me>, AppError> {
    let principal = principal.0.ok_or(AppError::Unauthorized)?;
    Ok(Json(Me {
        username: principal.actor,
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

async fn cookies_secure(state: &AppState, headers: &HeaderMap) -> Result<bool, AppError> {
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

fn set_cookie_header(value: &str, secure: bool, max_age: i64) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!(
        "{SESSION_COOKIE}={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}{secure}"
    )
}

fn internal(err: sqlx::Error) -> AppError {
    AppError::Internal(err.into())
}
