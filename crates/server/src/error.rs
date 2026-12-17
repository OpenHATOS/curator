//! Error type for HTTP handlers. Responses use the cargo error shape
//! `{"errors":[{"detail":"..."}]}`.

use axum::{
    Json,
    body::{Body, to_bytes},
    extract::Request,
    http::{HeaderName, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde_json::json;

/// Largest error body that is rewritten. Axum's rejections are short.
const ERROR_BODY_LIMIT: usize = 64 * 1024;

#[derive(Debug)]
pub enum AppError {
    NotFound(String),
    BadRequest(String),
    Unauthorized,
    /// A 401 for cargo routes. Carries the `WWW-Authenticate` login URL that
    /// cargo shows the user.
    UnauthorizedCargo {
        login_url: String,
    },
    Forbidden,
    /// A 403 whose detail says why.
    ForbiddenWith(String),
    /// A 403 from the curation policy. `rules` names the blocking rules and is
    /// sent in the `X-Curator-Policy` header.
    PolicyBlocked {
        detail: String,
        rules: Vec<&'static str>,
    },
    MethodNotAllowed(String),
    Conflict(String),
    PayloadTooLarge,
    BadGateway(String),
    Unavailable(String),
    Internal(anyhow::Error),
}

impl AppError {
    fn status(&self) -> StatusCode {
        match self {
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::Unauthorized | Self::UnauthorizedCargo { .. } => StatusCode::UNAUTHORIZED,
            Self::Forbidden | Self::ForbiddenWith(_) | Self::PolicyBlocked { .. } => {
                StatusCode::FORBIDDEN
            }
            Self::MethodNotAllowed(_) => StatusCode::METHOD_NOT_ALLOWED,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::BadGateway(_) => StatusCode::BAD_GATEWAY,
            Self::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn detail(&self) -> String {
        match self {
            Self::NotFound(m)
            | Self::BadRequest(m)
            | Self::Conflict(m)
            | Self::MethodNotAllowed(m)
            | Self::BadGateway(m)
            | Self::Unavailable(m)
            | Self::ForbiddenWith(m)
            | Self::PolicyBlocked { detail: m, .. } => m.clone(),
            Self::Unauthorized | Self::UnauthorizedCargo { .. } => "unauthorized".into(),
            Self::Forbidden => "forbidden".into(),
            Self::PayloadTooLarge => "crate file exceeds the publish size limit".into(),
            Self::Internal(_) => "internal server error".into(),
        }
    }
}

impl AppError {
    /// A 401 for a cargo route. `base` is the public base URL (no trailing
    /// slash); the login page is served at `{base}/setup`.
    #[must_use]
    pub fn unauthorized_cargo(base: &str) -> Self {
        Self::UnauthorizedCargo {
            login_url: format!("{base}/setup"),
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        if let Self::Internal(err) = &self {
            tracing::error!(error = ?err, "request failed");
        }
        let www_authenticate = match &self {
            Self::UnauthorizedCargo { login_url } => {
                HeaderValue::from_str(&format!("Cargo login_url=\"{login_url}\"")).ok()
            }
            _ => None,
        };
        let policy_rules = match &self {
            Self::PolicyBlocked { rules, .. } => HeaderValue::from_str(&rules.join(",")).ok(),
            _ => None,
        };
        let body = json!({ "errors": [{ "detail": self.detail() }] });
        let mut response = (self.status(), Json(body)).into_response();
        if let Some(value) = www_authenticate {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, value);
        }
        if let Some(value) = policy_rules {
            response
                .headers_mut()
                .insert(HeaderName::from_static("x-curator-policy"), value);
        }
        response
    }
}

/// Rewrites a non-JSON, non-HTML error response into the cargo error shape.
/// Axum's own rejections (a bad JSON body, a bad query or path) and its default
/// 405 are plain text, so they get the same `{"errors":[{"detail":...}]}` body
/// as the errors the handlers return, while deliberate browser HTML error pages
/// (such as the GitHub sign-in callback) pass through unchanged.
pub async fn json_error_bodies(request: Request, next: Next) -> Response {
    let response = next.run(request).await;
    let status = response.status();
    let is_error = status.is_client_error() || status.is_server_error();
    let preserve = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value.starts_with("application/json") || value.starts_with("text/html")
        });
    if !is_error || preserve {
        return response;
    }

    let (mut parts, body) = response.into_parts();
    let text = match to_bytes(body, ERROR_BODY_LIMIT).await {
        Ok(bytes) => String::from_utf8_lossy(&bytes).trim().to_owned(),
        Err(_) => String::new(),
    };
    let detail = if text.is_empty() {
        status
            .canonical_reason()
            .unwrap_or("error")
            .to_ascii_lowercase()
    } else {
        text
    };
    parts.headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(
        parts,
        Body::from(json!({ "errors": [{ "detail": detail }] }).to_string()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_unauthorized_sets_login_header() {
        let response = AppError::unauthorized_cargo("https://curator.example").into_response();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            response.headers()[header::WWW_AUTHENTICATE]
                .to_str()
                .unwrap(),
            "Cargo login_url=\"https://curator.example/setup\""
        );
    }

    #[test]
    fn plain_unauthorized_has_no_login_header() {
        let response = AppError::Unauthorized.into_response();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert!(response.headers().get(header::WWW_AUTHENTICATE).is_none());
    }
}
