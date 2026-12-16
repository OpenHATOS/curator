//! GitHub sign-in: the sign-in methods on offer, and the start and callback of
//! the OAuth flow with PKCE. The callback answers with a small same-origin HTML
//! page, not a redirect: the spec's "Sign-in flow" says why.

use axum::{
    Json,
    extract::{Query, RawQuery, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use curator_core::api::AuthMethods;
use rand::Rng;
use serde::Deserialize;
use serde_json::json;
use sqlx::PgPool;

use super::{Role, session, users};
use crate::{
    audit,
    error::AppError,
    github::{self, Answer, GithubUser, OrgRole, SSO_REASON},
    settings,
    state::AppState,
};

/// The cookie that carries the sign-in attempt from `/start` to `/callback`.
const LOGIN_COOKIE: &str = "curator_login";
const LOGIN_COOKIE_PATH: &str = "/api/v1/auth/github";
/// Ten minutes, the lifetime of an attempt, in seconds for `Max-Age`.
const ATTEMPT_LIFETIME_SECS: i64 = 600;
/// Most unexpired attempts at once. Beyond this, `/start` answers 503.
const MAX_OPEN_ATTEMPTS: i64 = 1000;
/// Appended to the public base URL to form the redirect URI.
const CALLBACK_PATH: &str = "/api/v1/auth/github/callback";

const NOT_CONFIGURED: &str = "GitHub sign-in is not configured";
const PUBLIC_URL_REQUIRED: &str = "set public_url before using GitHub sign-in";
const TOO_MANY_ATTEMPTS: &str = "too many pending sign-ins";
const EXPIRED_LINK: &str = "This sign-in link has expired. Start again.";
const TOKEN_REFUSED: &str = "GitHub did not complete the sign-in. Start again.";
const UNREACHABLE: &str = "GitHub could not be reached. Try again in a moment.";

/// `GET /api/v1/auth/methods`. Which sign-in methods the login page offers.
#[utoipa::path(
    get,
    path = "/api/v1/auth/methods",
    tag = "auth",
    responses((status = 200, description = "The sign-in methods on offer", body = AuthMethods))
)]
pub async fn methods(State(state): State<AppState>) -> Json<AuthMethods> {
    Json(AuthMethods {
        github: state.github.is_some(),
        password: state.config.admin_password.is_some(),
    })
}

/// `GET /api/v1/auth/github/start`. Records a sign-in attempt and redirects to
/// GitHub's authorize page.
///
/// # Errors
///
/// Returns 404 when GitHub sign-in is not configured, 409 when no public URL
/// is set, 503 when too many attempts are pending, and `Internal` when the
/// database fails.
#[utoipa::path(
    get,
    path = "/api/v1/auth/github/start",
    tag = "auth",
    params(("next" = Option<String>, Query, description = "Path to open after sign-in. Anything but a same-origin path becomes `/`.")),
    responses(
        (status = 302, description = "Redirect to GitHub; sets the curator_login cookie"),
        (status = 404, description = "GitHub sign-in is not configured"),
        (status = 409, description = "No public URL is set"),
        (status = 503, description = "Too many pending sign-ins"),
    )
)]
pub async fn start(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, AppError> {
    let github = state
        .github
        .as_ref()
        .ok_or_else(|| AppError::NotFound(NOT_CONFIGURED.into()))?;
    let settings = settings::get(&state.pool)
        .await
        .map_err(AppError::Internal)?;
    let base = settings::configured_public_base(&settings, &state.config)
        .ok_or_else(|| AppError::Conflict(PUBLIC_URL_REQUIRED.into()))?;
    let redirect_uri = format!("{base}{CALLBACK_PATH}");
    let next = next_param(query.as_deref());

    let attempt = random_token();
    let oauth_state = random_token();
    let (verifier, challenge) = github::pkce();
    insert_attempt(&state.pool, &attempt, &oauth_state, &verifier, &next).await?;

    let location = github.authorize_url(&redirect_uri, &oauth_state, &challenge);
    let secure = session::cookies_secure(&state, &headers).await?;
    let mut response = (StatusCode::FOUND, [(header::LOCATION, location)]).into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        login_cookie(&attempt, secure, ATTEMPT_LIFETIME_SECS),
    );
    Ok(response)
}

