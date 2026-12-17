//! Server configuration, loaded from an optional TOML file and `CURATOR_*`
//! environment variables. A plain `DATABASE_URL` is also accepted.

use std::{fmt, net::SocketAddr, path::Path, path::PathBuf};

use figment::{
    Figment,
    providers::{Env, Format, Serialized, Toml},
};
use hkdf::Hkdf;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use url::Url;

const DEFAULT_MAX_PUBLISH_BYTES: usize = 10 * 1024 * 1024;
const DEFAULT_UPSTREAM_TIMEOUT_SECS: u64 = 30;
const DEFAULT_ROLE_CHECK_INTERVAL_SECS: u64 = 3600;
const DEFAULT_OUTAGE_GRACE_SECS: u64 = 86400;
const DEFAULT_GITHUB_WEB_URL: &str = "https://github.com";
const DEFAULT_GITHUB_API_URL: &str = "https://api.github.com";
const DEFAULT_ADVISORY_DB_URL: &str =
    "https://codeload.github.com/rustsec/advisory-db/tar.gz/refs/heads/main";
const DEFAULT_ADVISORY_SYNC_INTERVAL_SECS: u64 = 21600;
const DEFAULT_PUBLISH_DATE_TIMEOUT_SECS: u64 = 3;
const DEFAULT_PUBLISH_DATE_MIN_INTERVAL_MS: u64 = 1000;
const DEFAULT_CRATES_IO_USER_AGENT: &str = "curator";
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
    /// Where the `RustSec` advisory database tarball is fetched from.
    #[serde(default = "default_advisory_db_url")]
    pub advisory_db_url: Url,
    /// Seconds between advisory syncs. `0` disables the sync loop.
    #[serde(default = "default_advisory_sync_interval_secs")]
    pub advisory_sync_interval_secs: u64,
    /// crates.io API used for publish dates. `None` uses the built-in
    /// `https://crates.io`, and only for upstreams that are crates.io.
    #[serde(default)]
    pub crates_io_api_url: Option<Url>,
    /// How long one publish-date lookup may take before it is abandoned.
    #[serde(default = "default_publish_date_timeout_secs")]
    pub publish_date_timeout_secs: u64,
    /// Minimum milliseconds between the starts of two publish-date lookups.
    /// Lookups never overlap. Tests set `0`.
    #[serde(default = "default_publish_date_min_interval_ms")]
    pub publish_date_min_interval_ms: u64,
    /// The User-Agent sent to the crates.io API. Its crawler policy asks for
    /// identifying contact details here.
    #[serde(default = "default_crates_io_user_agent")]
    pub crates_io_user_agent: String,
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

    /// Canonical identifier of the configured GitHub credential issuer and
    /// app credentials (`api_url`, `web_url`, `client_id`, and a keyed digest of
    /// `client_secret`). Changing this requires fresh sign-in without sending
    /// old tokens to the new endpoint.
    ///
    /// # Panics
    ///
    /// Never: 32 bytes is a valid HKDF-SHA256 output length.
    #[must_use]
    pub fn issuer_key(&self) -> String {
        let hkdf = Hkdf::<Sha256>::new(None, self.client_secret.as_bytes());
        let mut secret_fp = [0_u8; 32];
        hkdf.expand(b"curator/github-authority", &mut secret_fp)
            .expect("32 bytes is a valid HKDF-SHA256 output length");

        let api = normalize_endpoint(&self.api_url);
        let web = normalize_endpoint(&self.web_url);
        let mut hasher = Sha256::new();
        hasher.update(b"curator/github-issuer/v1\0");
        for field in [
            api.as_bytes(),
            web.as_bytes(),
            self.client_id.as_bytes(),
            &secret_fp,
        ] {
            hasher.update((field.len() as u64).to_le_bytes());
            hasher.update(field);
        }
        hex::encode(hasher.finalize())
    }

    /// Canonical identifier of the configured GitHub authority and org. Cached
    /// memberships are bound to this value so changing org, endpoints, or
    /// client credentials forces re-confirmation before any old grant is served.
    #[must_use]
    pub fn authority(&self) -> String {
        format!("{}|{}", self.issuer_key(), self.org.to_ascii_lowercase())
    }

    /// Whether two authority bindings share the same credential issuer and
    /// app credentials (differing at most in `org`).
    #[must_use]
    pub fn same_issuer(stored_authority: &str, current_authority: &str) -> bool {
        matches!(
            (stored_authority.split_once('|'), current_authority.split_once('|')),
            (Some((stored_issuer, _)), Some((current_issuer, _)))
                if stored_issuer == current_issuer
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

/// Normalizes an endpoint URL the same way [`crate::github::Client`] joins
/// paths, removing at most one trailing empty path segment so distinct
/// endpoint paths never share a binding.
fn normalize_endpoint(url: &Url) -> String {
    crate::github::client::join_path(url, &["curator"])
        .map_or_else(|| url.as_str().to_owned(), String::from)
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
            .field("advisory_db_url", &self.advisory_db_url)
            .field(
                "advisory_sync_interval_secs",
                &self.advisory_sync_interval_secs,
            )
            .field("crates_io_api_url", &self.crates_io_api_url)
            .field("publish_date_timeout_secs", &self.publish_date_timeout_secs)
            .field(
                "publish_date_min_interval_ms",
                &self.publish_date_min_interval_ms,
            )
            .field("crates_io_user_agent", &self.crates_io_user_agent)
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

fn default_advisory_db_url() -> Url {
    Url::parse(DEFAULT_ADVISORY_DB_URL).expect("built-in advisory database URL is valid")
}

fn default_advisory_sync_interval_secs() -> u64 {
    DEFAULT_ADVISORY_SYNC_INTERVAL_SECS
}

fn default_publish_date_timeout_secs() -> u64 {
    DEFAULT_PUBLISH_DATE_TIMEOUT_SECS
}

fn default_publish_date_min_interval_ms() -> u64 {
    DEFAULT_PUBLISH_DATE_MIN_INTERVAL_MS
}

fn default_crates_io_user_agent() -> String {
    DEFAULT_CRATES_IO_USER_AGENT.to_owned()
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
            advisory_db_url: default_advisory_db_url(),
            advisory_sync_interval_secs: DEFAULT_ADVISORY_SYNC_INTERVAL_SECS,
            crates_io_api_url: None,
            publish_date_timeout_secs: DEFAULT_PUBLISH_DATE_TIMEOUT_SECS,
            publish_date_min_interval_ms: DEFAULT_PUBLISH_DATE_MIN_INTERVAL_MS,
            crates_io_user_agent: DEFAULT_CRATES_IO_USER_AGENT.to_owned(),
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

    #[test]
    fn authority_changes_when_client_secret_rotates_and_never_embeds_secret() {
        let first = github("Iv1.public", "super-secret-alpha", "acme").authority();
        let second = github("Iv1.public", "super-secret-beta", "acme").authority();
        assert_ne!(first, second);
        assert!(!first.contains("super-secret-alpha"), "{first}");
        assert!(!second.contains("super-secret-beta"), "{second}");
    }

    #[test]
    fn authority_normalizes_endpoints_like_join_path() {
        let mut bare = github("Iv1.public", "secret", "acme");
        bare.api_url = Url::parse("https://api.github.com/v1").unwrap();
        bare.web_url = Url::parse("https://github.com/gh").unwrap();

        let mut single_slash = bare.clone();
        single_slash.api_url = Url::parse("https://api.github.com/v1/").unwrap();
        single_slash.web_url = Url::parse("https://github.com/gh/").unwrap();
        assert_eq!(bare.authority(), single_slash.authority());

        let mut double_api_slash = bare.clone();
        double_api_slash.api_url = Url::parse("https://api.github.com/v1//").unwrap();
        assert_ne!(single_slash.authority(), double_api_slash.authority());

        let mut double_web_slash = bare.clone();
        double_web_slash.web_url = Url::parse("https://github.com/gh//").unwrap();
        assert_ne!(single_slash.authority(), double_web_slash.authority());

        let mut root_bare = bare.clone();
        root_bare.api_url = Url::parse("https://api.github.com").unwrap();
        let mut root_single = bare.clone();
        root_single.api_url = Url::parse("https://api.github.com/").unwrap();
        let mut root_double = bare.clone();
        root_double.api_url = Url::parse("https://api.github.com//").unwrap();
        let mut root_triple = bare;
        root_triple.api_url = Url::parse("https://api.github.com///").unwrap();
        assert_eq!(root_bare.authority(), root_single.authority());
        assert_eq!(root_single.authority(), root_double.authority());
        assert_ne!(root_double.authority(), root_triple.authority());
    }
}
