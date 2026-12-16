//! Database model for repositories and virtual-repo membership.

use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use curator_core::api::{RemoteSettings, RepoKind, VirtualSettings};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgExecutor, PgPool, Postgres, Transaction};

/// Upstream index used by a remote repo unless its settings say otherwise.
pub const DEFAULT_UPSTREAM_INDEX_URL: &str = "https://index.crates.io/";
/// How long a fetched upstream crate index stays fresh, in seconds.
pub const DEFAULT_METADATA_TTL_SECS: u64 = 600;
/// How long an upstream "not found" answer is trusted, in seconds.
pub const DEFAULT_NEGATIVE_TTL_SECS: u64 = 300;

/// A repository as stored in the `repositories` table.
#[derive(Debug, Clone, PartialEq)]
pub struct RepoRow {
    pub id: i64,
    pub name: String,
    pub kind: RepoKind,
    pub settings: Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, FromRow)]
struct RawRepo {
    id: i64,
    name: String,
    kind: String,
    settings: Value,
    created_at: DateTime<Utc>,
}

impl TryFrom<RawRepo> for RepoRow {
    type Error = anyhow::Error;

    fn try_from(raw: RawRepo) -> Result<Self> {
        Ok(Self {
            id: raw.id,
            name: raw.name,
            kind: parse_kind(&raw.kind)?,
            settings: raw.settings,
            created_at: raw.created_at,
        })
    }
}

/// Settings for a remote repo with every missing key filled from the spec defaults.
#[derive(Deserialize)]
struct PartialRemote {
    #[serde(default = "default_upstream_index_url")]
    upstream_index_url: String,
    #[serde(default = "default_metadata_ttl")]
    metadata_ttl_secs: u64,
    #[serde(default = "default_negative_ttl")]
    negative_ttl_secs: u64,
    #[serde(default = "default_mirror_yanks")]
    mirror_upstream_yanks: bool,
}

fn default_upstream_index_url() -> String {
    DEFAULT_UPSTREAM_INDEX_URL.to_owned()
}

fn default_metadata_ttl() -> u64 {
    DEFAULT_METADATA_TTL_SECS
}

fn default_negative_ttl() -> u64 {
    DEFAULT_NEGATIVE_TTL_SECS
}

fn default_mirror_yanks() -> bool {
    true
}

/// The settings a new remote repo is created with.
#[must_use]
pub fn default_remote_settings() -> RemoteSettings {
    RemoteSettings {
        upstream_index_url: DEFAULT_UPSTREAM_INDEX_URL.to_owned(),
        metadata_ttl_secs: DEFAULT_METADATA_TTL_SECS,
        negative_ttl_secs: DEFAULT_NEGATIVE_TTL_SECS,
        mirror_upstream_yanks: true,
    }
}

impl RepoRow {
    /// The remote settings of this repo. Missing keys take the spec defaults;
    /// unparseable settings fall back to the defaults with a warning.
    #[must_use]
    pub fn remote_settings(&self) -> RemoteSettings {
        match serde_json::from_value::<PartialRemote>(self.settings.clone()) {
            Ok(partial) => RemoteSettings {
                upstream_index_url: partial.upstream_index_url,
                metadata_ttl_secs: partial.metadata_ttl_secs,
                negative_ttl_secs: partial.negative_ttl_secs,
                mirror_upstream_yanks: partial.mirror_upstream_yanks,
            },
            Err(err) => {
                tracing::warn!(repo = %self.name, error = %err, "invalid remote settings, using defaults");
                default_remote_settings()
            }
        }
    }

    /// The virtual settings of this repo.
    #[must_use]
    pub fn virtual_settings(&self) -> VirtualSettings {
        VirtualSettings {
            default_publish_target: self
                .settings
                .get("default_publish_target")
                .and_then(Value::as_str)
                .map(str::to_owned),
        }
    }
}

/// The database text for a repo kind.
#[must_use]
pub fn kind_str(kind: RepoKind) -> &'static str {
    match kind {
        RepoKind::Remote => "remote",
        RepoKind::Local => "local",
        RepoKind::Virtual => "virtual",
    }
}

fn parse_kind(text: &str) -> Result<RepoKind> {
    match text {
        "remote" => Ok(RepoKind::Remote),
        "local" => Ok(RepoKind::Local),
        "virtual" => Ok(RepoKind::Virtual),
        other => bail!("unknown repo kind in database: {other}"),
    }
}

