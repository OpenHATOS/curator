//! Shared application state handed to every request handler.

use std::sync::Arc;

use sqlx::PgPool;

use crate::{
    blob::{BlobStore, FsBlobStore},
    config::Config,
    repos::{singleflight::SingleFlight, upstream::Upstream},
};

#[derive(Debug, Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<Config>,
    pub upstream: Upstream,
    pub singleflight: SingleFlight,
    pub blobs: Arc<dyn BlobStore>,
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
        Ok(Self {
            pool,
            config: Arc::new(config),
            upstream,
            singleflight: SingleFlight::default(),
            blobs,
        })
    }
}
