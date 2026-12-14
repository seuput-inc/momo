//! Momo's build bundles no product guides: `/docs` says so without breaking, the
//! catalog is empty and former guide links are 404.

use ai_memory_store::Store;
use ai_memory_web::{api_router, router};
use ai_memory_wiki::Wiki;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use serde_json::Value;
use tower::ServiceExt;

fn setup() -> (tempfile::TempDir, Router, Router) {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let wiki = Wiki::new(tmp.path(), store.writer.clone()).unwrap();
    let web = router(store.reader.clone(), wiki.clone());
    let api = api_router(store.reader, wiki);
    (tmp, web, api)
}

async fn get(app: &Router, path: &str) -> (StatusCode, String, String) {
    let response = app
        .clone()
        .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let kind = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let text = String::from_utf8(
        to_bytes(response.into_body(), 4_000_000)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    (status, kind, text)
}

#[tokio::test]
async fn documentation_page_explains_guides_are_not_bundled() {
    let (_tmp, web, _) = setup();
    let (status, kind, html) = get(&web, "/docs").await;
    assert_eq!(status, StatusCode::OK);
    assert!(kind.starts_with("text/html"));
    assert!(html.contains("Guides and changelogs are not bundled with this build."));
    assert!(html.contains("Effective installation state"));
    assert!(!html.contains("Features &amp; activation"));
    assert!(!html.contains("href=\"docs/changelog\""));
}

#[tokio::test]
async fn documentation_former_guide_links_are_not_found_with_the_notice() {
    let (_tmp, web, api) = setup();
    for path in [
        "/docs/features",
        "/docs/features.md",
        "/docs/changelog",
        "/docs/changelog.md?release=all",
        "/docs/%2e%2e%2fconfig.toml",
    ] {
        let (status, _, html) = get(&web, path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert!(
            html.contains("Guides and changelogs are not bundled with this build."),
            "{path}"
        );
    }
    for path in ["/docs/features", "/docs/changelog?release=3.2.2"] {
        assert_eq!(get(&api, path).await.0, StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn documentation_catalog_is_empty() {
    let (_tmp, _, api) = setup();
    let (status, _, body) = get(&api, "/docs?q=Token%20accounting").await;
    assert_eq!(status, StatusCode::OK);
    let catalog: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(catalog["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(catalog["documents"], serde_json::json!([]));
}

#[tokio::test]
async fn documentation_respects_the_existing_prefixed_mount() {
    let (_tmp, web, _) = setup();
    let app = Router::new().nest("/memory/portal", web);
    let (status, _, html) = get(&app, "/memory/portal/docs").await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("href=\"../api/v1/docs/features/status\""));
}
