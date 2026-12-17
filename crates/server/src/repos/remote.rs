//! Remote (pull-through cache) repos: revalidate crate indexes and fetch
//! `.crate` files from the upstream registry, storing what was fetched.

use std::collections::HashSet;

use anyhow::{Result, anyhow};
use chrono::{DateTime, TimeDelta, Utc};
use curator_core::{
    api::RemoteSettings,
    index::{parse_index_file, set_yanked},
    name::CrateName,
    publish::version_key,
};
use serde_json::Value;
use sqlx::{FromRow, PgExecutor, PgPool, Postgres, Transaction};
use url::Url;

use super::{
    Download, IndexAnswer, local,
    model::RepoRow,
    upstream::{UpstreamIndex, download_url, is_upstream_body_error},
};
use crate::{
    audit,
    blob::{self, BlobError},
    curation::{dates, engine, graph},
    state::AppState,
};

/// After a failed upstream fetch, no new fetch is attempted for this long.
const ERROR_BACKOFF_SECS: u64 = 30;
/// Message used when a failed fetch left no error text behind.
const UNKNOWN_ERROR: &str = "upstream unavailable";

/// The cache state of one crate's index in one remote repo.
#[derive(Debug, FromRow)]
struct StateRow {
    etag: Option<String>,
    last_modified: Option<String>,
    last_checked_at: DateTime<Utc>,
    status: String,
    last_ok_status: Option<String>,
    last_error: Option<String>,
}

/// Conditional-request validators from an upstream 200, kept for the next request.
#[derive(Debug, Default)]
struct Validators {
    etag: Option<String>,
    last_modified: Option<String>,
}

/// A parsed upstream line that passed validation, ready to store.
struct Stored {
    name: CrateName,
    version: String,
    key: String,
    cksum: String,
    yanked: bool,
    raw: Value,
}

/// A cached version row, as needed to serve or fetch its `.crate`.
#[derive(Debug, FromRow)]
struct VersionRow {
    id: i64,
    name: String,
    version: String,
    cksum: String,
    blob_sha256: Option<String>,
}

/// Index lines for one crate, with the curation policy applied. A version the
/// policy blocks stays listed, with `"yanked": true`. The stored lines are not
/// changed. The verdicts are evaluated after the upstream answer is in, and
/// recorded in the decision log.
///
/// # Errors
///
/// Returns an error if a database query fails or the policy cannot be
/// evaluated or recorded. Upstream failures are answered from the cache or as
/// `Unavailable`, not returned as errors.
pub async fn index(state: &AppState, repo: &RepoRow, name_lower: &str) -> Result<IndexAnswer> {
    let mut answer = index_unfiltered(state, repo, name_lower).await?;
    if let IndexAnswer::Found { lines, .. } = &mut answer {
        let verdicts = engine::evaluate_crate(state, repo, name_lower).await?;
        engine::record_changes(state, repo, name_lower, &verdicts).await?;
        let blocked: HashSet<&str> = verdicts
            .iter()
            .filter(|(_, verdict)| verdict.is_blocked())
            .map(|(version, _)| version.as_str())
            .collect();
        for entry in lines.iter_mut() {
            if entry["vers"]
                .as_str()
                .is_some_and(|vers| blocked.contains(vers))
            {
                set_yanked(entry, true);
            }
        }
    }
    Ok(answer)
}

/// Index lines for one crate, from the cache or refreshed from upstream, with
/// no curation policy applied.
///
/// Fresh cache entries are served without contacting the upstream. Otherwise
/// the upstream is asked, with a conditional request when validators are
/// cached. Concurrent calls for one crate share a single upstream request.
///
/// # Errors
///
/// Returns an error if a database query fails. Upstream failures are answered
/// from the cache or as `Unavailable`, not returned as errors.
async fn index_unfiltered(
    state: &AppState,
    repo: &RepoRow,
    name_lower: &str,
) -> Result<IndexAnswer> {
    let settings = repo.remote_settings();
    let Ok(index_url) = Url::parse(&settings.upstream_index_url) else {
        return Ok(IndexAnswer::Unavailable(
            "invalid upstream index url".into(),
        ));
    };

    let prior = load_state(&state.pool, repo.id, name_lower).await?;
    if prior.as_ref().is_some_and(|st| is_fresh(st, &settings)) {
        return serve_rows(&state.pool, repo, name_lower, false).await;
    }
    state
        .singleflight
        .run(
            (repo.id, name_lower.to_owned()),
            revalidate_locked(state, repo, &settings, &index_url, name_lower),
        )
        .await
}

