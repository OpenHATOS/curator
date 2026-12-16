//! API tokens. The secret is shown once at creation; only its SHA-256 is
//! stored.

use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use curator_core::{api::TokenInfo, scope::Scope};
use rand::distr::{Alphanumeric, SampleString};
use sqlx::{FromRow, PgPool};

use super::{Principal, sha256_hex};

const TOKEN_PREFIX: &str = "cur_";
const TOKEN_BODY_LEN: usize = 40;

#[derive(Debug, FromRow)]
struct TokenRow {
    id: i64,
    name: String,
    scopes: Vec<String>,
    created_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
    expires_at: Option<DateTime<Utc>>,
}

impl TryFrom<TokenRow> for TokenInfo {
    type Error = anyhow::Error;

    fn try_from(row: TokenRow) -> Result<Self> {
        Ok(Self {
            id: row.id,
            name: row.name,
            scopes: parse_scopes(&row.scopes)?,
            created_at: row.created_at,
            last_used_at: row.last_used_at,
            expires_at: row.expires_at,
        })
    }
}

/// Create a token and return its metadata with the secret. The secret is not
/// recoverable later.
///
/// # Errors
///
/// Returns an error if the insert fails.
pub async fn create(
    pool: &PgPool,
    name: &str,
    scopes: &[Scope],
    expires_at: Option<DateTime<Utc>>,
) -> Result<(TokenInfo, String)> {
    let body = Alphanumeric.sample_string(&mut rand::rng(), TOKEN_BODY_LEN);
    let token = format!("{TOKEN_PREFIX}{body}");
    let scope_names: Vec<String> = scopes.iter().map(|s| scope_name(*s).to_owned()).collect();

    let (id, created_at): (i64, DateTime<Utc>) = sqlx::query_as(
        "INSERT INTO api_tokens (name, token_hash, scopes, expires_at) \
         VALUES ($1, $2, $3, $4) RETURNING id, created_at",
    )
    .bind(name)
    .bind(sha256_hex(&token))
    .bind(&scope_names)
    .bind(expires_at)
    .fetch_one(pool)
    .await?;

    let info = TokenInfo {
        id,
        name: name.to_owned(),
        scopes: scopes.to_vec(),
        created_at,
        last_used_at: None,
        expires_at,
    };
    Ok((info, token))
}

/// A token that verified: its principal before any capping by the creator's
/// role, and the GitHub user who created it (`None` for tokens made by the
/// password admin, or before GitHub sign-in existed).
#[derive(Debug)]
pub struct Verified {
    pub principal: Principal,
    pub created_by_user_id: Option<i64>,
}

/// Look up a raw token. Returns `None` when the token is unknown, revoked or
/// expired. Records the use, but writes `last_used_at` at most once a minute.
///
/// # Errors
///
/// Returns an error if a query fails or a stored scope name is unknown.
pub async fn verify(pool: &PgPool, raw: &str) -> Result<Option<Verified>> {
    let row: Option<(i64, String, Vec<String>, Option<i64>)> = sqlx::query_as(
        "SELECT id, name, scopes, created_by_user_id FROM api_tokens \
         WHERE token_hash = $1 AND revoked_at IS NULL \
           AND (expires_at IS NULL OR expires_at > now())",
    )
    .bind(sha256_hex(raw))
    .fetch_optional(pool)
    .await?;
    let Some((id, name, scopes, created_by_user_id)) = row else {
        return Ok(None);
    };

    // Best effort: a failed write must not reject an otherwise valid token.
    let touched = sqlx::query(
        "UPDATE api_tokens SET last_used_at = now() \
         WHERE id = $1 AND (last_used_at IS NULL OR last_used_at < now() - interval '1 minute')",
    )
    .bind(id)
    .execute(pool)
    .await;
    if let Err(err) = touched {
        tracing::warn!(token_id = id, error = %err, "could not record token use");
    }

    Ok(Some(Verified {
        principal: Principal::token(&name, parse_scopes(&scopes)?),
        created_by_user_id,
    }))
}

/// List tokens that have not been revoked. Secrets are never included.
///
/// # Errors
///
/// Returns an error if the query fails or a stored scope name is unknown.
pub async fn list(pool: &PgPool) -> Result<Vec<TokenInfo>> {
    let rows: Vec<TokenRow> = sqlx::query_as(
        "SELECT id, name, scopes, created_at, last_used_at, expires_at \
         FROM api_tokens WHERE revoked_at IS NULL ORDER BY id",
    )
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(TokenInfo::try_from).collect()
}

/// Revoke a token. Returns `false` if it does not exist or is already revoked.
///
/// # Errors
///
/// Returns an error if the update fails.
pub async fn revoke(pool: &PgPool, id: i64) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE api_tokens SET revoked_at = now() WHERE id = $1 AND revoked_at IS NULL",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

const fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::Read => "read",
        Scope::Publish => "publish",
        Scope::Admin => "admin",
    }
}

fn parse_scopes(names: &[String]) -> Result<Vec<Scope>> {
    names
        .iter()
        .map(|name| match name.as_str() {
            "read" => Ok(Scope::Read),
            "publish" => Ok(Scope::Publish),
            "admin" => Ok(Scope::Admin),
            other => bail!("unknown scope {other:?} in api_tokens"),
        })
        .collect()
}
