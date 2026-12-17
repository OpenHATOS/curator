//! Publish dates for cached versions. The sparse index carries no dates, so a
//! remote repo asks the crates.io API once per crate, and stores each
//! version's `created_at` in `crate_versions.published_at`. When the lookup
//! fails, the date stays unknown and `immature` falls back to first-seen time.

use std::{fmt, future::Future, time::Duration};

use anyhow::Result;
use chrono::{DateTime, Utc};
use curator_core::api::RemoteSettings;
use reqwest::{
    StatusCode,
    header::{RETRY_AFTER, USER_AGENT},
};
use serde::Deserialize;
use sqlx::PgPool;
use tokio::{sync::Mutex, time::Instant};
use url::Url;

use crate::{
    config::Config,
    repos::model::{DEFAULT_UPSTREAM_INDEX_URL, RepoRow},
    state::AppState,
};

/// The crates.io API, used when the config does not name another.
const DEFAULT_CRATES_IO_API_URL: &str = "https://crates.io";
/// The `published_source` recorded for dates from the crates.io API.
const SOURCE_CRATES_IO: &str = "crates_io";
/// How long the breaker stays open after a throttling answer that gives no
/// usable `Retry-After`.
const DEFAULT_BREAKER_SECS: u64 = 60;
/// The longest the breaker stays open, whatever `Retry-After` asks for.
const MAX_BREAKER_SECS: u64 = 600;

/// Why one crates.io lookup failed.
#[derive(Debug)]
pub enum LookupError {
    /// HTTP 429, a 5xx or a timeout: the API is asking for quiet. The gate
    /// stays closed for `retry_after`.
    Throttled {
        retry_after: Duration,
        reason: String,
    },
    /// Any other failure. The gate stays open.
    Failed(anyhow::Error),
}

impl fmt::Display for LookupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Throttled { reason, .. } => write!(f, "crates.io throttled the lookup: {reason}"),
            Self::Failed(err) => write!(f, "{err:#}"),
        }
    }
}

/// The process-wide limit on crates.io date lookups.
///
/// At most one lookup is in flight, and two lookups start at least the given
/// interval apart. A throttled lookup closes the gate for its `retry_after`:
/// until then, [`DateGate::run`] admits nothing and no request is sent.
#[derive(Debug, Default)]
pub struct DateGate {
    /// Held across a lookup, so waiting callers queue in arrival order.
    state: Mutex<GateState>,
}

#[derive(Debug, Default)]
struct GateState {
    last_start: Option<Instant>,
    open_until: Option<Instant>,
}

impl DateGate {
    /// Runs `lookup` once the gate admits it. Returns `None` without polling
    /// `lookup` while the breaker is open.
    pub async fn run<T>(
        &self,
        min_interval: Duration,
        lookup: impl Future<Output = Result<T, LookupError>>,
    ) -> Option<Result<T, LookupError>> {
        let mut state = self.state.lock().await;
        if state.open_until.is_some_and(|until| Instant::now() < until) {
            return None;
        }
        if let Some(last) = state.last_start {
            tokio::time::sleep_until(last + min_interval).await;
        }
        state.last_start = Some(Instant::now());
        let result = lookup.await;
        if let Err(LookupError::Throttled { retry_after, .. }) = &result {
            state.open_until = Some(Instant::now() + *retry_after);
        }
        Some(result)
    }
}

/// The breaker window for a `Retry-After` header value, in seconds. A missing
/// or unreadable value gets the default, and the window is capped.
fn breaker_window(retry_after: Option<&str>) -> Duration {
    let secs = retry_after
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_BREAKER_SECS);
    Duration::from_secs(secs.min(MAX_BREAKER_SECS))
}

/// Maps a transport error. A timeout means the API is slow, so it throttles.
fn classify(err: reqwest::Error) -> LookupError {
    if err.is_timeout() {
        LookupError::Throttled {
            retry_after: breaker_window(None),
            reason: err.to_string(),
        }
    } else {
        LookupError::Failed(err.into())
    }
}

