//! Server configuration, loaded from an optional TOML file and `CURATOR_*`
//! environment variables. A plain `DATABASE_URL` is also accepted.

use std::{fmt, net::SocketAddr, path::Path, path::PathBuf};

use figment::{
    Figment,
    providers::{Env, Format, Serialized, Toml},
};
use serde::Deserialize;
use url::Url;

const DEFAULT_MAX_PUBLISH_BYTES: usize = 10 * 1024 * 1024;
const DEFAULT_UPSTREAM_TIMEOUT_SECS: u64 = 30;

/// Not `Debug`-derived: the `Debug` impl below hides the secrets.
#[derive(Clone, Deserialize)]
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

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("database_url", &redact_database_url(&self.database_url))
            .field("listen_addr", &self.listen_addr)
            .field("public_url", &self.public_url)
            .field("data_dir", &self.data_dir)
            .field("static_dir", &self.static_dir)
            .field("max_publish_bytes", &self.max_publish_bytes)
            .field("upstream_timeout_secs", &self.upstream_timeout_secs)
            .field(
                "admin_password",
                &self.admin_password.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

/// The URL with its password replaced. A value that does not parse is hidden
/// entirely, since it may still hold a secret.
fn redact_database_url(raw: &str) -> String {
    match Url::parse(raw) {
        Ok(mut url) => {
            if url.password().is_none() {
                return url.to_string();
            }
            match url.set_password(Some("redacted")) {
                Ok(()) => url.to_string(),
                Err(()) => "<redacted>".to_owned(),
            }
        }
        Err(_) => "<redacted>".to_owned(),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn config(database_url: &str, admin_password: Option<&str>) -> Config {
        Config {
            database_url: database_url.to_owned(),
            listen_addr: default_listen_addr(),
            public_url: None,
            data_dir: default_data_dir(),
            static_dir: None,
            max_publish_bytes: DEFAULT_MAX_PUBLISH_BYTES,
            upstream_timeout_secs: DEFAULT_UPSTREAM_TIMEOUT_SECS,
            admin_password: admin_password.map(str::to_owned),
        }
    }

    #[test]
    fn debug_redacts_passwords() {
        let config = config(
            "postgres://curator:hunter2@db.internal:5432/curator",
            Some("s3cret-admin"),
        );
        let debug = format!("{config:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(!debug.contains("s3cret-admin"), "{debug}");
        assert!(debug.contains("db.internal:5432/curator"), "{debug}");
    }

    #[test]
    fn debug_handles_unparsable_database_url() {
        let debug = format!("{:?}", config("not a url with a secret", None));
        assert!(!debug.contains("secret"), "{debug}");
    }
}