/// The query of `/callback`. Both are optional so that a missing value gets the
/// same page as a bad one.
#[derive(Debug, Deserialize)]
pub struct CallbackParams {
    pub code: Option<String>,
    pub state: Option<String>,
}

/// `GET /api/v1/auth/github/callback`. Exchanges the code, checks the org role
/// and starts a session. Answers with an HTML page: 200 when signed in, 403
/// when refused, 400 for a bad or spent link, 503 when GitHub cannot be asked.
///
/// # Errors
///
/// Returns `Internal` when the database fails, 409 when no public URL is set,
/// and 404 when GitHub sign-in is not configured.
#[utoipa::path(
    get,
    path = "/api/v1/auth/github/callback",
    tag = "auth",
    params(
        ("code" = Option<String>, Query, description = "The authorization code from GitHub"),
        ("state" = Option<String>, Query, description = "The state sent to GitHub"),
    ),
    responses(
        (status = 200, description = "Signed in: an HTML page that sets the session cookie and continues"),
        (status = 400, description = "The sign-in link has expired or was used"),
        (status = 403, description = "Signed in to GitHub but not allowed in"),
        (status = 503, description = "GitHub could not be reached"),
    )
)]
pub async fn callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<CallbackParams>,
) -> Result<Response, AppError> {
    let (Some(github), Some(sealer), Some(cfg)) = (
        state.github.as_ref(),
        state.sealer.as_deref(),
        state.config.enabled_github(),
    ) else {
        return Err(AppError::NotFound(NOT_CONFIGURED.into()));
    };
    let org = cfg.org.as_str();
    let authority = cfg.authority();
    let (Some(attempt), Some(code), Some(returned_state)) = (
        session::named_cookie(&headers, LOGIN_COOKIE),
        params.code,
        params.state,
    ) else {
        return Ok(page(StatusCode::BAD_REQUEST, EXPIRED_LINK));
    };

    // An attempt is single use. The row goes whether or not the state matches.
    let taken: Option<(String, String, String, bool)> = sqlx::query_as(
        "DELETE FROM login_attempts WHERE id = $1 \
         RETURNING state, code_verifier, next, expires_at > now()",
    )
    .bind(attempt)
    .fetch_optional(&state.pool)
    .await
    .map_err(internal)?;
    let Some((expected_state, verifier, next, live)) = taken else {
        return Ok(page(StatusCode::BAD_REQUEST, EXPIRED_LINK));
    };
    if !live || returned_state != expected_state {
        return Ok(page(StatusCode::BAD_REQUEST, EXPIRED_LINK));
    }

    let settings = settings::get(&state.pool)
        .await
        .map_err(AppError::Internal)?;
    let base = settings::configured_public_base(&settings, &state.config)
        .ok_or_else(|| AppError::Conflict(PUBLIC_URL_REQUIRED.into()))?;
    let redirect_uri = format!("{base}{CALLBACK_PATH}");

    // The token is brand new, so a refusal here is final: no refresh.
    let tokens = match github.exchange_code(&code, &redirect_uri, &verifier).await {
        Answer::Ok(tokens) => tokens,
        Answer::Unreachable(reason) => return Ok(unreachable(&reason)),
        Answer::Lost(reason) | Answer::Unauthorized(reason) => {
            tracing::warn!(%reason, "GitHub refused the sign-in code");
            return Ok(page(StatusCode::FORBIDDEN, TOKEN_REFUSED));
        }
    };

    let user = match github.user(&tokens.access_token).await {
        Answer::Ok(user) => user,
        Answer::Unreachable(reason) => return Ok(unreachable(&reason)),
        Answer::Lost(reason) | Answer::Unauthorized(reason) => {
            tracing::warn!(%reason, "GitHub refused the new access token");
            return Ok(page(StatusCode::FORBIDDEN, TOKEN_REFUSED));
        }
    };

    complete_sign_in(
        &state, &headers, github, sealer, org, &authority, &user, &tokens, &next,
    )
    .await
}

