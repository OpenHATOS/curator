//! Typed client for the curator admin API under `/api/v1/admin`, plus the
//! login and session routes under `/api/v1/auth`.

pub mod config;
mod error;
mod precedence;

use std::{fmt, time::Duration};

use curator_core::api::{
    AuditEntry, AuthMethods, BlockedVersionView, CrateDetail, CrateSummary, CreateRepo,
    CreateToken, CreateWaiver, CreatedToken, DependencyNode, DependentNode, Login, Me, Page, Repo,
    ResolveResult, RuleView, SetMembers, Settings, Stats, SyncOutcomeView, SyncStatusView,
    TokenInfo, UpdateRepo, UpdateRule, VerdictView, WaiverView, YankOverride,
};
use reqwest::{Method, RequestBuilder, Response, header};
use serde::de::DeserializeOwned;
use url::Url;

pub use error::ClientError;
use error::api_detail;
pub use precedence::precedence_warnings;

/// Name of the session cookie the server sets at login.
const SESSION_COOKIE: &str = "curator_session";

/// Connecting to a dead or blackholed host gives up after this long.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// A whole request, including reading the body, gives up after this long.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The HTTP client behind every request, with the timeouts above.
fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .build()
        .expect("HTTP client with static settings")
}

/// A client for one curator server, authenticated by a token or a session
/// cookie.
pub struct Client {
    http: reqwest::Client,
    base: Url,
    token: Option<String>,
    cookie: Option<String>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("base", &error::redacted_url(&self.base))
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("cookie", &self.cookie.as_ref().map(|_| "<redacted>"))
            .finish_non_exhaustive()
    }
}

impl Client {
    /// A client that sends `Authorization: Bearer <token>` when a token is given.
    #[must_use]
    pub fn new(base: Url, token: Option<String>) -> Self {
        Self {
            http: http_client(),
            base,
            token,
            cookie: None,
        }
    }

    /// A client that sends the session cookie from [`login`].
    #[must_use]
    pub fn with_cookie(base: Url, cookie: String) -> Self {
        Self {
            http: http_client(),
            base,
            token: None,
            cookie: Some(cookie),
        }
    }

    /// The URL of `segments` under the server's base URL. Each segment is
    /// percent-encoded, so a name cannot change the path.
    fn endpoint(&self, segments: &[&str]) -> Url {
        let mut url = self.base.clone();
        if let Ok(mut parts) = url.path_segments_mut() {
            parts.pop_if_empty().extend(segments);
        }
        url
    }

    fn request(&self, method: Method, segments: &[&str]) -> RequestBuilder {
        let mut builder = self.http.request(method, self.endpoint(segments));
        if let Some(token) = &self.token {
            builder = builder.bearer_auth(token);
        }
        if let Some(cookie) = &self.cookie {
            builder = builder.header(header::COOKIE, format!("{SESSION_COOKIE}={cookie}"));
        }
        builder
    }

    /// Sends a request and checks the status. A transport failure of any kind
    /// is `Unreachable`.
    async fn execute(&self, request: RequestBuilder) -> Result<Response, ClientError> {
        let response = request
            .send()
            .await
            .map_err(|source| self.unreachable(source))?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        Err(match status.as_u16() {
            401 => ClientError::Unauthorized,
            403 => ClientError::Forbidden,
            code => {
                let body = response
                    .text()
                    .await
                    .map_err(|source| self.unreachable(source))?;
                ClientError::Api {
                    status: code,
                    detail: api_detail(code, &body),
                }
            }
        })
    }

    async fn json<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T, ClientError> {
        let response = self.execute(request).await?;
        let text = response
            .text()
            .await
            .map_err(|source| self.unreachable(source))?;
        serde_json::from_str(&text).map_err(|err| ClientError::Decode(err.to_string()))
    }

    async fn no_content(&self, request: RequestBuilder) -> Result<(), ClientError> {
        self.execute(request).await.map(drop)
    }

    fn unreachable(&self, source: reqwest::Error) -> ClientError {
        ClientError::Unreachable {
            url: error::redacted_url(&self.base),
            source,
        }
    }

