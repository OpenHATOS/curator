//! Keeps the `advisories` table in step with the `RustSec` advisory database.
//!
//! A sync downloads the database as a `tar.gz`, parses every advisory file in
//! it and replaces the stored rows in one transaction. A failed sync keeps the
//! previous rows and records the error in `advisory_sync_state`.

use std::{io::Read, path::Path, time::Duration};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use reqwest::{
    StatusCode,
    header::{ETAG, IF_NONE_MATCH},
};
use sqlx::PgPool;

use super::advisory::{Advisory, AdvisoryKind, parse_advisory};
use crate::state::AppState;

/// The largest advisory database download the sync accepts. A larger body
/// fails the sync, and the stored advisories stay.
const MAX_TARBALL_BYTES: u64 = 64 * 1024 * 1024;
/// The largest advisory file the sync parses. A larger file is skipped with a
/// warning, and the rest of the snapshot is stored.
const MAX_ENTRY_BYTES: u64 = 1024 * 1024;
/// The longest wait before a failed sync is retried.
const FAILED_RETRY: Duration = Duration::from_secs(600);

/// What a sync that reached upstream did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncOutcome {
    /// Advisories stored after the sync.
    pub advisories: usize,
    /// False when upstream reported the snapshot unchanged, so the rows were kept.
    pub changed: bool,
}

/// What the last sync recorded, for the status API and the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncStatus {
    /// When the stored advisories were last confirmed current. `None` if no sync has succeeded.
    pub synced_at: Option<DateTime<Utc>>,
    /// `ok` or `error`.
    pub status: String,
    /// The message of the last failure, cleared by a successful sync.
    pub error: Option<String>,
    pub advisory_count: i64,
}

/// Fetches the advisory database and stores its advisories, unless upstream
/// reports the snapshot unchanged. Syncs run one at a time: a call that arrives
/// during a sync waits for it and then runs its own.
///
/// # Errors
///
/// Returns an error when the download fails, the tarball cannot be read, or the
/// database cannot be written. The failure is recorded, and the stored
/// advisories are kept.
pub async fn sync_once(state: &AppState) -> Result<SyncOutcome> {
    state
        .advisory_sync
        .run((0, "advisory-sync".to_owned()), async {
            let result = fetch_and_store(state).await;
            if let Err(err) = &result {
                let message = format!("{err:#}");
                tracing::warn!(error = %message, "advisory sync failed");
                if let Err(record_err) = record_error(&state.pool, &message).await {
                    tracing::warn!(error = %record_err, "cannot record advisory sync failure");
                }
            }
            result
        })
        .await
}

/// Starts the background sync. A sync that has never succeeded runs now, and
/// so does one whose last recorded run failed before it succeeded. After a
/// success the next run is one `advisory_sync_interval_secs` away, and after a
/// failure it comes sooner (see [`next_wait`]). An interval of `0` starts
/// nothing.
pub fn spawn_loop(state: AppState) {
    let interval = Duration::from_secs(state.config.advisory_sync_interval_secs);
    if interval.is_zero() {
        tracing::info!("advisory sync disabled");
        return;
    }
    tokio::spawn(async move {
        let mut wait = match status(&state.pool).await {
            Ok(Some(SyncStatus {
                synced_at: Some(_), ..
            })) => interval,
            Ok(_) => Duration::ZERO,
            Err(err) => {
                tracing::warn!(error = %format!("{err:#}"), "cannot read advisory sync state");
                interval
            }
        };
        loop {
            tokio::time::sleep(wait).await;
            let succeeded = run_logged(&state).await;
            wait = next_wait(interval, succeeded);
        }
    });
}

/// The wait before the next run. A failed run retries after the shorter of the
/// interval and [`FAILED_RETRY`], so an outage does not leave the advisories
/// stale for a whole interval.
fn next_wait(interval: Duration, succeeded: bool) -> Duration {
    if succeeded {
        interval
    } else {
        interval.min(FAILED_RETRY)
    }
}

