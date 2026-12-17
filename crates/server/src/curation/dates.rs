//! Publish dates for cached versions. The sparse index carries no dates, so a
//! remote repo asks the crates.io API once per crate, and stores each
//! version's `created_at` in `crate_versions.published_at`. When the lookup
//! fails, the date stays unknown and `immature` falls back to first-seen time.

use std::time::Duration;

use anyhow::Result;
use chrono::{DateTime, Utc};
use curator_core::api::RemoteSettings;
use serde::Deserialize;
use sqlx::PgPool;
use url::Url;

use crate::{
    config::Config,
    repos::model::{DEFAULT_UPSTREAM_INDEX_URL, RepoRow},
    state::AppState,
};

/// The crates.io API, used when the config does not name another.
const DEFAULT_CRATES_IO_API_URL: &str = "https://crates.io";
/// The identifying User-Agent that the crates.io crawler policy asks for.
const USER_AGENT_NAME: &str = "curator";
/// The `published_source` recorded for dates from the crates.io API.
const SOURCE_CRATES_IO: &str = "crates_io";

/// The part of `GET /api/v1/crates/{name}` that carries version dates.
#[derive(Debug, Deserialize)]
struct CrateResponse {
    versions: Vec<ApiVersion>,
}

#[derive(Debug, Deserialize)]
struct ApiVersion {
    num: String,
    created_at: DateTime<Utc>,
}

/// Fills in the publish dates of a crate's cached versions that lack one.
///
/// Does nothing unless the lookup applies: the config names a crates.io API,
/// or the repo's upstream is index.crates.io. The lookup is single-flighted
/// per crate, so concurrent callers share one request.
///
/// Never fails. Every failure, whether of the lookup or of a database query,
/// is logged and leaves the dates unknown, so the index request that caused
/// the lookup is still served. The index is already stored when this runs.
///
/// # Errors
///
/// Always returns `Ok(())`. The `Result` is kept so callers keep the same
/// contract if a failure ever needs to reach them.
pub async fn ensure_dates(state: &AppState, repo: &RepoRow, name_lower: &str) -> Result<()> {
    if let Err(err) = fill_missing(state, repo, name_lower).await {
        tracing::warn!(
            crate_name = name_lower,
            error = %err,
            "publish dates not stored, dates stay unknown"
        );
    }
    Ok(())
}

/// The lookup and the update behind [`ensure_dates`], with failures returned.
async fn fill_missing(state: &AppState, repo: &RepoRow, name_lower: &str) -> Result<()> {
    let Some(api) = lookup_base(&state.config, &repo.remote_settings()) else {
        return Ok(());
    };
    if missing_dates(&state.pool, repo.id, name_lower)
        .await?
        .is_none()
    {
        return Ok(());
    }
    state
        .singleflight
        .run(
            (repo.id, format!("dates/{name_lower}")),
            fill_dates(state, repo, name_lower, &api),
        )
        .await
}

/// The API base to ask for dates, or `None` when no lookup applies. An
/// explicit `crates_io_api_url` always applies. Otherwise only an upstream of
/// index.crates.io does, since other registries have no such API.
fn lookup_base(config: &Config, settings: &RemoteSettings) -> Option<Url> {
    if let Some(url) = &config.crates_io_api_url {
        return Some(url.clone());
    }
    if settings.upstream_index_url == DEFAULT_UPSTREAM_INDEX_URL {
        return Some(Url::parse(DEFAULT_CRATES_IO_API_URL).expect("built-in crates.io API URL"));
    }
    None
}

