//! Local (private) repos: publish, yank, and serve crates stored on this server.

use std::io;

use anyhow::Result;
use bytes::Bytes;
use curator_core::{
    index,
    name::CrateName,
    precedence::{Decision, decide},
    publish::{PublishRequest, to_index_line, version_key},
};
use futures::StreamExt;
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};

use super::{
    Download, IndexAnswer, member_index, member_state,
    model::{self, RepoRow},
};
use crate::{audit, blob, curation::graph, error::AppError, state::AppState};

/// Dependency kinds cargo may send in publish metadata.
const DEP_KINDS: [&str; 3] = ["normal", "dev", "build"];

/// Index lines for one crate, with the effective `yanked` value applied.
///
/// # Errors
///
/// Returns an error if a database query fails.
pub async fn index(pool: &PgPool, repo: &RepoRow, name_lower: &str) -> Result<IndexAnswer> {
    let crate_id: Option<i64> =
        sqlx::query_scalar("SELECT id FROM crates WHERE repo_id = $1 AND name_lower = $2")
            .bind(repo.id)
            .bind(name_lower)
            .fetch_optional(pool)
            .await?;
    let Some(crate_id) = crate_id else {
        return Ok(IndexAnswer::NotFound);
    };
    let rows: Vec<(Value, bool)> = sqlx::query_as(
        "SELECT index_line, COALESCE(yank_override, upstream_yanked) \
         FROM crate_versions WHERE crate_id = $1 ORDER BY id",
    )
    .bind(crate_id)
    .fetch_all(pool)
    .await?;
    let lines = rows
        .into_iter()
        .map(|(mut raw, yanked)| {
            index::set_yanked(&mut raw, yanked);
            raw
        })
        .collect();
    Ok(IndexAnswer::Found {
        lines,
        stale: false,
    })
}

/// Publish one `.crate` into a local repo.
///
/// Checks run in this order: crate name, version, dependency kinds, name
/// conflict, duplicate version. Then the blob is stored, and the crate row,
/// version row, blob record and audit entry are written in one transaction.
///
/// # Errors
///
/// `BadRequest` (400) for invalid metadata, `Conflict` (409) for a name or
/// version that already exists, `Internal` for storage failures.
pub async fn publish(
    state: &AppState,
    repo: &RepoRow,
    actor: &str,
    req: PublishRequest,
) -> Result<Vec<String>, AppError> {
    let PublishRequest { meta, crate_bytes } = req;
    let name = CrateName::parse(&meta.name)
        .map_err(|err| AppError::BadRequest(format!("invalid crate name: {err}")))?;
    let version = semver::Version::parse(&meta.vers)
        .map_err(|err| AppError::BadRequest(format!("invalid version {:?}: {err}", meta.vers)))?;
    if let Some(dep) = meta
        .deps
        .iter()
        .find(|dep| !DEP_KINDS.contains(&dep.kind.as_str()))
    {
        return Err(AppError::BadRequest(format!(
            "unknown kind {:?} for dependency {:?}",
            dep.kind, dep.name
        )));
    }

    let key = version_key(&version);
    check_available(&state.pool, repo.id, &name, &meta.vers, &key).await?;
    let warnings = precedence_check(state, repo, &name).await?;

    let stream = futures::stream::once(async move { Ok::<Bytes, io::Error>(crate_bytes) });
    let stored = state
        .blobs
        .put_stream(stream.boxed(), None)
        .await
        .map_err(|err| AppError::Internal(err.into()))?;
    let line = to_index_line(&meta, &stored.sha256);

    let mut tx = state.pool.begin().await.map_err(internal)?;
    let crate_id = upsert_crate(&mut tx, repo.id, &name).await?;
    let inserted: Option<i64> = sqlx::query_scalar(
        "INSERT INTO crate_versions \
         (crate_id, version, version_key, index_line, cksum, upstream_yanked, \
          yank_override, blob_sha256, published_at) \
         VALUES ($1, $2, $3, $4, $5, false, NULL, $5, now()) \
         ON CONFLICT (crate_id, version_key) DO NOTHING RETURNING id",
    )
    .bind(crate_id)
    .bind(&meta.vers)
    .bind(&key)
    .bind(&line)
    .bind(&stored.sha256)
    .fetch_optional(&mut *tx)
    .await
    .map_err(internal)?;
    let Some(version_id) = inserted else {
        return Err(duplicate_version(&name, &meta.vers));
    };
    graph::write_edges(&mut tx, version_id, &line)
        .await
        .map_err(internal)?;
    blob::record(&mut *tx, &stored).await.map_err(internal)?;
    audit::record(
        &mut *tx,
        actor,
        "crate.publish",
        &format!("{}/{}/{}", repo.name, name.lower(), meta.vers),
        json!({ "sha256": stored.sha256, "size": stored.size }),
    )
    .await
    .map_err(internal)?;
    tx.commit().await.map_err(internal)?;

    Ok(warnings)
}

