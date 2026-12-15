//! Shared application state handed to every request handler.

use std::{sync::Arc, time::Duration};

use sqlx::PgPool;

use crate::{
    blob::{BlobStore, FsBlobStore},
    config::Config,
};

#[derive(Debug, Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<Config>,
    pub http: reqwest::Client,
    pub blobs: Arc<dyn BlobStore>,
}

impl AppState {
    /// Build the state, including the outbound HTTP client used for upstream
    /// requests.
    ///
    /// # Errors
    ///
    /// Returns an error if the HTTP client cannot be constructed.
    pub fn new(pool: PgPool, config: Config) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(config.upstream_timeout_secs))
            .user_agent(concat!("curator/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let blobs: Arc<dyn BlobStore> = Arc::new(FsBlobStore::new(config.data_dir.clone()));
        Ok(Self {
            pool,
            config: Arc::new(config),
            http,
            blobs,
        })
    }
}
