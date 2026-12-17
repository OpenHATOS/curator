//! Shared application state handed to every request handler.

use std::sync::Arc;

use sqlx::PgPool;

use crate::{
    blob::{BlobStore, FsBlobStore},
    config::Config,
    github::{self, crypto::Sealer},
    repos::{singleflight::SingleFlight, upstream::Upstream},
};

#[derive(Debug, Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<Config>,
    pub upstream: Upstream,
    pub singleflight: SingleFlight,
    /// Serialises GitHub role checks per user.
    pub role_checks: SingleFlight,
    /// Runs one advisory sync at a time; concurrent triggers share the run.
    pub advisory_sync: SingleFlight,
    pub blobs: Arc<dyn BlobStore>,
    /// The GitHub App client. `Some` exactly when `[github]` is enabled.
    pub github: Option<github::Client>,
    /// Seals GitHub tokens at rest. `Some` exactly when `github` is.
    pub sealer: Option<Arc<Sealer>>,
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
            blobs,
            github,
            sealer,
        })
    }
}