/// The part of [`index`] that runs under the single-flight lock. The state is
/// read again here, because a request that held the lock before may have
/// refreshed it.
async fn revalidate_locked(
    state: &AppState,
    repo: &RepoRow,
    settings: &RemoteSettings,
    index_url: &Url,
    name_lower: &str,
) -> Result<IndexAnswer> {
    let prior = load_state(&state.pool, repo.id, name_lower).await?;
    if let Some(st) = &prior {
        if is_fresh(st, settings) {
            return serve_rows(&state.pool, repo, name_lower, false).await;
        }
        if st.status == "error" && within(st.last_checked_at, ERROR_BACKOFF_SECS) {
            return answer_after_error(
                state,
                repo,
                name_lower,
                st.last_ok_status.as_deref(),
                st.last_error.as_deref().unwrap_or(UNKNOWN_ERROR),
            )
            .await;
        }
    }
    revalidate(state, repo, index_url, name_lower, prior).await
}

/// Asks the upstream for the crate index and applies the answer to the cache.
async fn revalidate(
    state: &AppState,
    repo: &RepoRow,
    index_url: &Url,
    name_lower: &str,
    prior: Option<StateRow>,
) -> Result<IndexAnswer> {
    let etag = prior.as_ref().and_then(|st| st.etag.clone());
    let last_modified = prior.as_ref().and_then(|st| st.last_modified.clone());
    let fetched = state
        .upstream
        .fetch_index(
            index_url,
            name_lower,
            etag.as_deref(),
            last_modified.as_deref(),
        )
        .await;
    // Stamp after the fetch: a slow or timed-out fetch must not look old, or
    // the error backoff would already be over when the next waiter runs.
    let now = Utc::now();
    match fetched {
        Ok(UpstreamIndex::Modified {
            body,
            etag,
            last_modified,
        }) => {
            let validators = Validators {
                etag,
                last_modified,
            };
            let valid = parse_valid_lines(repo, name_lower, &body);
            // A body with content but no index line is not an answer, such as
            // a captive portal's HTML page. Treat it as an upstream error.
            if valid.is_empty() && !body.trim().is_empty() {
                return fail_fetch(
                    state,
                    repo,
                    name_lower,
                    now,
                    prior.as_ref().and_then(|st| st.last_ok_status.as_deref()),
                    "upstream index has no valid lines",
                )
                .await;
            }
            store_index(state, repo, name_lower, &valid, &validators, now).await
        }
        Ok(UpstreamIndex::NotModified) => {
            record_checked(
                &state.pool,
                repo.id,
                name_lower,
                now,
                "ok",
                etag.as_deref(),
                last_modified.as_deref(),
            )
            .await?;
            // A 304 means no new versions, but cached versions may still lack
            // dates: crates cached before dates existed, or whose lookup failed.
            // Filling them here lets `stale` and `immature` see them.
            Box::pin(dates::ensure_dates(state, repo, name_lower)).await?;
            serve_rows(&state.pool, repo, name_lower, false).await
        }
        Ok(UpstreamIndex::NotFound) => {
            record_checked(
                &state.pool,
                repo.id,
                name_lower,
                now,
                "not_found",
                None,
                None,
            )
            .await?;
            serve_rows(&state.pool, repo, name_lower, false).await
        }
        Err(err) => {
            fail_fetch(
                state,
                repo,
                name_lower,
                now,
                prior.as_ref().and_then(|st| st.last_ok_status.as_deref()),
                &err.to_string(),
            )
            .await
        }
    }
}

/// Records an upstream failure and answers from the cache. The validators and
/// the last good status are left as they were.
async fn fail_fetch(
    state: &AppState,
    repo: &RepoRow,
    name_lower: &str,
    now: DateTime<Utc>,
    last_ok_status: Option<&str>,
    message: &str,
) -> Result<IndexAnswer> {
    tracing::warn!(
        repo = %repo.name,
        crate_name = name_lower,
        error = message,
        "upstream index fetch failed, serving cache"
    );
    record_error(&state.pool, repo.id, name_lower, now, message).await?;
    answer_after_error(state, repo, name_lower, last_ok_status, message).await
}

