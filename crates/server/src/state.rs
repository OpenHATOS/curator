//! Shared application state handed to every request handler.

use std::{
    fmt,
    sync::{Arc, Mutex},
};

use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::{
    blob::{BlobStore, FsBlobStore},
    config::Config,
    curation::dates::DateGate,
    github::{self, crypto::Sealer},
    repos::{singleflight::SingleFlight, upstream::Upstream},
};

/// The current time, as the curation engine reads it. Production uses the
/// system clock; tests can hold it at a time they choose.
#[derive(Clone)]
pub struct Clock(Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>);

impl Clock {
    /// The real clock.
    #[must_use]
    pub fn system() -> Self {
        Self::from_fn(Utc::now)
    }

    /// A clock that asks `now` for the time on every read.
    #[must_use]
    pub fn from_fn(now: impl Fn() -> DateTime<Utc> + Send + Sync + 'static) -> Self {
        Self(Arc::new(now))
    }

    /// A clock that reads `time`, so a test moves it by writing to the mutex.
    ///
    /// # Panics
    ///
    /// Panics when a reader finds the mutex poisoned.
    #[must_use]
    pub fn fixed(time: Arc<Mutex<DateTime<Utc>>>) -> Self {
        Self::from_fn(move || *time.lock().expect("clock lock"))
    }

    /// The current time.
    #[must_use]
    pub fn now(&self) -> DateTime<Utc> {
        (self.0)()
    }
}

impl fmt::Debug for Clock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Clock").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<Config>,
    pub upstream: Upstream,
    pub singleflight: SingleFlight,
    /// Serialises GitHub role checks per user.
    pub role_checks: SingleFlight,
    /// Serialises advisory syncs: a call that arrives during a sync waits for
    /// it, then runs its own.
    pub advisory_sync: SingleFlight,
    /// Paces the crates.io publish-date lookups for the whole process.
    pub date_gate: Arc<DateGate>,
    pub blobs: Arc<dyn BlobStore>,
    /// The GitHub App client. `Some` exactly when `[github]` is enabled.
    pub github: Option<github::Client>,
    /// Seals GitHub tokens at rest. `Some` exactly when `github` is.
    pub sealer: Option<Arc<Sealer>>,
    /// The time the curation engine evaluates policies at.
    pub clock: Clock,
}

impl AppState {
    /// Build the state, including the client used for upstream requests.
    ///
    /// # Errors
    ///
    /// Returns an error if the upstream HTTP client cannot be constructed.
    pub fn new(pool: PgPool, config: Config) -> anyhow::Result<Self> {
        let upstream = Upstream::new(config.upstream_timeout_secs)?;
        let blobs: Arc<dyn BlobStore> = Arc::new(FsBlobStore::new(config.data_dir.clone()));
        let (github, sealer) = match config.enabled_github() {
            Some(github_config) => (
                Some(github::Client::new(
                    github_config,
                    reqwest::Client::builder().build()?,
                )),
                Some(Arc::new(Sealer::new(&github_config.client_secret))),
            ),
            None => (None, None),
        };
        Ok(Self {
            pool,
            config: Arc::new(config),
            upstream,
            singleflight: SingleFlight::default(),
            role_checks: SingleFlight::default(),
            advisory_sync: SingleFlight::default(),
            date_gate: Arc::default(),
            blobs,
            github,
            sealer,
            clock: Clock::system(),
        })
    }
}
