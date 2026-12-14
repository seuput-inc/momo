//! `/docs` without bundled guides: Momo's build ships no product guides or
//! changelogs, so the page says so and keeps the caller-visible
//! installation states; the JSON catalog is empty and every guide is 404.

use crate::templates::VERSION;
use crate::{features::FeatureState, state::WebState};
use ai_memory_core::AuthLevel;
use askama::Template;
use axum::{
    Json,
    extract::State,
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use std::sync::Arc;

#[derive(Template)]
#[template(path = "documentation_index.html")]
struct IndexView {
    pub i18n: ai_memory_core::i18n::Localizer,
    features: Vec<FeatureState>,
}

fn response(body: impl IntoResponse) -> Response {
    let mut response = body.into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("private, no-store"),
    );
    response
}

async fn render(
    status: StatusCode,
    i18n: ai_memory_core::i18n::Localizer,
    state: &WebState,
    auth: Option<AuthLevel>,
) -> Response {
    let Ok(features) = crate::features::states(state, auth).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    match (IndexView { i18n, features }).render() {
        Ok(html) => response((status, Html(html))),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub(crate) async fn index(
    axum::Extension(i18n): axum::Extension<ai_memory_core::i18n::Localizer>,
    State(state): State<Arc<WebState>>,
    auth: Option<axum::Extension<AuthLevel>>,
) -> Response {
    render(StatusCode::OK, i18n, &state, auth.map(|v| v.0)).await
}

/// A former guide link (bookmark, old page) gets the same notice, as a 404.
pub(crate) async fn page(
    axum::Extension(i18n): axum::Extension<ai_memory_core::i18n::Localizer>,
    State(state): State<Arc<WebState>>,
    auth: Option<axum::Extension<AuthLevel>>,
) -> Response {
    render(StatusCode::NOT_FOUND, i18n, &state, auth.map(|v| v.0)).await
}

pub(crate) async fn api_index() -> Response {
    response(Json(serde_json::json!({"version":VERSION,"documents":[]})))
}

pub(crate) async fn api_page() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

/// Safe facts only; authorization is recalculated on every request.
pub(crate) async fn api_status(
    State(state): State<Arc<WebState>>,
    auth: Option<axum::Extension<AuthLevel>>,
) -> Response {
    match crate::features::states(&state, auth.map(|v| v.0)).await {
        Ok(features) => {
            let mut r =
                Json(serde_json::json!({"version":VERSION,"features":features})).into_response();
            r.headers_mut().insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("private, no-store"),
            );
            r
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
