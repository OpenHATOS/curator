//! Errors from the admin API client. `Display` gives the text the CLI prints
//! after `error: `.

use std::{error::Error as StdError, fmt};

use serde::Deserialize;
use url::Url;

/// A failed call to the admin API.
#[derive(Debug)]
pub enum ClientError {
    /// No response: a connection failure, a timeout, or another transport error.
    Unreachable { url: String, source: reqwest::Error },
    /// HTTP 401: the token is missing, wrong or expired.
    Unauthorized,
    /// HTTP 403: the token lacks the scope the route needs.
    Forbidden,
    /// Any other non-success status. `detail` is the server's message.
    Api { status: u16, detail: String },
    /// A success response whose body did not have the expected shape.
    Decode(String),
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable { url, source } => {
                write!(f, "cannot reach curator at {url}: {}", root_cause(source))
            }
            Self::Unauthorized => f.write_str("unauthorized (run `curator login`)"),
            Self::Forbidden => f.write_str("token lacks admin scope"),
            Self::Api { detail, .. } => f.write_str(detail),
            Self::Decode(message) => write!(f, "unexpected response: {message}"),
        }
    }
}

impl StdError for ClientError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Unreachable { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// The URL text with its username and password removed, so an error message
/// or a debug print never shows a credential.
pub(crate) fn redacted_url(url: &Url) -> String {
    let mut clean = url.clone();
    // Clearing the userinfo of an http(s) URL cannot fail, so the results are ignored.
    let _ = clean.set_username("");
    let _ = clean.set_password(None);
    clean.to_string()
}

/// The innermost cause, which is the useful part (`Connection refused ...`).
/// reqwest's own text repeats the URL and the request description.
fn root_cause(error: &(dyn StdError + 'static)) -> String {
    let mut cause = error;
    while let Some(next) = cause.source() {
        cause = next;
    }
    cause.to_string()
}

#[derive(Deserialize)]
struct ErrorBody {
    errors: Vec<ErrorItem>,
}

#[derive(Deserialize)]
struct ErrorItem {
    detail: String,
}

/// The message for an error response. Every `errors[].detail` is joined with
/// `"; "`. A body of another shape is shown as it is. An empty body names the
/// status instead.
pub(crate) fn api_detail(status: u16, body: &str) -> String {
    if let Ok(parsed) = serde_json::from_str::<ErrorBody>(body)
        && !parsed.errors.is_empty()
    {
        return parsed
            .errors
            .iter()
            .map(|item| item.detail.as_str())
            .collect::<Vec<_>>()
            .join("; ");
    }
    if body.trim().is_empty() {
        return format!("server answered HTTP {status} with no message");
    }
    body.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacted_url_drops_userinfo_and_keeps_the_rest() {
        let url = Url::parse("https://user:secret@registry.example:8443/curator/").expect("url");
        assert_eq!(redacted_url(&url), "https://registry.example:8443/curator/");

        let plain = Url::parse("http://127.0.0.1:8080/").expect("url");
        assert_eq!(redacted_url(&plain), "http://127.0.0.1:8080/");
    }

    #[test]
    fn detail_joins_every_error_item() {
        let body = r#"{"errors":[{"detail":"first"},{"detail":"second"}]}"#;
        assert_eq!(api_detail(400, body), "first; second");
    }

    #[test]
    fn detail_falls_back_to_body_text() {
        assert_eq!(api_detail(502, "upstream gone"), "upstream gone");
        assert_eq!(api_detail(500, r#"{"errors":[]}"#), r#"{"errors":[]}"#);
    }

    #[test]
    fn empty_body_names_the_status() {
        assert_eq!(
            api_detail(500, "  "),
            "server answered HTTP 500 with no message"
        );
    }

    #[test]
    fn user_facing_messages() {
        assert_eq!(
            ClientError::Unauthorized.to_string(),
            "unauthorized (run `curator login`)"
        );
        assert_eq!(
            ClientError::Forbidden.to_string(),
            "token lacks admin scope"
        );
        assert_eq!(
            ClientError::Api {
                status: 409,
                detail: "repository \"private\" already exists".into(),
            }
            .to_string(),
            "repository \"private\" already exists"
        );
        assert_eq!(
            ClientError::Decode("expected value at line 1".into()).to_string(),
            "unexpected response: expected value at line 1"
        );
    }
}
