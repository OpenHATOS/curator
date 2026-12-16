//! Client for the GitHub App endpoints curator uses: the OAuth code exchange,
//! token refresh, the signed-in user and the org membership.
//!
//! Every call returns an [`Answer`]. The answer says whether GitHub gave a
//! usable result, refused the credential, or could not be reached, so the
//! caller can decide what to do with the user's access. No error text ever
//! contains a token, a client secret or a code.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use reqwest::{
    StatusCode,
    header::{ACCEPT, HeaderMap, RETRY_AFTER, USER_AGENT},
};
use serde::{Deserialize, de::DeserializeOwned};
use url::Url;

use crate::config::GithubConfig;

/// Timeout for every call to GitHub.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const API_VERSION: &str = "2022-11-28";
const CLIENT_NAME: &str = "curator";

/// The outcome of a call to GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer<T> {
    /// GitHub gave a usable result.
    Ok(T),
    /// GitHub refused the credential or the membership. The reason is safe to
    /// show and to log.
    Lost(String),
    /// GitHub could not be asked (network error, timeout, 5xx, rate limit).
    /// The reason is safe to log.
    Unreachable(String),
    /// A REST call answered 401: the access token was rejected. This is not
    /// yet lost access. The caller refreshes once and classifies again.
    Unauthorized(String),
}

impl<T> Answer<T> {
    fn and_then<U>(self, next: impl FnOnce(T) -> Answer<U>) -> Answer<U> {
        match self {
            Self::Ok(value) => next(value),
            Self::Lost(reason) => Answer::Lost(reason),
            Self::Unreachable(reason) => Answer::Unreachable(reason),
            Self::Unauthorized(reason) => Answer::Unauthorized(reason),
        }
    }
}

/// An org role that grants sign-in. `Owner` maps to admin, `Member` to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrgRole {
    Owner,
    Member,
}

/// The tokens from a successful code exchange or refresh. The token fields
/// are secrets: `Debug` hides them.
#[derive(Clone, PartialEq, Eq)]
pub struct TokenPair {
    pub access_token: String,
    pub access_expires_at: DateTime<Utc>,
    pub refresh_token: String,
    pub refresh_expires_at: DateTime<Utc>,
}

impl std::fmt::Debug for TokenPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenPair")
            .field("access_token", &"<redacted>")
            .field("access_expires_at", &self.access_expires_at)
            .field("refresh_token", &"<redacted>")
            .field("refresh_expires_at", &self.refresh_expires_at)
            .finish()
    }
}

/// The GitHub account of a signed-in user.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GithubUser {
    pub id: i64,
    pub login: String,
}

/// Talks to GitHub's web and REST endpoints. Cheap to clone.
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    web_url: Url,
    api_url: Url,
    oauth_client_id: String,
    oauth_client_secret: String,
    org: String,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("web_url", &self.web_url)
            .field("api_url", &self.api_url)
            .field("client_id", &self.oauth_client_id)
            .field("client_secret", &"<redacted>")
            .field("org", &self.org)
            .finish_non_exhaustive()
    }
}

/// The JSON body of the token endpoint. GitHub reports failures in the body,
/// often with HTTP 200, so every field is optional.
#[derive(Deserialize)]
struct TokenBody {
    access_token: Option<String>,
    expires_in: Option<i64>,
    refresh_token: Option<String>,
    refresh_token_expires_in: Option<i64>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct MembershipBody {
    state: String,
    role: String,
}

impl Client {
    /// Build a client for the App in `cfg`. `http` is shared by all callers.
    #[must_use]
    pub fn new(cfg: &GithubConfig, http: reqwest::Client) -> Self {
        Self {
            http,
            web_url: cfg.web_url.clone(),
            api_url: cfg.api_url.clone(),
            oauth_client_id: cfg.client_id.clone(),
            oauth_client_secret: cfg.client_secret.clone(),
            org: cfg.org.clone(),
        }
    }

