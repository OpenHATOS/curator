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
const DEFAULT_ROLE_CHECK_INTERVAL_SECS: u64 = 3600;
const DEFAULT_OUTAGE_GRACE_SECS: u64 = 86400;
const DEFAULT_GITHUB_WEB_URL: &str = "https://github.com";
const DEFAULT_GITHUB_API_URL: &str = "https://api.github.com";
/// The number of keys that must all be set for GitHub sign-in.
const GITHUB_LOGIN_KEYS: usize = 3;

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
    #[serde(default)]
    pub github: Option<GithubConfig>,
}

/// Sign-in with a GitHub App. The three login keys default to empty, so a
/// partly written `[github]` section is reported by [`Config::validate`]
/// rather than as a serde error.
#[derive(Clone, Deserialize)]
pub struct GithubConfig {
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub client_secret: String,
    #[serde(default)]
    pub org: String,
    #[serde(default = "default_role_check_interval_secs")]
    pub role_check_interval_secs: u64,
    #[serde(default = "default_outage_grace_secs")]
    pub outage_grace_secs: u64,
    #[serde(default = "default_github_web_url")]
    pub web_url: Url,
    #[serde(default = "default_github_api_url")]
    pub api_url: Url,
}

impl fmt::Debug for GithubConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GithubConfig")
            .field("client_id", &self.client_id)
            .field("client_secret", &"<redacted>")
            .field("org", &self.org)
            .field("role_check_interval_secs", &self.role_check_interval_secs)
            .field("outage_grace_secs", &self.outage_grace_secs)
            .field("web_url", &self.web_url)
            .field("api_url", &self.api_url)
            .finish()
    }
}

impl GithubConfig {
    /// Whether all three login keys (`client_id`, `client_secret`, `org`) are set.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        !self.client_id.is_empty() && !self.client_secret.is_empty() && !self.org.is_empty()
    }

    /// Canonical identifier of the configured GitHub authority and org. Cached
    /// memberships are bound to this value so changing org or endpoints forces
    /// re-confirmation before any old grant is served.
    #[must_use]
    pub fn authority(&self) -> String {
        format!(
            "{}|{}|{}|{}",
            self.api_url.as_str().trim_end_matches('/'),
            self.web_url.as_str().trim_end_matches('/'),
            self.client_id,
            self.org.to_ascii_lowercase(),
        )
    }

    /// The login keys that are still empty, in the order the docs list them.
    fn missing_keys(&self) -> Vec<&'static str> {
        [
            ("client_id", &self.client_id),
            ("client_secret", &self.client_secret),
            ("org", &self.org),
        ]
        .into_iter()
        .filter(|(_, value)| value.is_empty())
        .map(|(name, _)| name)
        .collect()
    }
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
            .field("github", &self.github)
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

fn default_role_check_interval_secs() -> u64 {
    DEFAULT_ROLE_CHECK_INTERVAL_SECS
}

fn default_outage_grace_secs() -> u64 {
    DEFAULT_OUTAGE_GRACE_SECS
}

fn default_github_web_url() -> Url {
    Url::parse(DEFAULT_GITHUB_WEB_URL).expect("built-in GitHub web URL is valid")
}