/// The part of `GET /api/v1/crates/{name}` that carries version dates.
#[derive(Debug, Deserialize)]
struct CrateResponse {
    versions: Vec<ApiVersion>,
}

#[derive(Debug, Deserialize)]
struct ApiVersion {
    num: String,
    created_at: DateTime<Utc>,
}

/// Fills in the publish dates of a crate's cached versions that lack one.
///
/// Does nothing unless the lookup applies: the config names a crates.io API,
/// or the repo's upstream is index.crates.io. The lookup is single-flighted
/// per crate, so concurrent callers share one request.
///
/// Never fails. Every failure, whether of the lookup or of a database query,
/// is logged and leaves the dates unknown, so the index request that caused
/// the lookup is still served. The index is already stored when this runs.
///
/// # Errors
///
/// Always returns `Ok(())`. The `Result` is kept so callers keep the same
/// contract if a failure ever needs to reach them.
pub async fn ensure_dates(state: &AppState, repo: &RepoRow, name_lower: &str) -> Result<()> {
    if let Err(err) = fill_missing(state, repo, name_lower).await {
        tracing::warn!(
            crate_name = name_lower,
            error = %err,
            "publish dates not stored, dates stay unknown"
        );
    }
    Ok(())
}

/// The lookup and the update behind [`ensure_dates`], with failures returned.
async fn fill_missing(state: &AppState, repo: &RepoRow, name_lower: &str) -> Result<()> {
    let Some(api) = lookup_base(&state.config, &repo.remote_settings()) else {
        return Ok(());
    };
    if missing_dates(&state.pool, repo.id, name_lower)
        .await?
        .is_none()
    {
        return Ok(());
    }
    state
        .singleflight
        .run(
            (repo.id, format!("dates/{name_lower}")),
            fill_dates(state, repo, name_lower, &api),
        )
        .await
}

/// The API base to ask for dates, or `None` when no lookup applies. An
/// explicit `crates_io_api_url` always applies. Otherwise only an upstream of
/// index.crates.io does, since other registries have no such API.
fn lookup_base(config: &Config, settings: &RemoteSettings) -> Option<Url> {
    if let Some(url) = &config.crates_io_api_url {
        return Some(url.clone());
    }
    if settings.upstream_index_url == DEFAULT_UPSTREAM_INDEX_URL {
        return Some(Url::parse(DEFAULT_CRATES_IO_API_URL).expect("built-in crates.io API URL"));
    }
    None
}

/// Asks the API for the dates of the crate's undated versions and stores them.
/// Runs under the single-flight lock, so it checks again which versions are
/// still undated.
async fn fill_dates(state: &AppState, repo: &RepoRow, name_lower: &str, api: &Url) -> Result<()> {
    let Some((name, _)) = missing_dates(&state.pool, repo.id, name_lower).await? else {
        return Ok(());
    };
    let Some(versions) = fetch_versions(state, api, &name).await else {
        return Ok(());
    };

    let mut tx = state.pool.begin().await?;
    for version in &versions {
        sqlx::query(
            "UPDATE crate_versions cv SET published_at = $1, published_source = $2 \
             FROM crates c \
             WHERE cv.crate_id = c.id AND c.repo_id = $3 AND c.name_lower = $4 \
             AND cv.version = $5 AND cv.published_at IS NULL",
        )
        .bind(version.created_at)
        .bind(SOURCE_CRATES_IO)
        .bind(repo.id)
        .bind(name_lower)
        .bind(&version.num)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// The crate's stored name and its versions that lack a publish date, or
/// `None` when every version has one, or the crate is not cached.
async fn missing_dates(
    pool: &PgPool,
    repo_id: i64,
    name_lower: &str,
) -> Result<Option<(String, Vec<String>)>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT c.name, cv.version FROM crate_versions cv JOIN crates c ON c.id = cv.crate_id \
         WHERE c.repo_id = $1 AND c.name_lower = $2 AND cv.published_at IS NULL \
         ORDER BY cv.version",
    )
    .bind(repo_id)
    .bind(name_lower)
    .fetch_all(pool)
    .await?;
    let Some((name, _)) = rows.first() else {
        return Ok(None);
    };
    let name = name.clone();
    Ok(Some((
        name,
        rows.into_iter().map(|(_, vers)| vers).collect(),
    )))
}