/// Parses a 200 body into the lines that can be stored, skipping and logging
/// the rest.
fn parse_valid_lines(repo: &RepoRow, name_lower: &str, body: &str) -> Vec<Stored> {
    let (lines, mut skipped) = parse_index_file(body);
    let mut valid = Vec::with_capacity(lines.len());
    for (line, raw) in lines {
        match (
            CrateName::parse(&line.name),
            semver::Version::parse(&line.vers),
        ) {
            (Ok(name), Ok(version)) => valid.push(Stored {
                name,
                version: line.vers.clone(),
                key: version_key(&version),
                cksum: line.cksum,
                yanked: line.yanked,
                raw,
            }),
            _ => skipped += 1,
        }
    }
    if skipped > 0 {
        tracing::warn!(
            repo = %repo.name,
            crate_name = name_lower,
            skipped,
            "skipped malformed lines in upstream index"
        );
    }
    valid
}

/// Stores the valid lines of a 200 body: its versions, then the state as
/// `ok`, in one transaction.
async fn store_index(
    state: &AppState,
    repo: &RepoRow,
    name_lower: &str,
    valid: &[Stored],
    validators: &Validators,
    now: DateTime<Utc>,
) -> Result<IndexAnswer> {
    let settings = repo.remote_settings();
    let mut tx = state.pool.begin().await?;
    if let Some(first) = valid.first()
        && let Some(crate_id) = upsert_crate(&mut tx, repo.id, &first.name, name_lower).await?
    {
        for row in valid {
            // Edges are written for new version rows only. A cached version keeps
            // the index line and edges it was stored with. The startup backfill
            // fills versions that have no edges.
            if let Some(version_id) =
                upsert_version(&mut tx, crate_id, row, settings.mirror_upstream_yanks).await?
            {
                graph::write_edges(&mut tx, version_id, &row.raw).await?;
            }
        }
    }
    record_checked(
        &mut *tx,
        repo.id,
        name_lower,
        now,
        "ok",
        validators.etag.as_deref(),
        validators.last_modified.as_deref(),
    )
    .await?;
    tx.commit().await?;
    // After the commit, so the lookup never runs while the transaction is open.
    // Boxed: the lookup's future is large and would enlarge every index and
    // download future that stores an index.
    Box::pin(dates::ensure_dates(state, repo, name_lower)).await?;
    serve_rows(&state.pool, repo, name_lower, false).await
}

/// Returns the crate row id, creating the row on first sight. `None` when the
/// normalized name is already held under another spelling, which cannot be
/// stored under this request.
async fn upsert_crate(
    tx: &mut Transaction<'_, Postgres>,
    repo_id: i64,
    name: &CrateName,
    name_lower: &str,
) -> Result<Option<i64>> {
    let inserted: Option<i64> = sqlx::query_scalar(
        "INSERT INTO crates (repo_id, name, name_lower, normalized_name) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (repo_id, normalized_name) DO NOTHING RETURNING id",
    )
    .bind(repo_id)
    .bind(name.as_str())
    .bind(name_lower)
    .bind(name.normalized())
    .fetch_optional(&mut **tx)
    .await?;
    if inserted.is_some() {
        return Ok(inserted);
    }
    let (id, existing_lower): (i64, String) = sqlx::query_as(
        "SELECT id, name_lower FROM crates WHERE repo_id = $1 AND normalized_name = $2",
    )
    .bind(repo_id)
    .bind(name.normalized())
    .fetch_one(&mut **tx)
    .await?;
    if existing_lower != name_lower {
        tracing::warn!(
            crate_name = name_lower,
            existing = existing_lower,
            "upstream name conflicts with a cached crate, not stored"
        );
        return Ok(None);
    }
    Ok(Some(id))
}

