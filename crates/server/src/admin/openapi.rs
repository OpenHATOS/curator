//! The generated `OpenAPI` document, served unauthenticated at
//! `GET /api/openapi.json`.

#![allow(clippy::missing_errors_doc)]
// Each handler's failure responses are listed in its utoipa `responses`.

use axum::{Json, Router, routing::get};
use utoipa::OpenApi;

use crate::state::AppState;

/// Document-level metadata. Paths come from the annotated handlers.
#[derive(Debug, OpenApi)]
#[openapi(info(
    title = "curator",
    description = "Admin JSON API of the curator registry. Admin routes need a token with the admin scope, or an admin session cookie."
))]
pub struct ApiDoc;

/// Serves the document. `doc` is the spec collected from the routers.
pub fn route(doc: utoipa::openapi::OpenApi) -> Router<AppState> {
    Router::new().route(
        "/api/openapi.json",
        get(move || {
            let doc = doc.clone();
            async move { Json(doc) }
        }),
    )
}
