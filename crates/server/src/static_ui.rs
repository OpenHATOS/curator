//! Serves the built Nuxt SPA from `config.static_dir`.
//!
//! This router is the fallback of the whole application. Requests under the
//! API, cargo, and health prefixes never reach the SPA: an unknown path there
//! gets the usual JSON 404. Under `/_nuxt/` an unknown file is also a JSON 404.
//! Any other unknown path gets `index.html`, so client-side routes survive a
//! page reload.

use std::path::Path;

use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

use crate::error::AppError;

/// Hashed build output. Its file names change with their content.
const ASSET_PREFIX: &str = "/_nuxt/";
const ASSET_CACHE: HeaderValue = HeaderValue::from_static("public, max-age=31536000, immutable");
const NO_CACHE: HeaderValue = HeaderValue::from_static("no-cache");

/// Path prefixes owned by the server. Unknown paths under them stay 404.
const RESERVED: [&str; 4] = ["/api", "/r", "/healthz", "/readyz"];

const NOT_BUILT_MESSAGE: &str = "curator-server: UI not built; see /api/openapi.json";

#[derive(Debug, Clone)]
struct Assets {
    files: ServeDir,
    index: ServeFile,
}

/// Builds the fallback router. With `static_dir` unset, only `GET /` is
/// answered, with a short text page. Every other unknown path gets a 404.
pub fn router(static_dir: Option<&Path>) -> Router {
    let assets = static_dir.map(|dir| Assets {
        files: ServeDir::new(dir),
        index: ServeFile::new(dir.join("index.html")),
    });
    Router::new().fallback(serve).with_state(assets)
}

async fn serve(State(assets): State<Option<Assets>>, request: Request) -> Response {
    let path = request.uri().path().to_owned();
    let is_read = matches!(*request.method(), Method::GET | Method::HEAD);
    if !is_read || is_reserved(&path) {
        return not_found();
    }
    let Some(assets) = assets else {
        return if path == "/" {
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                NOT_BUILT_MESSAGE,
            )
                .into_response()
        } else {
            not_found()
        };
    };

    let (parts, _body) = request.into_parts();
    let head = || Request::from_parts(parts.clone(), Body::empty());
    let mut response = match assets.files.clone().oneshot(head()).await {
        Ok(response) => response.map(Body::new),
        Err(never) => match never {},
    };
    let mut from_index = false;
    if response.status() == StatusCode::NOT_FOUND {
        // A hashed asset that is not on disk is a stale reference. Answer 404 rather
        // than send index.html where a script or stylesheet was expected.
        if path.starts_with(ASSET_PREFIX) {
            return not_found();
        }
        response = match assets.index.clone().oneshot(head()).await {
            Ok(response) => response.map(Body::new),
            Err(never) => match never {},
        };
        from_index = true;
    }

    let status = response.status();
    if from_index || is_index_path(&path) {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, NO_CACHE);
    } else if path.starts_with(ASSET_PREFIX)
        && (status.is_success() || status == StatusCode::NOT_MODIFIED)
    {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, ASSET_CACHE);
    }
    response
}

fn is_reserved(path: &str) -> bool {
    RESERVED.iter().any(|prefix| {
        path == *prefix
            || path
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// Paths that serve the SPA shell: the root, a directory, or `index.html`.
fn is_index_path(path: &str) -> bool {
    path.ends_with('/') || path.ends_with("/index.html")
}

fn not_found() -> Response {
    AppError::NotFound("not found".into()).into_response()
}