    /// `GET /api/v1/admin/repos`: every repo, by name.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`]; see the variants for what each means.
    pub async fn list_repos(&self) -> Result<Vec<Repo>, ClientError> {
        self.json(self.request(Method::GET, &["api", "v1", "admin", "repos"]))
            .await
    }

    /// `GET /api/v1/admin/repos/{name}`.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`]; a missing repo is `Api` with status 404.
    pub async fn get_repo(&self, name: &str) -> Result<Repo, ClientError> {
        self.json(self.request(Method::GET, &["api", "v1", "admin", "repos", name]))
            .await
    }

    /// `POST /api/v1/admin/repos`.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`]; a duplicate name is `Api` with status 409.
    pub async fn create_repo(&self, body: &CreateRepo) -> Result<Repo, ClientError> {
        self.json(
            self.request(Method::POST, &["api", "v1", "admin", "repos"])
                .json(body),
        )
        .await
    }

    /// `PATCH /api/v1/admin/repos/{name}`: change a repo's settings.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`].
    pub async fn update_repo(&self, name: &str, body: &UpdateRepo) -> Result<Repo, ClientError> {
        self.json(
            self.request(Method::PATCH, &["api", "v1", "admin", "repos", name])
                .json(body),
        )
        .await
    }

    /// `DELETE /api/v1/admin/repos/{name}`.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`].
    pub async fn delete_repo(&self, name: &str) -> Result<(), ClientError> {
        self.no_content(self.request(Method::DELETE, &["api", "v1", "admin", "repos", name]))
            .await
    }

    /// `PUT /api/v1/admin/repos/{name}/members`: replaces a virtual repo's
    /// ordered member list.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`]; an unknown or invalid member is `Api` with status 400.
    pub async fn set_members(&self, name: &str, members: &[String]) -> Result<Repo, ClientError> {
        let body = SetMembers {
            members: members.to_vec(),
        };
        self.json(
            self.request(
                Method::PUT,
                &["api", "v1", "admin", "repos", name, "members"],
            )
            .json(&body),
        )
        .await
    }

    /// `GET /api/v1/admin/crates`: crate names across repos.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`].
    pub async fn search_crates(
        &self,
        q: Option<&str>,
        repo: Option<&str>,
        page: Option<u32>,
        per_page: Option<u32>,
    ) -> Result<Page<CrateSummary>, ClientError> {
        let mut query: Vec<(&str, String)> = Vec::new();
        if let Some(q) = q {
            query.push(("q", q.to_owned()));
        }
        if let Some(repo) = repo {
            query.push(("repo", repo.to_owned()));
        }
        push_page(&mut query, page, per_page);
        self.json(
            self.request(Method::GET, &["api", "v1", "admin", "crates"])
                .query(&query),
        )
        .await
    }

    /// `GET /api/v1/admin/repos/{repo}/crates/{name}`: one crate and its versions.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`]; an unknown crate is `Api` with status 404.
    pub async fn crate_detail(&self, repo: &str, name: &str) -> Result<CrateDetail, ClientError> {
        self.json(self.request(
            Method::GET,
            &["api", "v1", "admin", "repos", repo, "crates", name],
        ))
        .await
    }

    /// `PUT .../versions/{vers}/yank-override`. `None` clears the override.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`].
    pub async fn set_yank_override(
        &self,
        repo: &str,
        name: &str,
        vers: &str,
        yanked: Option<bool>,
    ) -> Result<(), ClientError> {
        let body = YankOverride { yanked };
        self.no_content(
            self.request(
                Method::PUT,
                &[
                    "api",
                    "v1",
                    "admin",
                    "repos",
                    repo,
                    "crates",
                    name,
                    "versions",
                    vers,
                    "yank-override",
                ],
            )
            .json(&body),
        )
        .await
    }

    /// `DELETE .../crates/{name}/versions/{vers}`: deletes one version of a
    /// local crate. Blobs stay on disk.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`].
    pub async fn delete_version(
        &self,
        repo: &str,
        name: &str,
        vers: &str,
    ) -> Result<(), ClientError> {
        self.no_content(self.request(
            Method::DELETE,
            &[
                "api", "v1", "admin", "repos", repo, "crates", name, "versions", vers,
            ],
        ))
        .await
    }

