//! Error type for HTTP handlers. Responses use the cargo error shape
//! `{"errors":[{"detail":"..."}]}`.

use axum::{
    Json,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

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
            Self::Forbidden => StatusCode::FORBIDDEN,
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
            | Self::Unavailable(m) => m.clone(),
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
        let body = json!({ "errors": [{ "detail": self.detail() }] });
        let mut response = (self.status(), Json(body)).into_response();
        if let Some(value) = www_authenticate {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, value);
        }
        response
    }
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
