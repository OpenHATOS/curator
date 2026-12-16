//! GitHub accounts: their role, when it was last checked, and their GitHub
//! tokens. The tokens are stored sealed (see `github::crypto`), never in
//! plain text.

use std::fmt;

use anyhow::Result;
use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::{FromRow, PgConnection, PgPool};

use super::Role;
use crate::audit;

/// A GitHub token pair, already sealed with `github::crypto::Sealer`.
#[derive(Clone)]
pub struct SealedPair {
    pub access_token_enc: String,
    pub access_expires_at: DateTime<Utc>,
    pub refresh_token_enc: String,
    pub refresh_expires_at: DateTime<Utc>,
}

impl fmt::Debug for SealedPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealedPair")
            .field("access_token_enc", &"<sealed>")
            .field("access_expires_at", &self.access_expires_at)
            .field("refresh_token_enc", &"<sealed>")
            .field("refresh_expires_at", &self.refresh_expires_at)
            .finish()
    }
}

/// One `users` row. `role` is the stored text: `owner`, `member` or `none`.
#[derive(Clone, FromRow)]
pub struct UserRow {
    pub id: i64,
    pub github_id: i64,
    pub login: String,
    pub role: String,
    pub role_checked_at: DateTime<Utc>,
    pub last_ok_check_at: DateTime<Utc>,
    pub access_token_enc: String,
    #[sqlx(rename = "access_token_expires_at")]
    pub access_expires_at: DateTime<Utc>,
    pub refresh_token_enc: String,
    #[sqlx(rename = "refresh_token_expires_at")]
    pub refresh_expires_at: DateTime<Utc>,
    pub auth_version: i64,
    pub role_authority: Option<String>,
    pub attempted_authority: Option<String>,
    pub attempted_at: Option<DateTime<Utc>>,
}

impl fmt::Debug for UserRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UserRow")
            .field("id", &self.id)
            .field("github_id", &self.github_id)
            .field("login", &self.login)
            .field("role", &self.role)
            .field("role_checked_at", &self.role_checked_at)
            .field("last_ok_check_at", &self.last_ok_check_at)
            .field("access_token_enc", &"<sealed>")
            .field("access_expires_at", &self.access_expires_at)
            .field("refresh_token_enc", &"<sealed>")
            .field("refresh_expires_at", &self.refresh_expires_at)
            .field("auth_version", &self.auth_version)
            .field("role_authority", &self.role_authority)
            .field("attempted_authority", &self.attempted_authority)
            .field("attempted_at", &self.attempted_at)
            .finish()
    }
}

/// Creates the user for `github_id`, or updates the existing one. Returns the
/// `users.id`. Every field the sign-in writes is refreshed, and the role was
/// just confirmed with GitHub.
///
/// # Errors
///
/// Returns an error if the insert fails.
pub async fn upsert(
    pool: &PgPool,
    github_id: i64,
    login: &str,
    role: Role,
    pair: &SealedPair,
    authority: Option<&str>,
) -> Result<i64> {
    let mut tx = pool.begin().await?;
    let id = upsert_in(&mut tx, github_id, login, role, pair, authority).await?;
    tx.commit().await?;
    Ok(id)
}

/// [`upsert`] inside the caller's transaction so sign-in can check the
/// locked `auth_version` before committing.
///
/// # Errors
///
/// Returns an error if the insert fails.
pub async fn upsert_in(
    conn: &mut PgConnection,
    github_id: i64,
    login: &str,
    role: Role,
    pair: &SealedPair,
    authority: Option<&str>,
) -> Result<i64> {
    let new_version = bump_github_auth_version(&mut *conn, github_id).await?;
    let id = sqlx::query_scalar(
        "INSERT INTO users (github_id, login, role, role_checked_at, last_ok_check_at, \
             access_token_enc, access_token_expires_at, refresh_token_enc, \
             refresh_token_expires_at, last_login_at, auth_version, role_authority) \
         VALUES ($1, $2, $3, now(), now(), $4, $5, $6, $7, now(), $9, $8) \
         ON CONFLICT (github_id) DO UPDATE SET \
             login = EXCLUDED.login, \
             role = EXCLUDED.role, \
             role_checked_at = now(), \
             last_ok_check_at = now(), \
             access_token_enc = EXCLUDED.access_token_enc, \
             access_token_expires_at = EXCLUDED.access_token_expires_at, \
             refresh_token_enc = EXCLUDED.refresh_token_enc, \
             refresh_token_expires_at = EXCLUDED.refresh_token_expires_at, \
             last_login_at = now(), \
             auth_version = EXCLUDED.auth_version, \
             role_authority = EXCLUDED.role_authority, \
             attempted_authority = NULL, \
             attempted_at = NULL \
         RETURNING id",
    )
    .bind(github_id)
    .bind(login)
    .bind(role.as_str())
    .bind(&pair.access_token_enc)
    .bind(pair.access_expires_at)
    .bind(&pair.refresh_token_enc)
    .bind(pair.refresh_expires_at)
    .bind(authority)
    .bind(new_version)
    .fetch_one(conn)
    .await?;
    Ok(id)
}