    /// `DELETE .../crates/{name}`: releases a crate name from a local repo,
    /// deleting all of its versions.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`].
    pub async fn release_name(&self, repo: &str, name: &str) -> Result<(), ClientError> {
        self.no_content(self.request(
            Method::DELETE,
            &["api", "v1", "admin", "repos", repo, "crates", name],
        ))
        .await
    }

    /// `GET /api/v1/admin/resolve/{virtual}/{crate}`: what each member of a
    /// virtual repo reports for a crate name.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`].
    pub async fn resolve(
        &self,
        virtual_repo: &str,
        name: &str,
    ) -> Result<ResolveResult, ClientError> {
        self.json(self.request(
            Method::GET,
            &["api", "v1", "admin", "resolve", virtual_repo, name],
        ))
        .await
    }

    /// `GET /api/v1/admin/tokens`.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`].
    pub async fn list_tokens(&self) -> Result<Vec<TokenInfo>, ClientError> {
        self.json(self.request(Method::GET, &["api", "v1", "admin", "tokens"]))
            .await
    }

    /// `POST /api/v1/admin/tokens`. The secret is in the result and is not
    /// returned again.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`].
    pub async fn create_token(&self, body: &CreateToken) -> Result<CreatedToken, ClientError> {
        self.json(
            self.request(Method::POST, &["api", "v1", "admin", "tokens"])
                .json(body),
        )
        .await
    }

    /// `DELETE /api/v1/admin/tokens/{id}`.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`].
    pub async fn revoke_token(&self, id: i64) -> Result<(), ClientError> {
        let id = id.to_string();
        self.no_content(self.request(Method::DELETE, &["api", "v1", "admin", "tokens", &id]))
            .await
    }

    /// `GET /api/v1/admin/settings`.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`].
    pub async fn get_settings(&self) -> Result<Settings, ClientError> {
        self.json(self.request(Method::GET, &["api", "v1", "admin", "settings"]))
            .await
    }

    /// `PUT /api/v1/admin/settings`.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`]; an invalid `public_url` is `Api` with status 400.
    pub async fn put_settings(&self, body: &Settings) -> Result<Settings, ClientError> {
        self.json(
            self.request(Method::PUT, &["api", "v1", "admin", "settings"])
                .json(body),
        )
        .await
    }

    /// `GET /api/v1/admin/stats`.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`].
    pub async fn stats(&self) -> Result<Stats, ClientError> {
        self.json(self.request(Method::GET, &["api", "v1", "admin", "stats"]))
            .await
    }

    /// `GET /api/v1/admin/audit`, newest first. `action` keeps one action only.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`].
    pub async fn audit(
        &self,
        page: Option<u32>,
        per_page: Option<u32>,
        action: Option<&str>,
    ) -> Result<Page<AuditEntry>, ClientError> {
        let mut query: Vec<(&str, String)> = Vec::new();
        push_page(&mut query, page, per_page);
        if let Some(action) = action {
            query.push(("action", action.to_owned()));
        }
        self.json(
            self.request(Method::GET, &["api", "v1", "admin", "audit"])
                .query(&query),
        )
        .await
    }

    /// `GET /api/v1/admin/curation/rules`: the five policy rules and their settings.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`].
    pub async fn list_curation_rules(&self) -> Result<Vec<RuleView>, ClientError> {
        self.json(self.request(Method::GET, &["api", "v1", "admin", "curation", "rules"]))
            .await
    }

    /// `PUT /api/v1/admin/curation/rules/{rule}`: replaces one rule's settings.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`]; an unknown mode or invalid parameters are `Api`
    /// with status 400.
    pub async fn update_curation_rule(
        &self,
        rule: &str,
        body: &UpdateRule,
    ) -> Result<RuleView, ClientError> {
        self.json(
            self.request(
                Method::PUT,
                &["api", "v1", "admin", "curation", "rules", rule],
            )
            .json(body),
        )
        .await
    }