/// Reads the last sync's status, or `None` when no sync has recorded one.
///
/// # Errors
///
/// Returns an error if the query fails.
pub async fn status(pool: &PgPool) -> Result<Option<SyncStatus>> {
    let row: Option<(Option<DateTime<Utc>>, String, Option<String>)> =
        sqlx::query_as("SELECT synced_at, status, error FROM advisory_sync_state WHERE id = 1")
            .fetch_optional(pool)
            .await?;
    let Some((synced_at, status, error)) = row else {
        return Ok(None);
    };
    let (advisory_count,): (i64,) = sqlx::query_as("SELECT count(*) FROM advisories")
        .fetch_one(pool)
        .await?;
    Ok(Some(SyncStatus {
        synced_at,
        status,
        error,
        advisory_count,
    }))
}

/// Runs one sync and logs its outcome. Returns whether it succeeded. A failure
/// is already logged by [`sync_once`].
async fn run_logged(state: &AppState) -> bool {
    match sync_once(state).await {
        Ok(outcome) => {
            tracing::info!(
                advisories = outcome.advisories,
                changed = outcome.changed,
                "advisory sync finished"
            );
            true
        }
        Err(_) => false,
    }
}

async fn fetch_and_store(state: &AppState) -> Result<SyncOutcome> {
    let stored_etag: Option<String> =
        sqlx::query_scalar("SELECT commit FROM advisory_sync_state WHERE id = 1")
            .fetch_optional(&state.pool)
            .await?
            .flatten();

    let client = reqwest::Client::builder()
        .user_agent("curator")
        .timeout(Duration::from_secs(state.config.upstream_timeout_secs))
        .build()
        .context("build advisory client")?;
    let mut request = client.get(state.config.advisory_db_url.clone());
    if let Some(etag) = &stored_etag {
        request = request.header(IF_NONE_MATCH, etag);
    }
    let response = request.send().await.context("request advisory database")?;

    if response.status() == StatusCode::NOT_MODIFIED {
        record_unchanged(&state.pool).await?;
        let advisories = count_advisories(&state.pool).await?;
        return Ok(SyncOutcome {
            advisories,
            changed: false,
        });
    }

    let response = response
        .error_for_status()
        .context("download advisory database")?;
    let etag = response
        .headers()
        .get(ETAG)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let body = read_capped(response, MAX_TARBALL_BYTES).await?;
    let advisories = tokio::task::spawn_blocking(move || parse_snapshot(&body))
        .await
        .context("parse advisory database")??;
    if advisories.is_empty() {
        // An empty snapshot would wipe the last good data. Fail instead, so the
        // previous rows stay and the error is recorded.
        bail!("advisory database contained no advisories");
    }

    let count = advisories.len();
    store(&state.pool, &advisories, etag.as_deref()).await?;
    Ok(SyncOutcome {
        advisories: count,
        changed: true,
    })
}

/// Reads a response body, failing once it grows past `limit` bytes.
async fn read_capped(mut response: reqwest::Response, limit: u64) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.context("read advisory database")? {
        let total = u64::try_from(body.len() + chunk.len()).unwrap_or(u64::MAX);
        if total > limit {
            bail!("advisory database is larger than {limit} bytes");
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Parses every advisory file in a snapshot. A file that does not parse, or
/// is larger than [`MAX_ENTRY_BYTES`], is skipped with a warning, so one bad
/// file does not fail the sync.
fn parse_snapshot(tarball: &[u8]) -> Result<Vec<Advisory>> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tarball));
    let mut advisories = Vec::new();
    for entry in archive.entries().context("read advisory tarball")? {
        let mut entry = entry.context("read advisory tarball entry")?;
        let path = entry
            .path()
            .context("read advisory tarball entry path")?
            .into_owned();
        if !is_advisory_file(&path) {
            continue;
        }
        let mut text = String::new();
        // One byte past the limit tells an oversized file from one at the limit.
        if let Err(err) = (&mut entry)
            .take(MAX_ENTRY_BYTES + 1)
            .read_to_string(&mut text)
        {
            tracing::warn!(path = %path.display(), error = %err, "skipping unreadable advisory file");
            continue;
        }
        if u64::try_from(text.len()).unwrap_or(u64::MAX) > MAX_ENTRY_BYTES {
            tracing::warn!(path = %path.display(), "skipping advisory file over 1 MiB");
            continue;
        }
        match parse_advisory(&text) {
            Ok(advisory) => advisories.push(advisory),
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %format!("{err:#}"), "skipping malformed advisory file");
            }
        }
    }
    Ok(advisories)
}