/// Observes the account's org membership against `auth_version` and commits
/// either a login or a refusal (revoking any existing access) only if no
/// newer decision landed meanwhile.
#[allow(clippy::too_many_arguments)]
async fn complete_sign_in(
    state: &AppState,
    headers: &HeaderMap,
    github: &github::Client,
    sealer: &github::crypto::Sealer,
    org: &str,
    authority: &str,
    user: &GithubUser,
    tokens: &github::TokenPair,
    next: &str,
) -> Result<Response, AppError> {
    enum Outcome {
        Role(Role),
        Lost(String),
    }

    for _ in 0..3 {
        let pre_version = users::github_auth_version(&state.pool, user.id)
            .await
            .map_err(AppError::Internal)?;
        let outcome = match github.membership(&tokens.access_token).await {
            Answer::Ok(OrgRole::Owner) => Outcome::Role(Role::Owner),
            Answer::Ok(OrgRole::Member) => Outcome::Role(Role::Member),
            Answer::Unreachable(reason) => return Ok(unreachable(&reason)),
            Answer::Unauthorized(reason) => {
                tracing::warn!(%reason, "GitHub refused the new access token");
                return Ok(page(StatusCode::FORBIDDEN, TOKEN_REFUSED));
            }
            Answer::Lost(reason) => Outcome::Lost(reason),
        };

        let mut tx = state.pool.begin().await.map_err(internal)?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(user.id)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        let current_version = users::github_auth_version_in(&mut tx, user.id)
            .await
            .map_err(AppError::Internal)?;
        let existing = users::get_locked_by_github_id(&mut tx, user.id)
            .await
            .map_err(AppError::Internal)?;
        if current_version != pre_version
            || existing
                .as_ref()
                .is_some_and(|row| row.auth_version != current_version)
        {
            continue;
        }

        match outcome {
            Outcome::Lost(reason) => {
                let sso = reason == SSO_REASON;
                if let Some(existing) = existing {
                    if existing.role == "none" {
                        users::bump_auth_version_and_clear_sessions(&mut tx, existing.id)
                            .await
                            .map_err(AppError::Internal)?;
                    } else {
                        users::lose_access_in(&mut tx, existing.id, "auth.role_lost", &reason)
                            .await
                            .map_err(AppError::Internal)?;
                    }
                } else {
                    users::bump_github_auth_version(&mut tx, user.id)
                        .await
                        .map_err(AppError::Internal)?;
                }
                deny_in(&mut tx, &user.login, sso).await?;
                tx.commit().await.map_err(internal)?;
                return Ok(refused(&user.login, org, sso));
            }
            Outcome::Role(role) => {
                let stored = users::SealedPair {
                    access_token_enc: sealer.seal(&tokens.access_token),
                    access_expires_at: tokens.access_expires_at,
                    refresh_token_enc: sealer.seal(&tokens.refresh_token),
                    refresh_expires_at: tokens.refresh_expires_at,
                };
                let user_id = users::upsert_in(
                    &mut tx,
                    user.id,
                    &user.login,
                    role,
                    &stored,
                    Some(authority),
                )
                .await
                .map_err(AppError::Internal)?;
                let session_cookie = session::create_for_user_in(&mut tx, user_id)
                    .await
                    .map_err(AppError::Internal)?;
                audit::record(
                    &mut *tx,
                    &format!("github:{}", user.login),
                    "auth.login",
                    &user.login,
                    json!({ "role": role.as_str() }),
                )
                .await
                .map_err(AppError::Internal)?;
                tx.commit().await.map_err(internal)?;
                return signed_in_response(state, headers, &session_cookie, next).await;
            }
        }
    }

    Ok(unreachable(
        "membership changed concurrently during sign-in",
    ))
}