    /// `GET /api/v1/admin/curation/waivers`. `repo` keeps one repo's waivers.
    /// Revoked and expired waivers are listed only when `include_inactive`.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`].
    pub async fn list_waivers(
        &self,
        repo: Option<&str>,
        include_inactive: bool,
    ) -> Result<Vec<WaiverView>, ClientError> {
        let mut query: Vec<(&str, String)> = Vec::new();
        if let Some(repo) = repo {
            query.push(("repo", repo.to_owned()));
        }
        if include_inactive {
            query.push(("include_inactive", "true".to_owned()));
        }
        self.json(
            self.request(Method::GET, &["api", "v1", "admin", "curation", "waivers"])
                .query(&query),
        )
        .await
    }

    /// `POST /api/v1/admin/curation/waivers`.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`]; a crate that is not cached is `Api` with status 404,
    /// and a blank reason or an unknown rule is status 400.
    pub async fn create_waiver(&self, body: &CreateWaiver) -> Result<WaiverView, ClientError> {
        self.json(
            self.request(Method::POST, &["api", "v1", "admin", "curation", "waivers"])
                .json(body),
        )
        .await
    }

    /// `DELETE /api/v1/admin/curation/waivers/{id}`: revokes a waiver.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`]; no active waiver with this id is `Api` with status 404.
    pub async fn revoke_waiver(&self, id: i64) -> Result<(), ClientError> {
        let id = id.to_string();
        self.no_content(self.request(
            Method::DELETE,
            &["api", "v1", "admin", "curation", "waivers", &id],
        ))
        .await
    }

    /// `GET /api/v1/admin/curation/evaluate`: the policy verdict for one
    /// cached version. Records nothing.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`]; a crate or version that is not cached is `Api`
    /// with status 404.
    pub async fn evaluate(
        &self,
        repo: &str,
        name: &str,
        version: &str,
    ) -> Result<VerdictView, ClientError> {
        let query = [("repo", repo), ("crate", name), ("version", version)];
        self.json(
            self.request(Method::GET, &["api", "v1", "admin", "curation", "evaluate"])
                .query(&query),
        )
        .await
    }

    /// `GET /api/v1/admin/curation/blocked`: cached versions an enforcing rule
    /// blocks, most recently blocked first. `repo` keeps one repo's versions.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`].
    pub async fn blocked(
        &self,
        repo: Option<&str>,
        page: Option<u32>,
    ) -> Result<Page<BlockedVersionView>, ClientError> {
        let mut query: Vec<(&str, String)> = Vec::new();
        if let Some(repo) = repo {
            query.push(("repo", repo.to_owned()));
        }
        push_page(&mut query, page, None);
        self.json(
            self.request(Method::GET, &["api", "v1", "admin", "curation", "blocked"])
                .query(&query),
        )
        .await
    }

    /// `GET /api/v1/admin/curation/advisories/status`: when the `RustSec`
    /// database was last synced.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`].
    pub async fn advisory_status(&self) -> Result<SyncStatusView, ClientError> {
        self.json(self.request(
            Method::GET,
            &["api", "v1", "admin", "curation", "advisories", "status"],
        ))
        .await
    }

    /// `POST /api/v1/admin/curation/advisories/sync`: fetches the `RustSec`
    /// advisory database now.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`]; a failed fetch is `Api` with status 503, and the
    /// stored advisories are kept.
    pub async fn sync_advisories(&self) -> Result<SyncOutcomeView, ClientError> {
        self.json(self.request(
            Method::POST,
            &["api", "v1", "admin", "curation", "advisories", "sync"],
        ))
        .await
    }

    /// `GET .../versions/{vers}/dependents?depth=`: cached versions that
    /// depend on this one. `depth` defaults to 3 on the server and is clamped
    /// to 1 to 10.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`]; an uncached crate or version is `Api` with status 404.
    pub async fn dependents(
        &self,
        repo: &str,
        name: &str,
        vers: &str,
        depth: Option<u32>,
    ) -> Result<Vec<DependentNode>, ClientError> {
        let query: Vec<(&str, String)> = depth
            .map(|d| ("depth", d.to_string()))
            .into_iter()
            .collect();
        self.json(
            self.request(
                Method::GET,
                &[
                    "api",
                    "v1",
                    "admin",
                    "repos",
                    repo,
                    "crates",
                    name,
                    "versions",
                    vers,
                    "dependents",
                ],
            )
            .query(&query),
        )
        .await
    }