/// Checks a publish against every virtual repo that contains `repo`.
///
/// Members ranked above `repo` decide the name with the same walk a read
/// uses. An owner refuses the publish. A member that cannot be checked fails
/// the publish closed. Members ranked below only produce a warning, because
/// this publish will shadow them.
async fn precedence_check(
    state: &AppState,
    repo: &RepoRow,
    name: &CrateName,
) -> Result<Vec<String>, AppError> {
    let lower = name.lower();
    let virtuals: Vec<(i64, String)> = sqlx::query_as(
        "SELECT v.id, v.name FROM virtual_members vm JOIN repositories v ON v.id = vm.virtual_id \
         WHERE vm.member_id = $1 ORDER BY v.name",
    )
    .bind(repo.id)
    .fetch_all(&state.pool)
    .await
    .map_err(internal)?;

    let mut warnings = Vec::new();
    for (virtual_id, virtual_name) in virtuals {
        let members = model::members(&state.pool, virtual_id)
            .await
            .map_err(internal)?;
        let Some(position) = members.iter().position(|member| member.id == repo.id) else {
            continue;
        };
        for member in &members[..position] {
            let answer = member_index(state, member, &lower)
                .await
                .map_err(internal)?;
            match decide(member_state(&answer)) {
                Decision::Own => {
                    return Err(AppError::Conflict(format!(
                        "\"{}\" is owned by higher-precedence repository \"{}\" in virtual \"{virtual_name}\"",
                        name.as_str(),
                        member.name
                    )));
                }
                Decision::FailClosed => {
                    return Err(AppError::Unavailable(format!(
                        "cannot verify name ownership: upstream \"{}\" unavailable",
                        member.name
                    )));
                }
                Decision::Skip => {}
            }
        }
        for member in members.iter().skip(position + 1) {
            let answer = member_index(state, member, &lower)
                .await
                .map_err(internal)?;
            if decide(member_state(&answer)) == Decision::Own {
                warnings.push(format!(
                    "\"{}\" also exists in \"{}\"; this publish shadows it in virtual \"{virtual_name}\"",
                    name.as_str(),
                    member.name
                ));
            }
        }
    }
    Ok(warnings)
}

/// Rejects a publish whose normalized name belongs to another crate, or whose
/// version (build metadata ignored) already exists.
async fn check_available(
    pool: &PgPool,
    repo_id: i64,
    name: &CrateName,
    vers: &str,
    key: &str,
) -> Result<(), AppError> {
    let existing: Option<(String, String)> = sqlx::query_as(
        "SELECT name, name_lower FROM crates WHERE repo_id = $1 AND normalized_name = $2",
    )
    .bind(repo_id)
    .bind(name.normalized())
    .fetch_optional(pool)
    .await
    .map_err(internal)?;
    if let Some((existing_name, existing_lower)) = existing {
        if existing_lower != name.lower() {
            return Err(AppError::Conflict(conflict_message(&existing_name)));
        }
        let taken: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM crate_versions cv JOIN crates c ON c.id = cv.crate_id \
             WHERE c.repo_id = $1 AND c.name_lower = $2 AND cv.version_key = $3)",
        )
        .bind(repo_id)
        .bind(name.lower())
        .bind(key)
        .fetch_one(pool)
        .await
        .map_err(internal)?;
        if taken {
            return Err(duplicate_version(name, vers));
        }
    }
    Ok(())
}

/// Returns the id of the crate row for `name`, creating it when new. A
/// concurrent publish that created a crate with another spelling of the same
/// normalized name is reported as a conflict.
async fn upsert_crate(
    tx: &mut Transaction<'_, Postgres>,
    repo_id: i64,
    name: &CrateName,
) -> Result<i64, AppError> {
    let inserted: Option<i64> = sqlx::query_scalar(
        "INSERT INTO crates (repo_id, name, name_lower, normalized_name) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (repo_id, normalized_name) DO NOTHING RETURNING id",
    )
    .bind(repo_id)
    .bind(name.as_str())
    .bind(name.lower())
    .bind(name.normalized())
    .fetch_optional(&mut **tx)
    .await
    .map_err(internal)?;
    if let Some(id) = inserted {
        return Ok(id);
    }
    let (id, existing_name, existing_lower): (i64, String, String) = sqlx::query_as(
        "SELECT id, name, name_lower FROM crates WHERE repo_id = $1 AND normalized_name = $2",
    )
    .bind(repo_id)
    .bind(name.normalized())
    .fetch_one(&mut **tx)
    .await
    .map_err(internal)?;
    if existing_lower != name.lower() {
        return Err(AppError::Conflict(conflict_message(&existing_name)));
    }
    Ok(id)
}

fn conflict_message(existing: &str) -> String {
    format!("crate name conflicts with existing \"{existing}\"")
}