/// `<top>/crates/<name>/RUSTSEC-*.md`, the layout of the advisory database.
fn is_advisory_file(path: &Path) -> bool {
    let parts: Vec<&str> = path.iter().filter_map(|part| part.to_str()).collect();
    match parts.as_slice() {
        [_, "crates", _, file] => {
            file.starts_with("RUSTSEC-")
                && Path::new(file)
                    .extension()
                    .is_some_and(|extension| extension == "md")
        }
        _ => false,
    }
}

/// Replaces every stored advisory, and records the sync, in one transaction.
async fn store(pool: &PgPool, advisories: &[Advisory], etag: Option<&str>) -> Result<()> {
    let mut tx = pool.begin().await.context("begin advisory transaction")?;
    sqlx::query("DELETE FROM advisories")
        .execute(&mut *tx)
        .await?;
    for advisory in advisories {
        sqlx::query(
            "INSERT INTO advisories (id, crate_name_lower, normalized_name, kind, aliases, title, \
             description, date, withdrawn, cvss, cvss_score, patched, unaffected, url) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
        )
        .bind(&advisory.id)
        .bind(&advisory.crate_name_lower)
        .bind(&advisory.normalized_name)
        .bind(kind_name(advisory.kind))
        .bind(&advisory.aliases)
        .bind(&advisory.title)
        .bind(&advisory.description)
        .bind(&advisory.date)
        .bind(advisory.withdrawn)
        .bind(&advisory.cvss)
        .bind(advisory.cvss_score)
        .bind(&advisory.patched)
        .bind(&advisory.unaffected)
        .bind(&advisory.url)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "INSERT INTO advisory_sync_state (id, commit, synced_at, status, error) \
         VALUES (1, $1, now(), 'ok', NULL) \
         ON CONFLICT (id) DO UPDATE SET \
             commit = EXCLUDED.commit, synced_at = EXCLUDED.synced_at, \
             status = EXCLUDED.status, error = NULL",
    )
    .bind(etag)
    .execute(&mut *tx)
    .await?;
    tx.commit().await.context("commit advisory transaction")?;
    Ok(())
}

async fn record_unchanged(pool: &PgPool) -> Result<()> {
    sqlx::query(
        "UPDATE advisory_sync_state SET synced_at = now(), status = 'ok', error = NULL WHERE id = 1",
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn record_error(pool: &PgPool, message: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO advisory_sync_state (id, status, error) VALUES (1, 'error', $1) \
         ON CONFLICT (id) DO UPDATE SET status = 'error', error = EXCLUDED.error",
    )
    .bind(message)
    .execute(pool)
    .await?;
    Ok(())
}

async fn count_advisories(pool: &PgPool) -> Result<usize> {
    let (count,): (i64,) = sqlx::query_as("SELECT count(*) FROM advisories")
        .fetch_one(pool)
        .await?;
    Ok(usize::try_from(count).unwrap_or(usize::MAX))
}

const fn kind_name(kind: AdvisoryKind) -> &'static str {
    match kind {
        AdvisoryKind::Vulnerability => "vulnerability",
        AdvisoryKind::Unmaintained => "unmaintained",
        AdvisoryKind::Unsound => "unsound",
        AdvisoryKind::Notice => "notice",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_run_retries_after_the_shorter_of_interval_and_ten_minutes() {
        let six_hours = Duration::from_secs(21_600);
        assert_eq!(next_wait(six_hours, false), Duration::from_secs(600));
        assert_eq!(
            next_wait(Duration::from_secs(300), false),
            Duration::from_secs(300)
        );
        assert_eq!(next_wait(six_hours, true), six_hours);
    }
}
