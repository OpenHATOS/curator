//! HTTP client for the upstream sparse index and its crate download host.
//!
//! Every error the client returns is an [`UpstreamError`]. That covers
//! network failures, 5xx and 429 responses. A 404 or 410 is an answer, not an
//! error: see [`UpstreamIndex::NotFound`] and the `Option` from
//! [`Upstream::fetch_crate`].

use std::{
    io,
    sync::Arc,
    time::{Duration, Instant},
};

use bytes::Bytes;
use curator_core::name::index_path;
use dashmap::DashMap;
use futures::{StreamExt, stream::BoxStream};
use reqwest::{StatusCode, header};
use serde::Deserialize;
use url::Url;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const DL_TEMPLATE_TTL: Duration = Duration::from_hours(1);

/// A failure to reach the upstream, or an upstream answer that is not usable.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct UpstreamError(String);

impl UpstreamError {
    fn status(status: StatusCode) -> Self {
        Self(format!("upstream returned {status}"))
    }
}

impl From<reqwest::Error> for UpstreamError {
    fn from(err: reqwest::Error) -> Self {
        Self(err.without_url().to_string())
    }
}

/// A failure while reading a crate body from the upstream, after the status
/// line was already accepted. Carried inside an [`io::Error`] so callers can
/// tell it apart from a failure to write the blob.
#[derive(Debug, thiserror::Error)]
#[error("upstream download interrupted: {0}")]
pub struct UpstreamBodyError(String);

/// Whether an I/O error came from the upstream body rather than local storage.
#[must_use]
pub fn is_upstream_body_error(err: &io::Error) -> bool {
    err.get_ref()
        .and_then(|inner| inner.downcast_ref::<UpstreamBodyError>())
        .is_some()
}

/// The result of a conditional request for one crate's index file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamIndex {
    /// A new body, with the validators to send on the next request.
    Modified {
        body: String,
        etag: Option<String>,
        last_modified: Option<String>,
    },
    /// The cached body is still current (304).
    NotModified,
    /// The upstream has no such crate (404 or 410).
    NotFound,
}

#[derive(Deserialize)]
struct ConfigJson {
    dl: String,
}

/// Client for the upstream registry. Cheap to clone; clones share the
/// download-template cache and the connection pool.
#[derive(Debug, Clone)]
pub struct Upstream {
    client: reqwest::Client,
    /// `dl` template from `config.json`, keyed by index URL, with its fetch time.
    dl_templates: Arc<DashMap<String, (Instant, String)>>,
}

impl Upstream {
    /// Build the client. `timeout_secs` bounds the whole request, body included.
    ///
    /// # Errors
    ///
    /// Returns an error if the HTTP client cannot be constructed.
    pub fn new(timeout_secs: u64) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(Duration::from_secs(timeout_secs))
            .user_agent(concat!("curator/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            client,
            dl_templates: Arc::new(DashMap::new()),
        })
    }

    /// Fetch the index file of one crate, conditionally when validators are
    /// given.
    ///
    /// # Errors
    ///
    /// Returns [`UpstreamError`] on network failure, 5xx or 429.
    pub async fn fetch_index(
        &self,
        index_url: &Url,
        name_lower: &str,
        etag: Option<&str>,
        last_modified: Option<&str>,
    ) -> Result<UpstreamIndex, UpstreamError> {
        let mut request = self.client.get(join(index_url, &index_path(name_lower)));
        if let Some(etag) = etag {
            request = request.header(header::IF_NONE_MATCH, etag);
        }
        if let Some(last_modified) = last_modified {
            request = request.header(header::IF_MODIFIED_SINCE, last_modified);
        }
        let response = request.send().await?;
        match response.status() {
            StatusCode::OK => {
                let etag = header_text(&response, header::ETAG);
                let last_modified = header_text(&response, header::LAST_MODIFIED);
                let body = response.text().await?;
                Ok(UpstreamIndex::Modified {
                    body,
                    etag,
                    last_modified,
                })
            }
            StatusCode::NOT_MODIFIED => Ok(UpstreamIndex::NotModified),
            StatusCode::NOT_FOUND | StatusCode::GONE => Ok(UpstreamIndex::NotFound),
            status => Err(UpstreamError::status(status)),
        }
    }

    /// The `dl` template from the upstream `config.json`, cached for an hour.
    ///
    /// # Errors
    ///
    /// Returns [`UpstreamError`] when `config.json` cannot be fetched or parsed.
    pub async fn dl_template(&self, index_url: &Url) -> Result<String, UpstreamError> {
        let key = index_url.as_str().to_owned();
        let cached = self
            .dl_templates
            .get(&key)
            .filter(|entry| entry.0.elapsed() < DL_TEMPLATE_TTL)
            .map(|entry| entry.1.clone());
        if let Some(template) = cached {
            return Ok(template);
        }
        let config: ConfigJson = self
            .client
            .get(join(index_url, "config.json"))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        self.dl_templates
            .insert(key, (Instant::now(), config.dl.clone()));
        Ok(config.dl)
    }

    /// Open a `.crate` download. `None` means the upstream has no such file.
    /// Body read failures surface as [`UpstreamBodyError`] inside the stream.
    ///
    /// # Errors
    ///
    /// Returns [`UpstreamError`] on network failure, 5xx or 429.
    pub async fn fetch_crate(
        &self,
        url: &str,
    ) -> Result<Option<BoxStream<'static, io::Result<Bytes>>>, UpstreamError> {
        let response = self.client.get(url).send().await?;
        match response.status() {
            StatusCode::OK => {
                let body = response
                    .bytes_stream()
                    .map(|chunk| {
                        chunk.map_err(|err| {
                            io::Error::other(UpstreamBodyError(err.without_url().to_string()))
                        })
                    })
                    .boxed();
                Ok(Some(body))
            }
            StatusCode::NOT_FOUND | StatusCode::GONE => Ok(None),
            status => Err(UpstreamError::status(status)),
        }
    }
}