fn duplicate_version(name: &CrateName, vers: &str) -> AppError {
    AppError::Conflict(format!(
        "crate version {}@{vers} already exists",
        name.as_str()
    ))
}

fn internal(err: impl Into<anyhow::Error>) -> AppError {
    AppError::Internal(err.into())
}

/// Set the yank state of one version of a local crate. Returns `false` when
/// the version does not exist.
///
/// # Errors
///
/// Returns an error if the update or the audit insert fails.
pub async fn set_yanked(
    pool: &PgPool,
    repo: &RepoRow,
    name_lower: &str,
    vers: &str,
    yanked: bool,
    actor: &str,
) -> Result<bool> {
    let Ok(version) = semver::Version::parse(vers) else {
        return Ok(false);
    };
    let key = version_key(&version);
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        "UPDATE crate_versions cv SET upstream_yanked = $4 FROM crates c \
         WHERE cv.crate_id = c.id AND c.repo_id = $1 AND c.name_lower = $2 AND cv.version_key = $3",
    )
    .bind(repo.id)
    .bind(name_lower)
    .bind(&key)
    .bind(yanked)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if updated == 0 {
        return Ok(false);
    }
    let action = if yanked { "crate.yank" } else { "crate.unyank" };
    audit::record(
        &mut *tx,
        actor,
        action,
        &format!("{}/{name_lower}/{vers}", repo.name),
        json!({}),
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Deletes one version of a local crate. The crate row stays, so a crate left
/// with no versions is a tombstone that still owns its name. Blobs are kept.
/// Returns `false` when the version does not exist.
///
/// # Errors
///
/// Returns an error if the delete or the audit insert fails.
pub async fn delete_version(
    pool: &PgPool,
    repo: &RepoRow,
    name_lower: &str,
    vers: &str,
    actor: &str,
) -> Result<bool> {
    let Ok(version) = semver::Version::parse(vers) else {
        return Ok(false);
    };
    let key = version_key(&version);
    let mut tx = pool.begin().await?;
    let deleted = sqlx::query(
        "DELETE FROM crate_versions cv USING crates c \
         WHERE cv.crate_id = c.id AND c.repo_id = $1 AND c.name_lower = $2 AND cv.version_key = $3",
    )
    .bind(repo.id)
    .bind(name_lower)
    .bind(&key)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if deleted == 0 {
        return Ok(false);
    }
    audit::record(
        &mut *tx,
        actor,
        "crate.delete_version",
        &format!("{}/{name_lower}/{vers}", repo.name),
        json!({}),
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Releases a name from a local repo: deletes its crate row and every version
/// under it, so lower members may own the name again. Blobs are kept.
/// Returns `false` when the repo holds no such crate.
///
/// # Errors
///
/// Returns an error if the delete or the audit insert fails.
pub async fn release_name(
    pool: &PgPool,
    repo: &RepoRow,
    name_lower: &str,
    actor: &str,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let deleted = sqlx::query("DELETE FROM crates WHERE repo_id = $1 AND name_lower = $2")
        .bind(repo.id)
        .bind(name_lower)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if deleted == 0 {
        return Ok(false);
    }
    audit::record(
        &mut *tx,
        actor,
        "crate.release_name",
        &format!("{}/{name_lower}", repo.name),
        json!({}),
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Resolve a download to the blob holding its `.crate` and count it.
///
/// # Errors
///
/// Returns an error if a database query fails.
pub async fn download(
    pool: &PgPool,
    repo: &RepoRow,
    name_lower: &str,
    vers: &str,
) -> Result<Download> {
    let Ok(version) = semver::Version::parse(vers) else {
        return Ok(Download::NotFound);
    };
    let key = version_key(&version);
    let row: Option<(i64, Option<String>)> = sqlx::query_as(
        "SELECT cv.id, cv.blob_sha256 FROM crate_versions cv JOIN crates c ON c.id = cv.crate_id \
         WHERE c.repo_id = $1 AND c.name_lower = $2 AND cv.version_key = $3",
    )
    .bind(repo.id)
    .bind(name_lower)
    .bind(&key)
    .fetch_optional(pool)
    .await?;
    let Some((version_id, Some(sha256))) = row else {
        return Ok(Download::NotFound);
    };
    record_download(pool, version_id).await?;
    Ok(Download::Blob { sha256 })
}

/// Counts one download of a version for today.
///
/// # Errors
///
/// Returns an error if the upsert fails.
pub async fn record_download(pool: &PgPool, version_id: i64) -> Result<()> {
    sqlx::query(
        "INSERT INTO download_counts (version_id, day, count) VALUES ($1, CURRENT_DATE, 1) \
         ON CONFLICT (version_id, day) DO UPDATE SET count = download_counts.count + 1",
    )
    .bind(version_id)
    .execute(pool)
    .await?;
    Ok(())
}
