//! Runtime settings, stored as one JSON document under the `global` key.

use anyhow::Result;
use curator_core::api::Settings;
use sqlx::PgPool;

use crate::config::Config;

const GLOBAL_KEY: &str = "global";

/// The settings used before anything has been saved.
#[must_use]
pub fn defaults() -> Settings {
    Settings {
        public_url: None,
        require_auth_for_read: true,
    }
}

/// Load the saved settings, or the defaults when none are stored.
///
/// # Errors
///
/// Returns an error if the query fails or the stored JSON does not parse.
pub async fn get(pool: &PgPool) -> Result<Settings> {
    let stored: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = $1")
            .bind(GLOBAL_KEY)
            .fetch_optional(pool)
            .await?;
    match stored {
        Some(value) => Ok(serde_json::from_value(value)?),
        None => Ok(defaults()),
    }
}

/// Save the settings, replacing any previous value.
///
/// # Errors
///
/// Returns an error if the value cannot be serialized or the upsert fails.
pub async fn put(pool: &PgPool, settings: &Settings) -> Result<()> {
    sqlx::query(
        "INSERT INTO settings (key, value) VALUES ($1, $2) \
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
    )
    .bind(GLOBAL_KEY)
    .bind(serde_json::to_value(settings)?)
    .execute(pool)
    .await?;
    Ok(())
}

/// The public base URL from the settings or the config, without a trailing
/// slash. `None` when neither is set. Redirect URIs are built from this and
/// never from the `Host` header.
#[must_use]
pub fn configured_public_base(settings: &Settings, config: &Config) -> Option<String> {
    settings
        .public_url
        .clone()
        .or_else(|| config.public_url.as_ref().map(ToString::to_string))
        .map(|base| base.trim_end_matches('/').to_owned())
}

/// The external base URL used in generated links, without a trailing slash.
/// Priority: the settings `public_url`, then the config `public_url`, then
/// `http://` plus the request's `Host` header (or `localhost` if absent).
#[must_use]
pub fn public_base(settings: &Settings, config: &Config, request_host: Option<&str>) -> String {
    configured_public_base(settings, config)
        .unwrap_or_else(|| format!("http://{}", request_host.unwrap_or("localhost")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(public_url: Option<&str>) -> Config {
        Config {
            database_url: String::new(),
            listen_addr: "127.0.0.1:0".parse().unwrap(),
            public_url: public_url.map(|u| url::Url::parse(u).unwrap()),
            data_dir: "data".into(),
            static_dir: None,
            max_publish_bytes: 1,
            upstream_timeout_secs: 1,
            advisory_db_url: url::Url::parse("https://advisory-db.invalid/tar.gz")
                .expect("valid URL"),
            advisory_sync_interval_secs: 0,
            crates_io_api_url: None,
            publish_date_timeout_secs: 3,
            publish_date_min_interval_ms: 0,
            crates_io_user_agent: "curator".into(),
            admin_password: None,
            github: None,
        }
    }

    fn settings(public_url: Option<&str>) -> Settings {
        Settings {
            public_url: public_url.map(str::to_owned),
            require_auth_for_read: true,
        }
    }

    #[test]
    fn public_base_prefers_settings_then_config_then_host() {
        let cfg = config(Some("https://config.example/"));
        assert_eq!(
            public_base(&settings(Some("https://saved.example/")), &cfg, Some("h")),
            "https://saved.example"
        );
        assert_eq!(
            public_base(&settings(None), &cfg, Some("h:8080")),
            "https://config.example"
        );
        assert_eq!(
            public_base(&settings(None), &config(None), Some("h:8080")),
            "http://h:8080"
        );
        assert_eq!(
            public_base(&settings(None), &config(None), None),
            "http://localhost"
        );
    }
}