    /// The URL that starts the OAuth authorization with PKCE.
    #[must_use]
    pub fn authorize_url(&self, redirect_uri: &str, state: &str, code_challenge: &str) -> String {
        let mut url = join_path(&self.web_url, &["login", "oauth", "authorize"])
            .unwrap_or_else(|| self.web_url.clone());
        url.query_pairs_mut()
            .append_pair("client_id", &self.oauth_client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("state", state)
            .append_pair("code_challenge", code_challenge)
            .append_pair("code_challenge_method", "S256");
        url.into()
    }

    /// Trade an authorization code (with its PKCE verifier) for tokens.
    pub async fn exchange_code(
        &self,
        code: &str,
        redirect_uri: &str,
        verifier: &str,
    ) -> Answer<TokenPair> {
        self.token_request(&[
            ("client_id", self.oauth_client_id.as_str()),
            ("client_secret", self.oauth_client_secret.as_str()),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("code_verifier", verifier),
        ])
        .await
    }

    /// Trade a refresh token for a new pair. The old refresh token stops
    /// working once GitHub answers.
    pub async fn refresh(&self, refresh_token: &str) -> Answer<TokenPair> {
        self.token_request(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", self.oauth_client_id.as_str()),
            ("client_secret", self.oauth_client_secret.as_str()),
        ])
        .await
    }

    /// The signed-in user's GitHub id and login.
    pub async fn user(&self, access_token: &str) -> Answer<GithubUser> {
        self.rest_json(&["user"], access_token).await
    }

    /// The user's role in the configured org. Calls
    /// `GET /user/memberships/orgs/{org}`.
    pub async fn membership(&self, access_token: &str) -> Answer<OrgRole> {
        let org = self.org.as_str();
        self.rest_json::<MembershipBody>(&["user", "memberships", "orgs", org], access_token)
            .await
            .and_then(
                |membership| match (membership.state.as_str(), membership.role.as_str()) {
                    ("active", "admin") => Answer::Ok(OrgRole::Owner),
                    ("active", "member") => Answer::Ok(OrgRole::Member),
                    _ => Answer::Lost("org membership is not an active admin or member".into()),
                },
            )
    }

    /// Form-encoded POST to the token endpoint.
    async fn token_request(&self, form: &[(&str, &str)]) -> Answer<TokenPair> {
        let Some(url) = join_path(&self.web_url, &["login", "oauth", "access_token"]) else {
            return Answer::Unreachable("GitHub web URL cannot take a path".into());
        };
        let request = self
            .http
            .post(url)
            .timeout(REQUEST_TIMEOUT)
            .header(ACCEPT, "application/json")
            .form(form);
        let response = match request.send().await {
            Ok(response) => response,
            Err(err) => return Answer::Unreachable(network_reason(err)),
        };
        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
            return Answer::Unreachable(format!("GitHub token endpoint returned {status}"));
        }
        let Ok(body) = response.json::<TokenBody>().await else {
            return Answer::Unreachable(
                "unexpected response from the GitHub token endpoint".into(),
            );
        };
        if let Some(error) = body.error {
            // Map recognized codes to fixed strings; never echo remote text into
            // logs or audit entries.
            if error == "incorrect_client_credentials" {
                tracing::error!(
                    "GitHub rejected the App client credentials; check client_id and client_secret in [github]"
                );
                return Answer::Unreachable("GitHub rejected the App client credentials".into());
            }
            return Answer::Lost(token_error_reason(&error).into());
        }
        if !status.is_success() {
            return Answer::Unreachable(format!("GitHub token endpoint returned {status}"));
        }
        let now = Utc::now();
        let expires_at = |secs: Option<i64>| {
            secs.and_then(TimeDelta::try_seconds)
                .and_then(|delta| now.checked_add_signed(delta))
        };
        match (
            body.access_token,
            expires_at(body.expires_in),
            body.refresh_token,
            expires_at(body.refresh_token_expires_in),
        ) {
            (
                Some(access_token),
                Some(access_expires_at),
                Some(refresh_token),
                Some(refresh_expires_at),
            ) => Answer::Ok(TokenPair {
                access_token,
                access_expires_at,
                refresh_token,
                refresh_expires_at,
            }),
            _ => Answer::Unreachable("GitHub token response is missing fields".into()),
        }
    }