/// Inserts a version, or on a repeat updates only `upstream_yanked`, and only
/// when mirroring is on. Versions gone upstream are never deleted. Returns the
/// id of a version this call inserted, so its dependency edges can be written in
/// the same transaction. `None` when the version was already cached.
async fn upsert_version(
    tx: &mut Transaction<'_, Postgres>,
    crate_id: i64,
    row: &Stored,
    mirror_yanks: bool,
) -> Result<Option<i64>> {
    // `xmax = 0` holds only for a row this statement inserted. The update branch
    // of the upsert sets it.
    let (version_id, inserted): (i64, bool) = sqlx::query_as(
        "INSERT INTO crate_versions \
         (crate_id, version, version_key, index_line, cksum, upstream_yanked) \
         VALUES ($1, $2, $3, $4, $5, $6) \
         ON CONFLICT (crate_id, version_key) DO UPDATE SET upstream_yanked = \
         CASE WHEN $7 THEN EXCLUDED.upstream_yanked ELSE crate_versions.upstream_yanked END \
         RETURNING id, (xmax = 0) AS inserted",
    )
    .bind(crate_id)
    .bind(&row.version)
    .bind(&row.key)
    .bind(&row.raw)
    .bind(&row.cksum)
    .bind(row.yanked)
    .bind(mirror_yanks)
    .fetch_one(&mut **tx)
    .await?;
    Ok(inserted.then_some(version_id))
}

/// Serves the cached rows of a crate. `NotFound` when the crate has no row.
async fn serve_rows(
    pool: &PgPool,
    repo: &RepoRow,
    name_lower: &str,
    stale: bool,
) -> Result<IndexAnswer> {
    Ok(match local::index(pool, repo, name_lower).await? {
        IndexAnswer::Found { lines, .. } => IndexAnswer::Found { lines, stale },
        other => other,
    })
}

/// The answer after an upstream failure: stale rows when any exist, a trusted
/// cached 404 when that was the last known answer, otherwise unavailable.
async fn answer_after_error(
    state: &AppState,
    repo: &RepoRow,
    name_lower: &str,
    last_ok_status: Option<&str>,
    message: &str,
) -> Result<IndexAnswer> {
    let rows = serve_rows(&state.pool, repo, name_lower, true).await?;
    if let IndexAnswer::Found { lines, .. } = &rows
        && !lines.is_empty()
    {
        return Ok(rows);
    }
    if last_ok_status == Some("not_found") {
        return Ok(IndexAnswer::NotFound);
    }
    let scrubbed = crate::admin::repos::scrub_url_credentials(message);
    Ok(IndexAnswer::Unavailable(format!(
        "upstream index unavailable: {scrubbed}"
    )))
}

/// Whether a cached state can be served without asking the upstream.
fn is_fresh(st: &StateRow, settings: &RemoteSettings) -> bool {
    match st.status.as_str() {
        "ok" => within(st.last_checked_at, settings.metadata_ttl_secs),
        "not_found" => within(st.last_checked_at, settings.negative_ttl_secs),
        _ => false,
    }
}

/// Whether `at` is less than `ttl_secs` in the past.
fn within(at: DateTime<Utc>, ttl_secs: u64) -> bool {
    let ttl = TimeDelta::try_seconds(i64::try_from(ttl_secs).unwrap_or(i64::MAX))
        .unwrap_or(TimeDelta::MAX);
    Utc::now().signed_duration_since(at) < ttl
}

async fn load_state(pool: &PgPool, repo_id: i64, name_lower: &str) -> Result<Option<StateRow>> {
    Ok(sqlx::query_as::<_, StateRow>(
        "SELECT etag, last_modified, last_checked_at, status, last_ok_status, last_error \
         FROM remote_index_state WHERE repo_id = $1 AND name_lower = $2",
    )
    .bind(repo_id)
    .bind(name_lower)
    .fetch_optional(pool)
    .await?)
}

/// Records a completed upstream answer (`ok` or `not_found`) and clears any
/// error. Both statuses also become the last known good answer.
async fn record_checked(
    executor: impl PgExecutor<'_>,
    repo_id: i64,
    name_lower: &str,
    now: DateTime<Utc>,
    status: &str,
    etag: Option<&str>,
    last_modified: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO remote_index_state \
         (repo_id, name_lower, etag, last_modified, last_checked_at, status, last_ok_status, last_error) \
         VALUES ($1, $2, $3, $4, $5, $6, $6, NULL) \
         ON CONFLICT (repo_id, name_lower) DO UPDATE SET \
         etag = EXCLUDED.etag, last_modified = EXCLUDED.last_modified, \
         last_checked_at = EXCLUDED.last_checked_at, status = EXCLUDED.status, \
         last_ok_status = EXCLUDED.last_ok_status, last_error = NULL",
    )
    .bind(repo_id)
    .bind(name_lower)
    .bind(etag)
    .bind(last_modified)
    .bind(now)
    .bind(status)
    .execute(executor)
    .await?;
    Ok(())
}

