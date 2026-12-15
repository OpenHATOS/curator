//! Server configuration, loaded from an optional TOML file and `CURATOR_*`
//! environment variables. A plain `DATABASE_URL` is also accepted.

use std::{net::SocketAddr, path::Path, path::PathBuf};

use figment::{
    Figment,
    providers::{Env, Format, Serialized, Toml},
};
use serde::Deserialize;
use url::Url;

const DEFAULT_MAX_PUBLISH_BYTES: usize = 10 * 1024 * 1024;
const DEFAULT_UPSTREAM_TIMEOUT_SECS: u64 = 30;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub database_url: String,
    #[serde(default = "default_listen_addr")]
    pub listen_addr: SocketAddr,
    #[serde(default)]
    pub public_url: Option<Url>,
    #[serde(default = "default_data_dir")]
    pub data_dir: PathBuf,
    #[serde(default)]
    pub static_dir: Option<PathBuf>,
    #[serde(default = "default_max_publish_bytes")]
    pub max_publish_bytes: usize,
    #[serde(default = "default_upstream_timeout_secs")]
    pub upstream_timeout_secs: u64,
    #[serde(default)]
    pub admin_password: Option<String>,
}

fn default_listen_addr() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 8080))
}

fn default_data_dir() -> PathBuf {
    PathBuf::from("data")
}

fn default_max_publish_bytes() -> usize {
    DEFAULT_MAX_PUBLISH_BYTES
}

fn default_upstream_timeout_secs() -> u64 {
    DEFAULT_UPSTREAM_TIMEOUT_SECS
}

impl Config {
    /// Load configuration. Precedence, highest first: `CURATOR_*` env vars,
    /// plain `DATABASE_URL`, the TOML file, then built-in defaults.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be read or parsed, or if a required
    /// value such as `database_url` is missing or invalid.
    pub fn load(path: Option<&Path>) -> anyhow::Result<Self> {
        let mut figment = Figment::new();
        if let Some(path) = path {
            figment = figment.merge(Toml::file_exact(path));
        }
        if let Ok(url) = std::env::var("DATABASE_URL") {
            // `Serialized::default` keeps this in the default profile. A
            // `(key, value)` tuple is global, which would override `CURATOR_*`.
            figment = figment.merge(Serialized::default("database_url", url));
        }
        Ok(figment.merge(Env::prefixed("CURATOR_")).extract()?)
    }
}