    /// GET a REST path with the user's token, and decode a 200 body.
    async fn rest_json<T: DeserializeOwned>(
        &self,
        segments: &[&str],
        access_token: &str,
    ) -> Answer<T> {
        let Some(url) = join_path(&self.api_url, segments) else {
            return Answer::Unreachable("GitHub API URL cannot take a path".into());
        };
        let request = self
            .http
            .get(url)
            .timeout(REQUEST_TIMEOUT)
            .header(ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", API_VERSION)
            .header(USER_AGENT, CLIENT_NAME)
            .bearer_auth(access_token);
        let response = match request.send().await {
            Ok(response) => response,
            Err(err) => return Answer::Unreachable(network_reason(err)),
        };
        let status = response.status();
        if !status.is_success() {
            return rest_failure(status, response.headers());
        }
        match response.json::<T>().await {
            Ok(value) => Answer::Ok(value),
            Err(_) => Answer::Unreachable("unexpected response from the GitHub API".into()),
        }
    }
}

/// `base` with `segments` appended to its path. `None` only for a URL that
/// cannot take a path.
pub(crate) fn join_path(base: &Url, segments: &[&str]) -> Option<Url> {
    let mut url = base.clone();
    {
        let mut parts = url.path_segments_mut().ok()?;
        parts.pop_if_empty().extend(segments);
    }
    Some(url)
}

/// Classifies a failed REST response. A 403 with `X-GitHub-SSO` or without
/// rate-limit headers is a refusal. A rate limit, 5xx or other status means
/// GitHub could not answer.
fn rest_failure<T>(status: StatusCode, headers: &HeaderMap) -> Answer<T> {
    let rate_limited = headers
        .get("x-ratelimit-remaining")
        .is_some_and(|value| value.as_bytes() == b"0")
        || headers.contains_key(RETRY_AFTER);
    match status {
        StatusCode::FORBIDDEN if headers.contains_key("x-github-sso") => {
            Answer::Lost(SSO_REASON.into())
        }
        StatusCode::FORBIDDEN if rate_limited => {
            Answer::Unreachable("GitHub rate limit reached".into())
        }
        StatusCode::TOO_MANY_REQUESTS => Answer::Unreachable("GitHub rate limit reached".into()),
        StatusCode::FORBIDDEN => Answer::Lost("GitHub refused access (403)".into()),
        StatusCode::UNAUTHORIZED => Answer::Unauthorized("GitHub rejected the access token".into()),
        StatusCode::NOT_FOUND => Answer::Lost("GitHub returned 404 (not found)".into()),
        status => Answer::Unreachable(format!("GitHub returned {status}")),
    }
}

/// The reason a membership check gives when GitHub wants SSO authorisation.
pub const SSO_REASON: &str = "GitHub requires SSO authorization for this org";

/// Maps recognized GitHub token-endpoint error codes to fixed messages and
/// collapses unexpected values to a generic reason.
fn token_error_reason(code: &str) -> &'static str {
    match code {
        "bad_verification_code" => "GitHub refused the token request: bad_verification_code",
        "bad_refresh_token" => "GitHub refused the token request: bad_refresh_token",
        "expired_token" => "GitHub refused the token request: expired_token",
        "invalid_grant" => "GitHub refused the token request: invalid_grant",
        "invalid_request" => "GitHub refused the token request: invalid_request",
        "invalid_client" => "GitHub refused the token request: invalid_client",
        "unauthorized_client" => "GitHub refused the token request: unauthorized_client",
        "unsupported_grant_type" => "GitHub refused the token request: unsupported_grant_type",
        "redirect_uri_mismatch" => "GitHub refused the token request: redirect_uri_mismatch",
        "access_denied" => "GitHub refused the token request: access_denied",
        "application_suspended" => "GitHub refused the token request: application_suspended",
        "unverified_user_email" => "GitHub refused the token request: unverified_user_email",
        _ => "GitHub refused the token request: unknown_error",
    }
}