const USER_COLUMNS: &str = "SELECT id, github_id, login, role, role_checked_at, last_ok_check_at, \
     access_token_enc, access_token_expires_at, refresh_token_enc, \
     refresh_token_expires_at, auth_version, role_authority, \
     attempted_authority, attempted_at \
     FROM users WHERE id = $1";

/// The user with this id, if any.
///
/// # Errors
///
/// Returns an error if the query fails.
pub async fn get(pool: &PgPool, id: i64) -> Result<Option<UserRow>> {
    let row = sqlx::query_as(USER_COLUMNS)
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row)
}

/// The user with this id, locked for the rest of the transaction (`FOR
/// UPDATE`). Two role checks of one user cannot interleave on the rows.
///
/// # Errors
///
/// Returns an error if the query fails.
pub async fn get_locked(conn: &mut PgConnection, id: i64) -> Result<Option<UserRow>> {
    let row = sqlx::query_as(
        "SELECT id, github_id, login, role, role_checked_at, last_ok_check_at, \
             access_token_enc, access_token_expires_at, refresh_token_enc, \
             refresh_token_expires_at, auth_version, role_authority, \
             attempted_authority, attempted_at \
         FROM users WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(conn)
    .await?;
    Ok(row)
}

/// The current decision version for `github_id` (0 if none has been recorded).
///
/// # Errors
///
/// Returns an error if the query fails.
pub async fn github_auth_version(pool: &PgPool, github_id: i64) -> Result<i64> {
    let version = sqlx::query_scalar(
        "SELECT COALESCE((SELECT auth_version FROM github_auth_versions WHERE github_id = $1), 0)",
    )
    .bind(github_id)
    .fetch_one(pool)
    .await?;
    Ok(version)
}

/// [`github_auth_version`] inside the caller's transaction.
///
/// # Errors
///
/// Returns an error if the query fails.
pub async fn github_auth_version_in(conn: &mut PgConnection, github_id: i64) -> Result<i64> {
    let version = sqlx::query_scalar(
        "SELECT COALESCE((SELECT auth_version FROM github_auth_versions WHERE github_id = $1), 0)",
    )
    .bind(github_id)
    .fetch_one(conn)
    .await?;
    Ok(version)
}

/// Increments the decision version for `github_id`, creating the tracking row
/// if none exists yet, and returns the new version.
///
/// # Errors
///
/// Returns an error if the query fails.
pub async fn bump_github_auth_version(conn: &mut PgConnection, github_id: i64) -> Result<i64> {
    let version = sqlx::query_scalar(
        "INSERT INTO github_auth_versions (github_id, auth_version) VALUES ($1, 1) \
         ON CONFLICT (github_id) DO UPDATE SET auth_version = github_auth_versions.auth_version + 1 \
         RETURNING auth_version",
    )
    .bind(github_id)
    .fetch_one(conn)
    .await?;
    Ok(version)
}

async fn sync_github_auth_version(
    conn: &mut PgConnection,
    github_id: i64,
    version: i64,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO github_auth_versions (github_id, auth_version) VALUES ($1, $2) \
         ON CONFLICT (github_id) DO UPDATE SET \
             auth_version = GREATEST(github_auth_versions.auth_version + 1, EXCLUDED.auth_version)",
    )
    .bind(github_id)
    .bind(version)
    .execute(conn)
    .await?;
    Ok(())
}

/// The user with this `github_id`, locked for the rest of the transaction.
///
/// # Errors
///
/// Returns an error if the query fails.
pub async fn get_locked_by_github_id(
    conn: &mut PgConnection,
    github_id: i64,
) -> Result<Option<UserRow>> {
    let row = sqlx::query_as(
        "SELECT id, github_id, login, role, role_checked_at, last_ok_check_at, \
             access_token_enc, access_token_expires_at, refresh_token_enc, \
             refresh_token_expires_at, auth_version, role_authority, \
             attempted_authority, attempted_at \
         FROM users WHERE github_id = $1 FOR UPDATE",
    )
    .bind(github_id)
    .fetch_optional(conn)
    .await?;
    Ok(row)
}