/// Records a failed fetch. The validators and the last good status stay.
async fn record_error(
    executor: impl PgExecutor<'_>,
    repo_id: i64,
    name_lower: &str,
    now: DateTime<Utc>,
    message: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO remote_index_state (repo_id, name_lower, last_checked_at, status, last_error) \
         VALUES ($1, $2, $3, 'error', $4) \
         ON CONFLICT (repo_id, name_lower) DO UPDATE SET \
         last_checked_at = EXCLUDED.last_checked_at, status = 'error', last_error = EXCLUDED.last_error",
    )
    .bind(repo_id)
    .bind(name_lower)
    .bind(now)
    .bind(message)
    .execute(executor)
    .await?;
    Ok(())
}

/// Resolves a download to a stored blob. The curation policy is checked first,
/// also for a cached blob: a blocked version gets `Blocked` and nothing is
/// fetched. An allowed cached blob is served as is. A missing one is fetched
/// from the upstream, checked against `cksum`, stored, and then served.
///
/// # Errors
///
/// Returns an error if a database query, local storage or the policy fails.
pub async fn download(
    state: &AppState,
    repo: &RepoRow,
    name_lower: &str,
    vers: &str,
) -> Result<Download> {
    let Ok(version) = semver::Version::parse(vers) else {
        return Ok(Download::NotFound);
    };
    let key = version_key(&version);
    if let Some(row) = find_version(&state.pool, repo.id, name_lower, &key).await?
        && let Some(answer) = answer_cached(state, repo, name_lower, &row).await?
    {
        return Ok(answer);
    }
    state
        .singleflight
        .run(
            (repo.id, format!("download/{name_lower}/{key}")),
            download_locked(state, repo, name_lower, &key),
        )
        .await
}

/// The part of [`download`] that runs under the single-flight lock. The version
/// is checked again, because a request that held the lock may have stored it.
async fn download_locked(
    state: &AppState,
    repo: &RepoRow,
    name_lower: &str,
    key: &str,
) -> Result<Download> {
    let row = if let Some(row) = find_version(&state.pool, repo.id, name_lower, key).await? {
        row
    } else {
        // Not cached yet: fill the cache from the index, then look again.
        match index_unfiltered(state, repo, name_lower).await? {
            IndexAnswer::Found { .. } => {}
            IndexAnswer::NotFound => return Ok(Download::NotFound),
            IndexAnswer::Unavailable(message) => return Ok(Download::Unavailable(message)),
        }
        match find_version(&state.pool, repo.id, name_lower, key).await? {
            Some(row) => row,
            None => return Ok(Download::NotFound),
        }
    };
    if let Some(answer) = answer_cached(state, repo, name_lower, &row).await? {
        return Ok(answer);
    }
    fetch_blob(state, repo, &row).await
}

/// The answer for a version that is already cached: `Blocked` when the policy
/// refuses it, its stored blob when the policy allows it and the blob is on
/// disk, and `None` when the blob still has to be fetched.
async fn answer_cached(
    state: &AppState,
    repo: &RepoRow,
    name_lower: &str,
    row: &VersionRow,
) -> Result<Option<Download>> {
    if let Some(blocked) = policy_block(state, repo, name_lower, &row.version).await? {
        return Ok(Some(blocked));
    }
    serve_stored(state, row).await
}

/// `Some(Blocked)` when the policy blocks `version`, `None` when it allows it.
/// The verdict is then recorded in the decision log.
///
/// # Errors
///
/// Returns an error when the policy cannot be evaluated or recorded, or when
/// the version is missing from the policy. Nothing is allowed by default.
async fn policy_block(
    state: &AppState,
    repo: &RepoRow,
    name_lower: &str,
    version: &str,
) -> Result<Option<Download>> {
    let verdict = engine::evaluate(state, repo, name_lower, version)
        .await?
        .ok_or_else(|| anyhow!("{name_lower} {version} is cached but unknown to the policy"))?;
    engine::record_changes(
        state,
        repo,
        name_lower,
        &[(version.to_owned(), verdict.clone())],
    )
    .await?;
    Ok(verdict.is_blocked().then_some(Download::Blocked(verdict)))
}