/// A network failure, without the URL. The URL never holds a token, but
/// keeping it out is simpler than checking.
fn network_reason(err: reqwest::Error) -> String {
    format!("GitHub request failed: {}", err.without_url())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_string_contains, header, method, path},
    };

    const TOKEN: &str = "gho_SECRETTOKENVALUE";

    async fn setup() -> (MockServer, Client) {
        let server = MockServer::start().await;
        let url = Url::parse(&server.uri()).expect("mock URL");
        let cfg = GithubConfig {
            client_id: "Iv1.public".into(),
            client_secret: "client-secret-value".into(),
            org: "acme".into(),
            role_check_interval_secs: 3600,
            outage_grace_secs: 86400,
            web_url: url.clone(),
            api_url: url,
        };
        let client = Client::new(&cfg, reqwest::Client::new());
        (server, client)
    }

    fn membership_mock(state: &str, role: &str) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({
            "url": "https://api.github.com/user/memberships/orgs/acme",
            "state": state,
            "role": role,
            "organization": {"login": "acme"},
        }))
    }

    async fn membership_with(
        server: &MockServer,
        client: &Client,
        reply: ResponseTemplate,
    ) -> Answer<OrgRole> {
        Mock::given(method("GET"))
            .and(path("/user/memberships/orgs/acme"))
            .respond_with(reply)
            .mount(server)
            .await;
        client.membership(TOKEN).await
    }

    fn token_reply(body: serde_json::Value) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(body)
    }

    fn success_token_body() -> serde_json::Value {
        json!({
            "access_token": "ghu_new_access",
            "expires_in": 28800,
            "refresh_token": "ghr_new_refresh",
            "refresh_token_expires_in": 15_897_600,
            "token_type": "bearer",
        })
    }

    #[tokio::test]
    async fn membership_active_admin_is_owner() {
        let (server, client) = setup().await;
        let answer = membership_with(&server, &client, membership_mock("active", "admin")).await;
        assert!(matches!(answer, Answer::Ok(OrgRole::Owner)), "{answer:?}");
    }

    #[tokio::test]
    async fn membership_active_member_is_member() {
        let (server, client) = setup().await;
        let answer = membership_with(&server, &client, membership_mock("active", "member")).await;
        assert!(matches!(answer, Answer::Ok(OrgRole::Member)), "{answer:?}");
    }

    #[tokio::test]
    async fn membership_pending_is_lost() {
        let (server, client) = setup().await;
        let answer = membership_with(&server, &client, membership_mock("pending", "member")).await;
        assert!(matches!(answer, Answer::Lost(_)), "{answer:?}");
    }

    #[tokio::test]
    async fn membership_billing_manager_is_lost() {
        let (server, client) = setup().await;
        let answer = membership_with(
            &server,
            &client,
            membership_mock("active", "billing_manager"),
        )
        .await;
        assert!(matches!(answer, Answer::Lost(_)), "{answer:?}");
    }

    #[tokio::test]
    async fn membership_404_is_lost() {
        let (server, client) = setup().await;
        let answer = membership_with(&server, &client, ResponseTemplate::new(404)).await;
        assert!(matches!(answer, Answer::Lost(_)), "{answer:?}");
    }

    #[tokio::test]
    async fn membership_401_is_unauthorized() {
        let (server, client) = setup().await;
        let answer = membership_with(&server, &client, ResponseTemplate::new(401)).await;
        assert!(matches!(answer, Answer::Unauthorized(_)), "{answer:?}");
    }

    #[tokio::test]
    async fn token_error_code_is_sanitised() {
        let (server, client) = setup().await;
        Mock::given(method("POST"))
            .and(path("/login/oauth/access_token"))
            .respond_with(token_reply(json!({
                "error": "Bad_Code 123 ghr_ECHOED and a very long tail ................................................................"
            })))
            .mount(&server)
            .await;
        let Answer::Lost(reason) = client.refresh("ghr_old").await else {
            panic!("expected lost");
        };
        let code = reason.rsplit(": ").next().expect("reason has a code");
        assert!(code.len() <= 64, "{reason}");
        assert!(
            code.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
            "{reason}"
        );
    }

    #[tokio::test]
    async fn unknown_token_error_uses_fixed_generic_reason() {
        let (server, client) = setup().await;
        Mock::given(method("POST"))
            .and(path("/login/oauth/access_token"))
            .respond_with(token_reply(json!({
                "error": "Bad_Code 123 unexpected_lowercase_material"
            })))
            .mount(&server)
            .await;
        let Answer::Lost(reason) = client.refresh("ghr_old").await else {
            panic!("expected lost");
        };
        assert_eq!(reason, "GitHub refused the token request: unknown_error");
        assert!(
            !reason.contains("unexpected_lowercase_material"),
            "{reason}"
        );
    }

    #[tokio::test]
    async fn membership_403_sso_is_lost() {
        let (server, client) = setup().await;
        let reply = ResponseTemplate::new(403).insert_header(
            "X-GitHub-SSO",
            "required; url=https://github.com/orgs/acme/sso",
        );
        let answer = membership_with(&server, &client, reply).await;
        assert!(matches!(answer, Answer::Lost(_)), "{answer:?}");
    }

    #[tokio::test]
    async fn membership_403_without_rate_limit_headers_is_lost() {
        let (server, client) = setup().await;
        let answer = membership_with(&server, &client, ResponseTemplate::new(403)).await;
        assert!(matches!(answer, Answer::Lost(_)), "{answer:?}");
    }

    #[tokio::test]
    async fn membership_403_ratelimited_is_unreachable() {
        let (server, client) = setup().await;
        let reply = ResponseTemplate::new(403).insert_header("x-ratelimit-remaining", "0");
        let answer = membership_with(&server, &client, reply).await;
        assert!(matches!(answer, Answer::Unreachable(_)), "{answer:?}");
    }

    #[tokio::test]
    async fn membership_429_is_unreachable() {
        let (server, client) = setup().await;
        let reply = ResponseTemplate::new(429).insert_header("retry-after", "60");
        let answer = membership_with(&server, &client, reply).await;
        assert!(matches!(answer, Answer::Unreachable(_)), "{answer:?}");
    }

    #[tokio::test]
    async fn membership_500_is_unreachable() {
        let (server, client) = setup().await;
        let answer = membership_with(&server, &client, ResponseTemplate::new(500)).await;
        assert!(matches!(answer, Answer::Unreachable(_)), "{answer:?}");
    }

    #[tokio::test]
    async fn timeout_is_unreachable() {
        let (server, client) = setup().await;
        let reply = membership_mock("active", "admin").set_delay(Duration::from_secs(6));
        let answer = membership_with(&server, &client, reply).await;
        assert!(matches!(answer, Answer::Unreachable(_)), "{answer:?}");
    }

    #[tokio::test]
    async fn rest_calls_send_github_headers() {
        let (server, client) = setup().await;
        Mock::given(method("GET"))
            .and(path("/user/memberships/orgs/acme"))
            .and(header("authorization", format!("Bearer {TOKEN}").as_str()))
            .and(header("accept", "application/vnd.github+json"))
            .and(header("x-github-api-version", "2022-11-28"))
            .and(header("user-agent", "curator"))
            .respond_with(membership_mock("active", "admin"))
            .mount(&server)
            .await;
        let answer = client.membership(TOKEN).await;
        assert!(matches!(answer, Answer::Ok(OrgRole::Owner)), "{answer:?}");
    }

    #[tokio::test]
    async fn token_error_in_200_body_is_lost() {
        let (server, client) = setup().await;
        Mock::given(method("POST"))
            .and(path("/login/oauth/access_token"))
            .respond_with(token_reply(json!({"error": "bad_refresh_token"})))
            .mount(&server)
            .await;
        let answer = client.refresh("ghr_old").await;
        assert!(matches!(answer, Answer::Lost(_)), "{answer:?}");
    }

    #[tokio::test]
    async fn incorrect_client_credentials_is_unreachable() {
        let (server, client) = setup().await;
        Mock::given(method("POST"))
            .and(path("/login/oauth/access_token"))
            .respond_with(token_reply(
                json!({"error": "incorrect_client_credentials"}),
            ))
            .mount(&server)
            .await;
        let answer = client.refresh("ghr_old").await;
        assert!(matches!(answer, Answer::Unreachable(_)), "{answer:?}");
    }

    #[tokio::test]
    async fn exchange_sends_code_verifier() {
        let (server, client) = setup().await;
        Mock::given(method("POST"))
            .and(path("/login/oauth/access_token"))
            .and(header("accept", "application/json"))
            .and(body_string_contains("code_verifier=verifier-123"))
            .and(body_string_contains("code=auth-code-456"))
            .respond_with(token_reply(success_token_body()))
            .mount(&server)
            .await;
        let answer = client
            .exchange_code("auth-code-456", "https://curator.test/cb", "verifier-123")
            .await;
        match answer {
            Answer::Ok(pair) => assert_eq!(pair.access_token, "ghu_new_access"),
            other => panic!("expected tokens, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn token_expiry_is_relative_to_now() {
        let (server, client) = setup().await;
        Mock::given(method("POST"))
            .and(path("/login/oauth/access_token"))
            .respond_with(token_reply(success_token_body()))
            .mount(&server)
            .await;
        let before = Utc::now();
        let Answer::Ok(pair) = client.refresh("ghr_old").await else {
            panic!("expected tokens");
        };
        let access = pair.access_expires_at - before;
        assert!(
            access >= TimeDelta::seconds(28800) && access <= TimeDelta::seconds(28810),
            "{access}"
        );
        let refresh = pair.refresh_expires_at - before;
        assert!(
            refresh >= TimeDelta::seconds(15_897_600) && refresh <= TimeDelta::seconds(15_897_610),
            "{refresh}"
        );
    }

    #[tokio::test]
    async fn user_returns_id_and_login() {
        let (server, client) = setup().await;
        Mock::given(method("GET"))
            .and(path("/user"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"id": 42, "login": "octo"})),
            )
            .mount(&server)
            .await;
        let answer = client.user(TOKEN).await;
        assert_eq!(
            answer,
            Answer::Ok(GithubUser {
                id: 42,
                login: "octo".into()
            })
        );
    }

    #[tokio::test]
    async fn failure_messages_never_contain_the_token() {
        let (server, client) = setup().await;
        let lost = membership_with(&server, &client, ResponseTemplate::new(404)).await;
        let Answer::Lost(reason) = lost else {
            panic!("expected lost")
        };
        assert!(!reason.contains(TOKEN), "{reason}");

        server.reset().await;
        let unreachable = membership_with(&server, &client, ResponseTemplate::new(500)).await;
        let Answer::Unreachable(reason) = unreachable else {
            panic!("expected unreachable")
        };
        assert!(!reason.contains(TOKEN), "{reason}");

        server.reset().await;
        Mock::given(method("POST"))
            .and(path("/login/oauth/access_token"))
            .respond_with(token_reply(json!({
                "error": "bad_refresh_token",
                "error_description": "The refresh token ghr_ECHOED is invalid",
            })))
            .mount(&server)
            .await;
        let refreshed = client.refresh("ghr_ECHOED").await;
        let Answer::Lost(reason) = refreshed else {
            panic!("expected lost")
        };
        assert!(!reason.contains("ghr_ECHOED"), "{reason}");
    }
}