    /// `GET .../versions/{vers}/dependencies?depth=`: the dependency edges of
    /// this version. `depth` defaults to 3 on the server and is clamped to 1
    /// to 10.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`]; an uncached crate or version is `Api` with status 404.
    pub async fn dependencies(
        &self,
        repo: &str,
        name: &str,
        vers: &str,
        depth: Option<u32>,
    ) -> Result<Vec<DependencyNode>, ClientError> {
        let query: Vec<(&str, String)> = depth
            .map(|d| ("depth", d.to_string()))
            .into_iter()
            .collect();
        self.json(
            self.request(
                Method::GET,
                &[
                    "api",
                    "v1",
                    "admin",
                    "repos",
                    repo,
                    "crates",
                    name,
                    "versions",
                    vers,
                    "dependencies",
                ],
            )
            .query(&query),
        )
        .await
    }

    /// `GET /api/v1/auth/me`: the signed-in user for this token or cookie.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`]; no credentials is `Unauthorized`.
    pub async fn me(&self) -> Result<Me, ClientError> {
        self.json(self.request(Method::GET, &["api", "v1", "auth", "me"]))
            .await
    }

    /// `GET /api/v1/auth/methods`: which sign-in methods the server offers.
    /// Needs no credentials.
    ///
    /// # Errors
    ///
    /// Any [`ClientError`].
    pub async fn methods(&self) -> Result<AuthMethods, ClientError> {
        self.json(self.request(Method::GET, &["api", "v1", "auth", "methods"]))
            .await
    }
}

fn push_page(query: &mut Vec<(&str, String)>, page: Option<u32>, per_page: Option<u32>) {
    if let Some(page) = page {
        query.push(("page", page.to_string()));
    }
    if let Some(per_page) = per_page {
        query.push(("per_page", per_page.to_string()));
    }
}

/// Signs in with a username and password and returns the session cookie value.
/// Pass it to [`Client::with_cookie`].
///
/// # Errors
///
/// `Unauthorized` for a wrong username or password. `Decode` if the server
/// does not set the session cookie.
pub async fn login(base: Url, username: &str, password: &str) -> Result<String, ClientError> {
    let client = Client::new(base, None);
    let body = Login {
        username: username.to_owned(),
        password: password.to_owned(),
    };
    let response = client
        .execute(
            client
                .request(Method::POST, &["api", "v1", "auth", "login"])
                .json(&body),
        )
        .await?;
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|value| {
            value
                .split(';')
                .next()?
                .trim()
                .strip_prefix("curator_session=")
                .filter(|cookie| !cookie.is_empty())
                .map(str::to_owned)
        })
        .ok_or_else(|| ClientError::Decode("login response has no session cookie".into()))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use tokio::net::TcpListener;

    use super::*;

    /// A server that accepts connections and never answers. The client must
    /// give up after its request timeout and report `Unreachable`. The
    /// client is built with a short timeout and no proxy, so the outcome
    /// depends on nothing outside this test.
    #[tokio::test]
    async fn stalled_server_is_unreachable_after_the_request_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local address");
        let accepting = tokio::spawn(async move {
            // Keep every socket open and silent; dropping one would end the request early.
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });
        let timeout = Duration::from_millis(500);
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(timeout)
            .timeout(timeout)
            .build()
            .expect("client");
        let client = Client {
            http,
            base: Url::parse(&format!("http://{addr}/")).expect("base URL"),
            token: None,
            cookie: None,
        };

        let started = Instant::now();
        let result = client.list_repos().await;
        let elapsed = started.elapsed();
        accepting.abort();

        assert!(
            matches!(result, Err(ClientError::Unreachable { .. })),
            "{result:?}"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "gave up after {elapsed:?}, expected about {timeout:?}"
        );
    }
}