/// Look up a repo by name.
///
/// # Errors
///
/// Returns an error if the query fails or a stored kind is unknown.
pub async fn get_repo(pool: &PgPool, name: &str) -> Result<Option<RepoRow>> {
    sqlx::query_as::<_, RawRepo>(
        "SELECT id, name, kind, settings, created_at FROM repositories WHERE name = $1",
    )
    .bind(name)
    .fetch_optional(pool)
    .await?
    .map(RepoRow::try_from)
    .transpose()
}

/// Insert a new repo and return it.
///
/// # Errors
///
/// Returns an error if the insert fails, for example on a duplicate name.
pub async fn create_repo(
    pool: &PgPool,
    name: &str,
    kind: RepoKind,
    settings: Value,
) -> Result<RepoRow> {
    let raw = sqlx::query_as::<_, RawRepo>(
        "INSERT INTO repositories (name, kind, settings) VALUES ($1, $2, $3) \
         RETURNING id, name, kind, settings, created_at",
    )
    .bind(name)
    .bind(kind_str(kind))
    .bind(settings)
    .fetch_one(pool)
    .await?;
    RepoRow::try_from(raw)
}

/// Replace the ordered member list of a virtual repo. Members get positions
/// `0..n` in the order given, all in one transaction.
///
/// # Errors
///
/// Returns an error if any statement fails. The previous list is kept then.
pub async fn set_members(pool: &PgPool, virtual_id: i64, member_ids: &[i64]) -> Result<()> {
    let mut tx = pool.begin().await?;
    set_members_tx(&mut tx, virtual_id, member_ids).await?;
    tx.commit().await?;
    Ok(())
}

/// [`set_members`] inside a caller's transaction.
///
/// # Errors
///
/// Returns an error if any statement fails.
pub async fn set_members_tx(
    tx: &mut Transaction<'_, Postgres>,
    virtual_id: i64,
    member_ids: &[i64],
) -> Result<()> {
    sqlx::query("DELETE FROM virtual_members WHERE virtual_id = $1")
        .bind(virtual_id)
        .execute(&mut **tx)
        .await?;
    for (position, member_id) in member_ids.iter().enumerate() {
        sqlx::query(
            "INSERT INTO virtual_members (virtual_id, member_id, position) VALUES ($1, $2, $3)",
        )
        .bind(virtual_id)
        .bind(member_id)
        .bind(i32::try_from(position)?)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// Every repo, ordered by name.
///
/// # Errors
///
/// Returns an error if the query fails or a stored kind is unknown.
pub async fn list_repos(pool: &PgPool) -> Result<Vec<RepoRow>> {
    sqlx::query_as::<_, RawRepo>(
        "SELECT id, name, kind, settings, created_at FROM repositories ORDER BY name",
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(RepoRow::try_from)
    .collect()
}

/// The members of a virtual repo, in precedence order.
///
/// # Errors
///
/// Returns an error if the query fails or a stored kind is unknown.
pub async fn members(pool: &PgPool, virtual_id: i64) -> Result<Vec<RepoRow>> {
    sqlx::query_as::<_, RawRepo>(
        "SELECT r.id, r.name, r.kind, r.settings, r.created_at \
         FROM virtual_members vm JOIN repositories r ON r.id = vm.member_id \
         WHERE vm.virtual_id = $1 ORDER BY vm.position",
    )
    .bind(virtual_id)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(RepoRow::try_from)
    .collect()
}

/// Replace the settings JSON of a repo.
///
/// # Errors
///
/// Returns an error if the update fails or no repo has this id.
pub async fn update_settings(
    executor: impl PgExecutor<'_>,
    id: i64,
    settings: Value,
) -> Result<()> {
    let result =
        sqlx::query("UPDATE repositories SET settings = $2, updated_at = now() WHERE id = $1")
            .bind(id)
            .bind(settings)
            .execute(executor)
            .await?;
    if result.rows_affected() == 0 {
        bail!("repo {id} not found");
    }
    Ok(())
}

/// Settings JSON for a virtual repo with the given default publish target.
#[must_use]
pub fn virtual_settings_json(default_publish_target: Option<&str>) -> Value {
    json!({ "default_publish_target": default_publish_target })
}