/// Asks the API for the dates of the crate's undated versions and stores them.
/// Runs under the single-flight lock, so it checks again which versions are
/// still undated.
async fn fill_dates(state: &AppState, repo: &RepoRow, name_lower: &str, api: &Url) -> Result<()> {
    let Some((name, _)) = missing_dates(&state.pool, repo.id, name_lower).await? else {
        return Ok(());
    };
    let Some(versions) = fetch_versions(&state.config, api, &name).await else {
        return Ok(());
    };

    let mut tx = state.pool.begin().await?;
    for version in &versions {
        sqlx::query(
            "UPDATE crate_versions cv SET published_at = $1, published_source = $2 \
             FROM crates c \
             WHERE cv.crate_id = c.id AND c.repo_id = $3 AND c.name_lower = $4 \
             AND cv.version = $5 AND cv.published_at IS NULL",
        )
        .bind(version.created_at)
        .bind(SOURCE_CRATES_IO)
        .bind(repo.id)
        .bind(name_lower)
        .bind(&version.num)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// The crate's stored name and its versions that lack a publish date, or
/// `None` when every version has one, or the crate is not cached.
async fn missing_dates(
    pool: &PgPool,
    repo_id: i64,
    name_lower: &str,
) -> Result<Option<(String, Vec<String>)>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT c.name, cv.version FROM crate_versions cv JOIN crates c ON c.id = cv.crate_id \
         WHERE c.repo_id = $1 AND c.name_lower = $2 AND cv.published_at IS NULL \
         ORDER BY cv.version",
    )
    .bind(repo_id)
    .bind(name_lower)
    .fetch_all(pool)
    .await?;
    let Some((name, _)) = rows.first() else {
        return Ok(None);
    };
    let name = name.clone();
    Ok(Some((
        name,
        rows.into_iter().map(|(_, vers)| vers).collect(),
    )))
}

/// The API's versions of `name`, or `None` after logging why the lookup failed.
async fn fetch_versions(config: &Config, api: &Url, name: &str) -> Option<Vec<ApiVersion>> {
    // Boxed: the HTTP client's future is large, and it would otherwise enlarge
    // every index request that reaches the lookup.
    match Box::pin(request_versions(config, api, name)).await {
        Ok(versions) => Some(versions),
        Err(err) => {
            tracing::warn!(
                crate_name = name,
                error = %err,
                "publish date lookup failed, dates stay unknown"
            );
            None
        }
    }
}

async fn request_versions(config: &Config, api: &Url, name: &str) -> Result<Vec<ApiVersion>> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(config.publish_date_timeout_secs))
        .build()?;
    let url = format!(
        "{}/api/v1/crates/{name}",
        api.as_str().trim_end_matches('/')
    );
    let body: CrateResponse = client
        .get(url)
        .header(reqwest::header::USER_AGENT, USER_AGENT_NAME)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(body.versions)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(upstream_index_url: &str) -> RemoteSettings {
        RemoteSettings {
            upstream_index_url: upstream_index_url.to_owned(),
            metadata_ttl_secs: 600,
            negative_ttl_secs: 300,
            mirror_upstream_yanks: true,
        }
    }

    fn config(api: Option<&str>) -> Config {
        Config {
            database_url: String::new(),
            listen_addr: "127.0.0.1:0".parse().expect("listen addr"),
            public_url: None,
            data_dir: "data".into(),
            static_dir: None,
            max_publish_bytes: 1,
            upstream_timeout_secs: 1,
            advisory_db_url: Url::parse("https://advisory-db.invalid/tar.gz").expect("valid URL"),
            advisory_sync_interval_secs: 0,
            crates_io_api_url: api.map(|u| Url::parse(u).expect("valid URL")),
            publish_date_timeout_secs: 3,
            admin_password: None,
            github: None,
        }
    }

    #[test]
    fn lookup_applies_to_crates_io_or_an_explicit_api() {
        let crates_io = settings(DEFAULT_UPSTREAM_INDEX_URL);
        let mirror = settings("https://mirror.example/");
        assert_eq!(
            lookup_base(&config(None), &crates_io).map(String::from),
            Some("https://crates.io/".to_owned())
        );
        assert_eq!(lookup_base(&config(None), &mirror), None);
        assert_eq!(
            lookup_base(&config(Some("http://127.0.0.1:9/")), &mirror).map(String::from),
            Some("http://127.0.0.1:9/".to_owned())
        );
    }
}