/// Records a role confirmed by a successful GitHub check.
///
/// # Errors
///
/// Returns an error if the update fails.
pub async fn set_role(conn: &mut PgConnection, id: i64, role: Role, authority: &str) -> Result<()> {
    let (github_id, version): (i64, i64) = sqlx::query_as(
        "UPDATE users SET role = $2, role_checked_at = now(), last_ok_check_at = now(), \
             auth_version = auth_version + 1, role_authority = $3, \
             attempted_authority = NULL, attempted_at = NULL \
         WHERE id = $1 RETURNING github_id, auth_version",
    )
    .bind(id)
    .bind(role.as_str())
    .bind(authority)
    .fetch_one(&mut *conn)
    .await?;
    sync_github_auth_version(conn, github_id, version).await?;
    Ok(())
}

/// Bumps `auth_version` and clears any lingering sessions for a user whose
/// role is already `none`, so any older in-flight check is discarded.
///
/// # Errors
///
/// Returns an error if any statement fails.
pub async fn bump_auth_version_and_clear_sessions(conn: &mut PgConnection, id: i64) -> Result<()> {
    let (github_id, version): (i64, i64) = sqlx::query_as(
        "UPDATE users SET role_checked_at = now(), auth_version = auth_version + 1 \
         WHERE id = $1 RETURNING github_id, auth_version",
    )
    .bind(id)
    .fetch_one(&mut *conn)
    .await?;
    sync_github_auth_version(&mut *conn, github_id, version).await?;
    sqlx::query("DELETE FROM sessions WHERE user_id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Stores a refreshed token pair. GitHub refresh tokens are single-use, so the
/// old pair must be replaced in the same transaction as the refresh.
///
/// # Errors
///
/// Returns an error if the update fails.
pub async fn store_tokens(conn: &mut PgConnection, id: i64, pair: &SealedPair) -> Result<()> {
    sqlx::query(
        "UPDATE users SET access_token_enc = $2, access_token_expires_at = $3, \
             refresh_token_enc = $4, refresh_token_expires_at = $5 \
         WHERE id = $1",
    )
    .bind(id)
    .bind(&pair.access_token_enc)
    .bind(pair.access_expires_at)
    .bind(&pair.refresh_token_enc)
    .bind(pair.refresh_expires_at)
    .execute(conn)
    .await?;
    Ok(())
}

/// Sets when the role was last checked. A check that could not reach GitHub
/// uses this to wait before it retries.
///
/// # Errors
///
/// Returns an error if the update fails.
pub async fn set_checked_at(conn: &mut PgConnection, id: i64, at: DateTime<Utc>) -> Result<()> {
    sqlx::query("UPDATE users SET role_checked_at = $2 WHERE id = $1")
        .bind(id)
        .bind(at)
        .execute(conn)
        .await?;
    Ok(())
}

/// Records when an unconfirmed `authority` was last attempted during an outage
/// so subsequent requests honor the retry backoff without confirming access.
///
/// # Errors
///
/// Returns an error if the update fails.
pub async fn set_attempted_authority(
    conn: &mut PgConnection,
    id: i64,
    authority: &str,
    at: DateTime<Utc>,
) -> Result<()> {
    sqlx::query("UPDATE users SET attempted_authority = $2, attempted_at = $3 WHERE id = $1")
        .bind(id)
        .bind(authority)
        .bind(at)
        .execute(conn)
        .await?;
    Ok(())
}

/// Takes away a user's access. In one transaction: the role becomes `none`,
/// the check time is now, the user's sessions are deleted, and `audit_action`
/// is written with the actor `github:<login>`.
///
/// # Errors
///
/// Returns an error if the user does not exist or any statement fails. Nothing
/// changes in that case.
pub async fn lose_access(pool: &PgPool, id: i64, audit_action: &str, reason: &str) -> Result<()> {
    let mut tx = pool.begin().await?;
    lose_access_in(&mut tx, id, audit_action, reason).await?;
    tx.commit().await?;
    Ok(())
}

/// [`lose_access`] inside the caller's transaction, so a role check can lock
/// the user row and take away access in one commit.
///
/// # Errors
///
/// Returns an error if the user does not exist or any statement fails.
pub async fn lose_access_in(
    conn: &mut PgConnection,
    id: i64,
    audit_action: &str,
    reason: &str,
) -> Result<()> {
    let (login, github_id, version): (String, i64, i64) = sqlx::query_as(
        "UPDATE users SET role = 'none', role_checked_at = now(), auth_version = auth_version + 1, \
             attempted_authority = NULL, attempted_at = NULL \
         WHERE id = $1 RETURNING login, github_id, auth_version",
    )
    .bind(id)
    .fetch_one(&mut *conn)
    .await?;
    sync_github_auth_version(&mut *conn, github_id, version).await?;
    sqlx::query("DELETE FROM sessions WHERE user_id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    audit::record(
        &mut *conn,
        &format!("github:{login}"),
        audit_action,
        &login,
        json!({ "reason": reason }),
    )
    .await?;
    Ok(())
}