/// Serves the stored blob of a version, when one is recorded and present.
async fn serve_stored(state: &AppState, row: &VersionRow) -> Result<Option<Download>> {
    let Some(sha256) = row.blob_sha256.as_deref() else {
        return Ok(None);
    };
    if !state.blobs.exists(sha256).await {
        return Ok(None);
    }
    local::record_download(&state.pool, row.id).await?;
    Ok(Some(Download::Blob {
        sha256: sha256.to_owned(),
    }))
}

/// Fetches a `.crate` from the upstream and stores it when its digest matches.
async fn fetch_blob(state: &AppState, repo: &RepoRow, row: &VersionRow) -> Result<Download> {
    let settings = repo.remote_settings();
    let Ok(index_url) = Url::parse(&settings.upstream_index_url) else {
        return Ok(Download::Unavailable("invalid upstream index url".into()));
    };
    let template = match state.upstream.dl_template(&index_url).await {
        Ok(template) => template,
        Err(err) => {
            return Ok(Download::Unavailable(format!(
                "upstream unavailable: {err}"
            )));
        }
    };
    let url = download_url(&template, &row.name, &row.version, &row.cksum);
    let stream = match state.upstream.fetch_crate(&url).await {
        Ok(Some(stream)) => stream,
        Ok(None) => return Ok(Download::NotFound),
        Err(err) => {
            return Ok(Download::Unavailable(format!(
                "upstream unavailable: {err}"
            )));
        }
    };

    match state.blobs.put_stream(stream, Some(&row.cksum)).await {
        Ok(put) => {
            let mut tx = state.pool.begin().await?;
            blob::record(&mut *tx, &put).await?;
            sqlx::query(
                "UPDATE crate_versions SET blob_sha256 = $2, fetched_at = $3 WHERE id = $1",
            )
            .bind(row.id)
            .bind(&put.sha256)
            .bind(Utc::now())
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            local::record_download(&state.pool, row.id).await?;
            Ok(Download::Blob { sha256: put.sha256 })
        }
        Err(BlobError::ChecksumMismatch { expected, actual }) => {
            tracing::warn!(
                crate_name = %row.name,
                version = %row.version,
                %expected,
                %actual,
                "upstream crate failed its checksum, nothing stored"
            );
            Ok(Download::BadGateway(format!(
                "checksum mismatch for {} {}",
                row.name, row.version
            )))
        }
        Err(BlobError::Io(err)) if is_upstream_body_error(&err) => {
            Ok(Download::Unavailable(err.to_string()))
        }
        Err(err) => Err(err.into()),
    }
}

async fn find_version(
    pool: &PgPool,
    repo_id: i64,
    name_lower: &str,
    key: &str,
) -> Result<Option<VersionRow>> {
    Ok(sqlx::query_as::<_, VersionRow>(
        "SELECT cv.id, c.name, cv.version, cv.cksum, cv.blob_sha256 \
         FROM crate_versions cv JOIN crates c ON c.id = cv.crate_id \
         WHERE c.repo_id = $1 AND c.name_lower = $2 AND cv.version_key = $3",
    )
    .bind(repo_id)
    .bind(name_lower)
    .bind(key)
    .fetch_optional(pool)
    .await?)
}

/// Sets the yank override of one cached version: `Some(true)` forces yanked,
/// `Some(false)` forces unyanked, `None` follows the upstream again. Returns
/// `false` when the version is not cached.
///
/// # Errors
///
/// Returns an error if the update or the audit insert fails.
pub async fn set_yank_override(
    pool: &PgPool,
    repo: &RepoRow,
    name_lower: &str,
    vers: &str,
    override_value: Option<bool>,
    actor: &str,
) -> Result<bool> {
    let Ok(version) = semver::Version::parse(vers) else {
        return Ok(false);
    };
    let key = version_key(&version);
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        "UPDATE crate_versions cv SET yank_override = $4 FROM crates c \
         WHERE cv.crate_id = c.id AND c.repo_id = $1 AND c.name_lower = $2 AND cv.version_key = $3",
    )
    .bind(repo.id)
    .bind(name_lower)
    .bind(&key)
    .bind(override_value)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if updated == 0 {
        return Ok(false);
    }
    audit::record(
        &mut *tx,
        actor,
        "crate.yank_override",
        &format!("{}/{name_lower}/{vers}", repo.name),
        serde_json::json!({ "yank_override": override_value }),
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}