/// Expands a crate download template from upstream `config.json`.
///
/// The markers `{crate}`, `{version}`, `{prefix}`, `{lowerprefix}` and
/// `{sha256-checksum}` are replaced. `{prefix}` is the index directory of
/// `name` as given, and `{lowerprefix}` the same for the lowercased name. A
/// template without any marker gets `/{crate}/{version}/download` appended.
#[must_use]
pub fn download_url(template: &str, name: &str, vers: &str, cksum: &str) -> String {
    const MARKERS: [&str; 5] = [
        "{crate}",
        "{version}",
        "{prefix}",
        "{lowerprefix}",
        "{sha256-checksum}",
    ];
    if MARKERS.iter().any(|marker| template.contains(marker)) {
        let full = index_path(name);
        let lower_full = index_path(&name.to_ascii_lowercase());
        let prefix = index_dir(&full);
        let lower_prefix = index_dir(&lower_full);
        template
            .replace("{crate}", name)
            .replace("{version}", vers)
            .replace("{lowerprefix}", lower_prefix)
            .replace("{prefix}", prefix)
            .replace("{sha256-checksum}", cksum)
    } else {
        format!("{}/{name}/{vers}/download", template.trim_end_matches('/'))
    }
}

/// `path` without its last segment: the directory part of an index path.
fn index_dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Appends `rel` to `base`, making sure exactly one `/` separates them.
fn join(base: &Url, rel: &str) -> String {
    let base = base.as_str();
    if base.ends_with('/') {
        format!("{base}{rel}")
    } else {
        format!("{base}/{rel}")
    }
}

fn header_text(response: &reqwest::Response, name: header::HeaderName) -> Option<String> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_url_markers() {
        let template = "https://x/{crate}/{version}/{prefix}/{lowerprefix}/{sha256-checksum}";
        assert_eq!(
            download_url(template, "Serde", "1.0.0", "abc"),
            "https://x/Serde/1.0.0/Se/rd/se/rd/abc"
        );
        assert_eq!(
            download_url("https://x/crates", "Serde", "1.0.0", "abc"),
            "https://x/crates/Serde/1.0.0/download"
        );
    }

    #[test]
    fn download_url_short_names_use_one_and_two_prefixes() {
        assert_eq!(
            download_url("https://x/{prefix}/{crate}", "a", "1.0.0", "abc"),
            "https://x/1/a"
        );
        assert_eq!(
            download_url("https://x/{prefix}/{crate}", "ab", "1.0.0", "abc"),
            "https://x/2/ab"
        );
    }
}