fn default_github_api_url() -> Url {
    Url::parse(DEFAULT_GITHUB_API_URL).expect("built-in GitHub API URL is valid")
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
        Ok(figment
            .merge(Env::prefixed("CURATOR_"))
            // `CURATOR_GITHUB_CLIENT_ID` and the other keys nest under [github].
            .merge(Env::prefixed("CURATOR_GITHUB_").map(|key| format!("github.{key}").into()))
            .extract()?)
    }

    /// The active `[github]` configuration, only when all three login keys are set.
    /// Shared as the single definition of GitHub sign-in being enabled across
    /// validation, method discovery and authorization.
    #[must_use]
    pub fn enabled_github(&self) -> Option<&GithubConfig> {
        self.github.as_ref().filter(|github| github.is_complete())
    }

    /// Check that the server has a way to sign in: `admin_password`, or the
    /// full `[github]` login. A partly written `[github]` section is an error
    /// even when `admin_password` is set.
    ///
    /// # Errors
    ///
    /// Returns an error naming the missing settings when neither login method
    /// is configured, or when `[github]` has only some of its keys.
    pub fn validate(&self) -> anyhow::Result<()> {
        let github_missing = self
            .github
            .as_ref()
            .map_or_else(Vec::new, GithubConfig::missing_keys);
        let github_complete = self.enabled_github().is_some();
        // Some login keys set, but not all: an error even with a password.
        if !github_missing.is_empty() && github_missing.len() < GITHUB_LOGIN_KEYS {
            anyhow::bail!(
                "[github] is only partly configured: missing {}. Set client_id, client_secret \
                 and org together (CURATOR_GITHUB_CLIENT_ID, CURATOR_GITHUB_CLIENT_SECRET, \
                 CURATOR_GITHUB_ORG), or remove the [github] section.",
                github_missing.join(", ")
            );
        }
        if !github_complete && self.admin_password.is_none() {
            anyhow::bail!(
                "no login method is configured: set admin_password (CURATOR_ADMIN_PASSWORD), \
                 or set client_id, client_secret and org in [github] (CURATOR_GITHUB_CLIENT_ID, \
                 CURATOR_GITHUB_CLIENT_SECRET, CURATOR_GITHUB_ORG)"
            );
        }
        Ok(())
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
            github: None,
        }
    }

    fn github(client_id: &str, client_secret: &str, org: &str) -> GithubConfig {
        GithubConfig {
            client_id: client_id.to_owned(),
            client_secret: client_secret.to_owned(),
            org: org.to_owned(),
            role_check_interval_secs: DEFAULT_ROLE_CHECK_INTERVAL_SECS,
            outage_grace_secs: DEFAULT_OUTAGE_GRACE_SECS,
            web_url: default_github_web_url(),
            api_url: default_github_api_url(),
        }
    }

    fn validation_error(config: &Config) -> String {
        format!("{:#}", config.validate().expect_err("validation fails"))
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

    #[test]
    fn debug_redacts_github_client_secret() {
        let mut config = config("postgres://localhost/curator", None);
        config.github = Some(github("Iv1.public", "gh-secret-value", "acme"));
        let debug = format!("{config:?}");
        assert!(!debug.contains("gh-secret-value"), "{debug}");
        assert!(debug.contains("Iv1.public"), "{debug}");
    }

    #[test]
    fn validate_accepts_password_login() {
        let config = config("postgres://localhost/curator", Some("pw"));
        config.validate().expect("password login is enough");
    }

    #[test]
    fn validate_accepts_complete_github_login() {
        let mut config = config("postgres://localhost/curator", None);
        config.github = Some(github("Iv1.public", "secret", "acme"));
        config.validate().expect("GitHub login is enough");
    }

    #[test]
    fn validate_refuses_without_any_login_method() {
        let message = validation_error(&config("postgres://localhost/curator", None));
        assert!(message.contains("admin_password"), "{message}");
        assert!(message.contains("[github]"), "{message}");
        for key in ["client_id", "client_secret", "org"] {
            assert!(message.contains(key), "{message}");
        }
    }

    #[test]
    fn validate_refuses_partial_github_even_with_password() {
        let mut config = config("postgres://localhost/curator", Some("pw"));
        config.github = Some(github("Iv1.public", "", ""));
        let message = validation_error(&config);
        assert!(message.contains("client_secret"), "{message}");
        assert!(message.contains("org"), "{message}");
    }

    #[test]
    fn validate_refuses_partial_github_alone() {
        let mut config = config("postgres://localhost/curator", None);
        config.github = Some(github("", "secret", ""));
        let message = validation_error(&config);
        assert!(message.contains("client_id"), "{message}");
        assert!(message.contains("org"), "{message}");
    }

    #[test]
    fn enabled_github_requires_all_three_login_keys() {
        let mut cfg = config("postgres://localhost/curator", Some("pw"));
        cfg.github = Some(github("", "", ""));
        cfg.validate()
            .expect("all-empty [github] with password fallback validates");
        assert!(cfg.enabled_github().is_none());

        cfg.github = Some(github("Iv1.public", "secret", "Acme"));
        assert!(cfg.enabled_github().is_some());
        assert_eq!(
            github("Iv1.public", "secret", "Acme").authority(),
            github("Iv1.public", "secret", "acme").authority()
        );
        assert_ne!(
            github("Iv1.public", "secret", "acme").authority(),
            github("Iv1.public", "secret", "other").authority()
        );
    }
}