/// The API's versions of `name`, or `None` when the gate skipped the lookup or
/// the lookup failed. Either way the dates stay unknown, and the caller is not
/// told an error.
async fn fetch_versions(state: &AppState, api: &Url, name: &str) -> Option<Vec<ApiVersion>> {
    let min_interval = Duration::from_millis(state.config.publish_date_min_interval_ms);
    // Boxed: the HTTP client's future is large, and it would otherwise enlarge
    // every index request that reaches the lookup.
    let lookup = Box::pin(request_versions(&state.config, api, name));
    match state.date_gate.run(min_interval, lookup).await {
        None => {
            tracing::info!(
                crate_name = name,
                "publish date lookup skipped, crates.io is throttling"
            );
            None
        }
        Some(Ok(versions)) => Some(versions),
        Some(Err(err)) => {
            tracing::warn!(
                crate_name = name,
                error = %err,
                "publish date lookup failed, dates stay unknown"
            );
            None
        }
    }
}

async fn request_versions(
    config: &Config,
    api: &Url,
    name: &str,
) -> Result<Vec<ApiVersion>, LookupError> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(config.publish_date_timeout_secs))
        .build()
        .map_err(|err| LookupError::Failed(err.into()))?;
    let url = format!(
        "{}/api/v1/crates/{name}",
        api.as_str().trim_end_matches('/')
    );
    let response = client
        .get(url)
        .header(USER_AGENT, &config.crates_io_user_agent)
        .send()
        .await
        .map_err(classify)?;
    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|value| value.to_str().ok());
        return Err(LookupError::Throttled {
            retry_after: breaker_window(retry_after),
            reason: format!("HTTP {status}"),
        });
    }
    let body: CrateResponse = response
        .error_for_status()
        .map_err(|err| LookupError::Failed(err.into()))?
        .json()
        .await
        .map_err(classify)?;
    Ok(body.versions)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(upstream_index_url: &str) -> RemoteSettings {
        RemoteSettings {
            upstream_index_url: upstream_index_url.to_owned(),
            metadata_ttl_secs: 600,
            negative_ttl_secs: 300,
            mirror_upstream_yanks: true,
        }
    }

    fn config(api: Option<&str>) -> Config {
        Config {
            database_url: String::new(),
            listen_addr: "127.0.0.1:0".parse().expect("listen addr"),
            public_url: None,
            data_dir: "data".into(),
            static_dir: None,
            max_publish_bytes: 1,
            upstream_timeout_secs: 1,
            advisory_db_url: Url::parse("https://advisory-db.invalid/tar.gz").expect("valid URL"),
            advisory_sync_interval_secs: 0,
            crates_io_api_url: api.map(|u| Url::parse(u).expect("valid URL")),
            publish_date_timeout_secs: 3,
            publish_date_min_interval_ms: 0,
            crates_io_user_agent: "curator".into(),
            admin_password: None,
            github: None,
        }
    }

    #[test]
    fn lookup_applies_to_crates_io_or_an_explicit_api() {
        let crates_io = settings(DEFAULT_UPSTREAM_INDEX_URL);
        let mirror = settings("https://mirror.example/");
        assert_eq!(
            lookup_base(&config(None), &crates_io).map(String::from),
            Some("https://crates.io/".to_owned())
        );
        assert_eq!(lookup_base(&config(None), &mirror), None);
        assert_eq!(
            lookup_base(&config(Some("http://127.0.0.1:9/")), &mirror).map(String::from),
            Some("http://127.0.0.1:9/".to_owned())
        );
    }

    #[test]
    fn breaker_window_defaults_and_caps_retry_after() {
        assert_eq!(breaker_window(None), Duration::from_secs(60));
        assert_eq!(
            breaker_window(Some("not a number")),
            Duration::from_secs(60)
        );
        assert_eq!(breaker_window(Some(" 15 ")), Duration::from_secs(15));
        assert_eq!(breaker_window(Some("9999")), Duration::from_secs(600));
    }

    /// Records when each lookup starts, and how many run at once.
    async fn track(
        in_flight: &std::sync::atomic::AtomicUsize,
        peak: &std::sync::atomic::AtomicUsize,
        started: &std::sync::Mutex<Vec<Instant>>,
    ) -> Result<(), LookupError> {
        started.lock().expect("starts").push(Instant::now());
        let now = in_flight.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        peak.fetch_max(now, std::sync::atomic::Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(30)).await;
        in_flight.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    #[tokio::test]
    async fn lookups_start_at_least_the_interval_apart() {
        let gate = DateGate::default();
        let interval = Duration::from_millis(200);
        let in_flight = std::sync::atomic::AtomicUsize::new(0);
        let peak = std::sync::atomic::AtomicUsize::new(0);
        let started = std::sync::Mutex::new(Vec::new());
        for _ in 0..2 {
            gate.run(interval, track(&in_flight, &peak, &started))
                .await
                .expect("admitted")
                .expect("lookup ok");
        }
        let starts = started.into_inner().expect("starts");
        assert!(
            starts[1].duration_since(starts[0]) >= interval,
            "{starts:?}"
        );
    }

    #[tokio::test]
    async fn one_lookup_is_in_flight_at_a_time() {
        let gate = DateGate::default();
        let in_flight = std::sync::atomic::AtomicUsize::new(0);
        let peak = std::sync::atomic::AtomicUsize::new(0);
        let started = std::sync::Mutex::new(Vec::new());
        let (first, second) = tokio::join!(
            gate.run(Duration::ZERO, track(&in_flight, &peak, &started)),
            gate.run(Duration::ZERO, track(&in_flight, &peak, &started)),
        );
        first.expect("admitted").expect("lookup ok");
        second.expect("admitted").expect("lookup ok");
        assert_eq!(peak.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn throttled_lookup_opens_the_breaker_for_its_window() {
        let gate = DateGate::default();
        let throttled = gate
            .run(Duration::ZERO, async {
                Err::<(), _>(LookupError::Throttled {
                    retry_after: Duration::from_millis(300),
                    reason: "HTTP 429".into(),
                })
            })
            .await;
        assert!(matches!(
            throttled,
            Some(Err(LookupError::Throttled { .. }))
        ));

        let mut polled = false;
        let skipped = gate
            .run(Duration::ZERO, async {
                polled = true;
                Ok::<(), LookupError>(())
            })
            .await;
        assert!(skipped.is_none(), "breaker is open");
        assert!(!polled, "a skipped lookup never runs");

        tokio::time::sleep(Duration::from_millis(350)).await;
        let reopened = gate
            .run(Duration::ZERO, async { Ok::<(), LookupError>(()) })
            .await;
        assert!(
            matches!(reopened, Some(Ok(()))),
            "breaker closed after the window"
        );
    }

    #[tokio::test]
    async fn failed_lookup_leaves_the_breaker_closed() {
        let gate = DateGate::default();
        let failed = gate
            .run(Duration::ZERO, async {
                Err::<(), _>(LookupError::Failed(anyhow::anyhow!("404 Not Found")))
            })
            .await;
        assert!(matches!(failed, Some(Err(LookupError::Failed(_)))));
        let next = gate
            .run(Duration::ZERO, async { Ok::<(), LookupError>(()) })
            .await;
        assert!(
            matches!(next, Some(Ok(()))),
            "a plain failure does not open the breaker"
        );
    }
}