/// Audits a refused sign-in inside the caller's transaction.
async fn deny_in(conn: &mut sqlx::PgConnection, login: &str, sso: bool) -> Result<(), AppError> {
    let reason = if sso { "sso_required" } else { "not_member" };
    audit::record(
        conn,
        &format!("github:{login}"),
        "auth.denied",
        login,
        json!({ "reason": reason }),
    )
    .await
    .map_err(AppError::Internal)
}

/// Builds the HTML callback response that sets the session cookie and clears
/// the attempt cookie.
async fn signed_in_response(
    state: &AppState,
    headers: &HeaderMap,
    session_cookie: &str,
    next: &str,
) -> Result<Response, AppError> {
    let secure = session::cookies_secure(state, headers).await?;
    let mut response = html(StatusCode::OK, &signed_in_document(&safe_next(Some(next))));
    let set_cookies = response.headers_mut();
    set_cookies.append(header::SET_COOKIE, session_header(session_cookie, secure));
    set_cookies.append(header::SET_COOKIE, login_cookie("", secure, 0));
    Ok(response)
}

/// Stores a new attempt, after pruning expired ones. A transaction lock keeps
/// the count and the insert together for concurrent starts.
async fn insert_attempt(
    pool: &PgPool,
    attempt: &str,
    oauth_state: &str,
    verifier: &str,
    next: &str,
) -> Result<(), AppError> {
    let mut tx = pool.begin().await.map_err(internal)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('curator.login_attempts'))")
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    sqlx::query("DELETE FROM login_attempts WHERE expires_at <= now()")
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    let open: i64 = sqlx::query_scalar("SELECT count(*) FROM login_attempts")
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
    if open >= MAX_OPEN_ATTEMPTS {
        return Err(AppError::Unavailable(TOO_MANY_ATTEMPTS.into()));
    }
    sqlx::query(
        "INSERT INTO login_attempts (id, state, code_verifier, next, expires_at) \
         VALUES ($1, $2, $3, $4, now() + interval '10 minutes')",
    )
    .bind(attempt)
    .bind(oauth_state)
    .bind(verifier)
    .bind(next)
    .execute(&mut *tx)
    .await
    .map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    Ok(())
}

fn internal(err: sqlx::Error) -> AppError {
    AppError::Internal(err.into())
}

/// A random, URL-safe value of 32 bytes: the attempt id or the OAuth state.
fn random_token() -> String {
    let mut bytes = [0_u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The `curator_login` cookie. `max_age` 0 clears it.
fn login_cookie(value: &str, secure: bool, max_age: i64) -> HeaderValue {
    let secure = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{LOGIN_COOKIE}={value}; HttpOnly; SameSite=Lax; Path={LOGIN_COOKIE_PATH}; Max-Age={max_age}{secure}"
    ))
    .expect("cookie value is ASCII")
}

/// The session cookie, set the same way as a password login sets it.
fn session_header(value: &str, secure: bool) -> HeaderValue {
    HeaderValue::from_str(&session::set_cookie_header(
        value,
        secure,
        session::SESSION_LIFETIME_SECS,
    ))
    .expect("cookie value is ASCII")
}

/// The `next` the attempt was started with. A query with more than one `next`
/// is not a usable path, so it becomes `/`.
fn next_param(raw_query: Option<&str>) -> String {
    let mut values = url::form_urlencoded::parse(raw_query.unwrap_or_default().as_bytes())
        .filter(|(key, _)| key == "next")
        .map(|(_, value)| value.into_owned());
    match (values.next(), values.next()) {
        (Some(value), None) => safe_next(Some(&value)),
        _ => "/".to_owned(),
    }
}

/// Port of the web UI's `safeNext`: the value when it is a same-origin path,
/// else `/`. Rejects `//host` and `/\host`, which browsers read as another
/// origin, and any tab or line break, which browsers strip before parsing.
#[must_use]
pub fn safe_next(value: Option<&str>) -> String {
    match value {
        Some(value)
            if value.starts_with('/')
                && !value.starts_with("//")
                && !value.starts_with("/\\")
                && !value.contains(['\t', '\r', '\n']) =>
        {
            value.to_owned()
        }
        _ => "/".to_owned(),
    }
}

