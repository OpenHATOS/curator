//! GitHub accounts: their role, when it was last checked, and their GitHub
//! tokens. The tokens are stored sealed (see `github::crypto`), never in
//! plain text.

use std::fmt;

use anyhow::Result;
use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::{FromRow, PgPool};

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
) -> Result<i64> {
    let id = sqlx::query_scalar(
        "INSERT INTO users (github_id, login, role, role_checked_at, last_ok_check_at, \
             access_token_enc, access_token_expires_at, refresh_token_enc, \
             refresh_token_expires_at, last_login_at) \
         VALUES ($1, $2, $3, now(), now(), $4, $5, $6, $7, now()) \
         ON CONFLICT (github_id) DO UPDATE SET \
             login = EXCLUDED.login, \
             role = EXCLUDED.role, \
             role_checked_at = now(), \
             last_ok_check_at = now(), \
             access_token_enc = EXCLUDED.access_token_enc, \
             access_token_expires_at = EXCLUDED.access_token_expires_at, \
             refresh_token_enc = EXCLUDED.refresh_token_enc, \
             refresh_token_expires_at = EXCLUDED.refresh_token_expires_at, \
             last_login_at = now() \
         RETURNING id",
    )
    .bind(github_id)
    .bind(login)
    .bind(role.as_str())
    .bind(&pair.access_token_enc)
    .bind(pair.access_expires_at)
    .bind(&pair.refresh_token_enc)
    .bind(pair.refresh_expires_at)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

/// The user with this id, if any.
///
/// # Errors
///
/// Returns an error if the query fails.
pub async fn get(pool: &PgPool, id: i64) -> Result<Option<UserRow>> {
    let row = sqlx::query_as(
        "SELECT id, github_id, login, role, role_checked_at, last_ok_check_at, \
             access_token_enc, access_token_expires_at, refresh_token_enc, \
             refresh_token_expires_at \
         FROM users WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// Records a role confirmed by a successful GitHub check.
///
/// # Errors
///
/// Returns an error if the update fails.
pub async fn set_role(pool: &PgPool, id: i64, role: Role) -> Result<()> {
    sqlx::query(
        "UPDATE users SET role = $2, role_checked_at = now(), last_ok_check_at = now() \
         WHERE id = $1",
    )
    .bind(id)
    .bind(role.as_str())
    .execute(pool)
    .await?;
    Ok(())
}

/// Takes away a user's access. In one transaction: the role becomes `none`,
/// the user's sessions are deleted, and `audit_action` is written with the
/// actor `github:<login>`.
///
/// # Errors
///
/// Returns an error if the user does not exist or any statement fails. Nothing
/// changes in that case.
pub async fn lose_access(pool: &PgPool, id: i64, audit_action: &str, reason: &str) -> Result<()> {
    let mut tx = pool.begin().await?;
    let login: String =
        sqlx::query_scalar("UPDATE users SET role = 'none' WHERE id = $1 RETURNING login")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    sqlx::query("DELETE FROM sessions WHERE user_id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    audit::record(
        &mut *tx,
        &format!("github:{login}"),
        audit_action,
        &login,
        json!({ "reason": reason }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}