/// Escapes text for an HTML text node or a double-quoted attribute.
#[must_use]
pub fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            other => out.push(other),
        }
    }
    out
}

/// A complete page. `head_extra` is raw markup; callers escape what they put in.
fn document(head_extra: &str, body: &str) -> String {
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <title>curator</title>\n{head_extra}\n</head>\n<body>\n{body}\n</body>\n</html>\n"
    )
}

/// The page that signs the browser in and moves it to `next`. A meta refresh,
/// not a script, so the strict CSP holds.
fn signed_in_document(next: &str) -> String {
    let next = html_escape(next);
    document(
        &format!("<meta http-equiv=\"refresh\" content=\"0;url={next}\">"),
        &format!("<p>Signed in. <a href=\"{next}\">Continue</a></p>"),
    )
}

/// The HTML response. The CSP allows nothing, since the page has no script,
/// style or image. Responses are never cached.
fn html(status: StatusCode, document: &str) -> Response {
    (
        status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        document.to_owned(),
    )
        .into_response()
}

fn page(status: StatusCode, message: &str) -> Response {
    html(
        status,
        &document("", &format!("<p>{}</p>", html_escape(message))),
    )
}

fn unreachable(reason: &str) -> Response {
    tracing::warn!(%reason, "GitHub could not be reached during sign-in");
    page(StatusCode::SERVICE_UNAVAILABLE, UNREACHABLE)
}

/// The refusal for a GitHub account without an active org role. An SSO
/// refusal adds the line that says how to fix it.
fn refused(login: &str, org: &str, sso: bool) -> Response {
    let login = html_escape(login);
    let org = html_escape(org);
    let membership = format!("<p>Your GitHub account {login} is not a member of {org}.</p>");
    let body = if sso {
        format!(
            "{membership}<p>Authorise the curator app for {org}'s single sign-on and try again.</p>"
        )
    } else {
        membership
    };
    html(StatusCode::FORBIDDEN, &document("", &body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_next_follows_the_web_ui_rules() {
        // The same table as web/tests/safeNext.test.ts. The array and null rows
        // there have no string form here: a repeated `next` is handled by
        // `next_param`, and a missing one is `None`.
        let cases: [(&str, &str); 11] = [
            ("//evil.com", "/"),
            ("/\\evil.com", "/"),
            ("/\tevil.com", "/"),
            ("/\nevil.com", "/"),
            ("/\revil.com", "/"),
            ("/repos\t", "/"),
            ("/repos\n?x=1", "/"),
            ("https://evil.example/steal", "/"),
            ("javascript:alert(1)", "/"),
            ("", "/"),
            ("/repos?x=1", "/repos?x=1"),
        ];
        for (input, expected) in cases {
            assert_eq!(safe_next(Some(input)), expected, "safe_next({input:?})");
        }
        assert_eq!(safe_next(None), "/");
    }

    #[test]
    fn repeated_next_becomes_root() {
        assert_eq!(next_param(Some("next=/repos&next=/crates")), "/");
        assert_eq!(next_param(Some("next=/repos")), "/repos");
        assert_eq!(next_param(Some("next=%2F%2Fevil.com")), "/");
        assert_eq!(next_param(None), "/");
    }

    #[test]
    fn html_escape_covers_markup_and_quotes() {
        assert_eq!(
            html_escape(r#"<a href="x">'&'</a>"#),
            "&lt;a href=&quot;x&quot;&gt;&#x27;&amp;&#x27;&lt;/a&gt;"
        );
        assert_eq!(html_escape("plain /repos"), "plain /repos");
    }

    #[test]
    fn signed_in_page_escapes_next() {
        let page = signed_in_document("/a\"b");
        assert!(page.contains(r#"content="0;url=/a&quot;b""#), "{page}");
        assert!(!page.contains("/a\"b"), "{page}");
    }
}
