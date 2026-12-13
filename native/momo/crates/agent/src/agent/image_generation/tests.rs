use super::*;
use crate::accounts::{AddApiRequest, OrchestrationConfig};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;
use tokio::{
    io::AsyncWriteExt,
    net::TcpListener,
    time::{Duration, timeout},
};

fn request() -> Arguments {
    serde_json::from_value(json!({"prompt":"A green tree","output_path":"assets/tree.png"}))
        .unwrap()
}

fn add(registry: &AccountRegistry, url: &str, label: &str) -> RegisteredAccount {
    registry
        .add_api(AddApiRequest {
            backend: BackendId::DirectApi(Provider::OpenAiCompatible),
            label: label.to_owned(),
            api_key: label.to_owned(),
            custom_base_url: Some(url.to_owned()),
        })
        .account
        .unwrap()
}

#[tokio::test]
async fn image_role_rotates_after_429_and_saves_only_a_verified_new_image() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let registry = AccountRegistry::new(root).with_host_home(root.join("host"));
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", server.local_addr().unwrap());
    let a = add(&registry, &url, "first");
    let _unchosen = add(&registry, &url, "not-in-pool");
    let b = add(&registry, &url, "second");
    let mut config = OrchestrationConfig {
        image: Some(account_model(&a, "test-image")),
        ..Default::default()
    };
    config
        .role_alternates
        .insert("image".into(), vec![account_model(&b, "test-image")]);
    assert!(registry.orchestration_update(config).ok);
    let mut encoded = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 3)
        .write_to(&mut encoded, image::ImageFormat::Png)
        .unwrap();
    let png = encoded.into_inner();
    let serve = async {
        let mut calls = Vec::new();
        for status in [429, 200] {
            let (mut client, _) = server.accept().await.unwrap();
            let raw = crate::http::test_support::read_request(&mut client).await;
            let request = String::from_utf8(raw).unwrap();
            assert!(request.starts_with("POST /v1/images/generations "));
            assert!(request.contains("test-image"));
            calls.push(if request.contains("Bearer first") {
                &a.id
            } else {
                assert!(request.contains("Bearer second"));
                &b.id
            });
            let body = if status == 200 {
                json!({"data":[{"b64_json":STANDARD.encode(&png)}]}).to_string()
            } else {
                "{}".to_owned()
            };
            client
                .write_all(
                    format!(
                        "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        }
        calls
    };
    let (result, calls) = tokio::join!(
        generate(&registry, root, request()),
        timeout(Duration::from_secs(8), serve)
    );
    let result: Value = serde_json::from_str(&result.unwrap()).unwrap();
    let calls = calls.unwrap();
    assert_ne!(calls[0], calls[1]);
    assert_eq!(result["accountId"], *calls[1]);
    assert_eq!(result["provider"], "openai_compatible");
    assert_eq!(result["mimeType"], "image/png");
    assert_eq!(result["width"], 2);
    assert_eq!(result["height"], 3);
    assert_eq!(result["bytes"], png.len());
    assert_eq!(result["model"], "test-image");
    let path = Path::new(result["path"].as_str().unwrap());
    assert!(path.is_absolute());
    assert_eq!(std::fs::read(path).unwrap(), png);
    assert!(
        generate(&registry, root, request())
            .await
            .unwrap_err()
            .contains("already exists")
    );
}

#[test]
fn empty_image_pool_never_uses_an_api_key_or_an_unrelated_custom_endpoint() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let registry = AccountRegistry::new(root).with_host_home(root.join("host"));
    let accounts = [add(&registry, "https://example.invalid/v1", "fixture")];
    assert!(routes(&registry, &accounts, None).unwrap().is_empty());
    assert!(
        routes(&registry, &accounts, Some("gemini-image"))
            .unwrap()
            .is_empty()
    );
    let mut args = request();
    args.output_path = Some("../escape.png".into());
    assert!(files::prepare(root, &args).is_err());
    args.output_path = None;
    args.reference_images.push("not-image.txt".into());
    std::fs::write(root.join("not-image.txt"), b"text").unwrap();
    assert!(files::prepare(root, &args).is_err());
    args.reference_images.clear();
    let prepared = files::prepare(root, &args).unwrap();
    assert!(
        prepared
            .save(
                root,
                b"invalid".to_vec(),
                &accounts[0],
                "test",
                "openai_compatible"
            )
            .is_err()
    );
}

#[tokio::test]
async fn image_role_stock_fallback_and_paid_overrides_cannot_bypass_pool_consent() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let registry = AccountRegistry::new(root).with_host_home(root.join("host"));
    let mut account = add(&registry, "https://example.invalid/v1", "fixture");
    account.backend = BackendId::DirectApi(Provider::OpenAi);
    let accounts = std::slice::from_ref(&account);
    let mut args = request();
    args.model = Some("@stock".into());
    let reply = generate(&registry, root, args).await.unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&reply).unwrap()["useSubscription"],
        true
    );
    assert!(
        routes(&registry, accounts, Some("gpt-image-2"))
            .unwrap()
            .is_empty()
    );
    assert!(
        registry
            .orchestration_update(OrchestrationConfig {
                image: Some(account_model(&account, "gpt-image-2")),
                ..Default::default()
            })
            .ok
    );
    for selector in [
        None,
        Some("@stock"),
        Some("gpt-image-2"),
        Some("openai/gpt-image-2"),
    ] {
        let routes = routes(&registry, accounts, selector).unwrap();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].account_id, account.id);
    }
    assert!(
        routes(&registry, accounts, Some("gpt-image-1"))
            .unwrap()
            .is_empty()
    );
    assert!(subscription(CODEX, None));
    assert!(subscription(AGY, None));
    assert!(subscription(BackendId::Omp, Some("antigravity-cli")));
    assert!(!subscription(BackendId::Omp, Some("google")));
}

#[cfg(unix)]
#[test]
fn dangling_output_link_is_rejected_before_any_provider_call() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("assets")).unwrap();
    std::os::unix::fs::symlink("missing.png", root.join("assets/tree.png")).unwrap();
    assert!(matches!(files::prepare(root, &request()),Err(e) if e.contains("already exists")));
}

#[test]
fn image_role_multi_provider_rotation_keeps_the_authorized_sign_in() {
    use crate::accounts::{curated_models_for, types::ModelsSource};
    let folder = tempfile::tempdir().unwrap();
    let registry = AccountRegistry::new(folder.path()).with_host_home(folder.path().join("host"));
    let mut profile = add(&registry, "https://example.invalid/v1", "first");
    profile.backend = BackendId::Omp;
    profile.custom_base_url = None;
    profile.catalog.models_source = ModelsSource::Live;
    profile.cached_models.clear();
    for provider in ["google", "antigravity-cli", "openai", "openai-codex"] {
        let mut row = curated_models_for(BackendId::DirectApi(Provider::Google)).remove(0);
        row.id = if provider.starts_with("openai") {
            "gpt-6.3-astra"
        } else {
            "gemini-4-neon"
        }
        .into();
        row.sub_provider = Some(provider.into());
        profile.cached_models.push(row);
    }
    let mut sibling = profile.clone();
    sibling.id = "sibling".into();
    let defaults = subscription_defaults(&registry, std::slice::from_ref(&profile));
    assert_eq!(defaults.len(), 2);
    let profiles = [profile, sibling];
    for (route, provider) in defaults.iter().zip(["antigravity-cli", "openai-codex"]) {
        assert_eq!(route.sub_provider.as_deref(), Some(provider));
        let name = format!("{provider}/{}", route.model_id);
        assert_eq!(routes(&registry, &profiles, Some(&name)).unwrap().len(), 2);
        let mut req = rotation::Request {
            account_id: route.account_id.clone(),
            model: Some(route.model_id.clone()),
            provider: route.sub_provider.clone(),
            phase: Some(rotation::RotationPhase::Spawn),
            ..Default::default()
        };
        let pick = |req: &rotation::Request| {
            rotation::registered_on_provider(&registry, &profiles, req).unwrap()
        };
        let first = pick(&req);
        assert_eq!(req.selected_model(&first).unwrap().1, Some(provider));
        req.exclude_account_ids.push(route.account_id.clone());
        req.phase = Some(rotation::RotationPhase::Error);
        req.error = Some(json!({"code":"rate_limit_exceeded","message":"Image generation limit"}));
        let next = pick(&req);
        assert_eq!(next["accountId"], "sibling", "{next}");
        assert_eq!(next["subProvider"], provider);
        req.exclude_account_ids.push("sibling".into());
        assert_eq!(pick(&req)["action"], "stop");
    }
    assert!(
        routes(&registry, &profiles, Some("google/gemini-4-neon"))
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        direct(Provider::OpenAi, "chatgpt-image-latest", None)
            .unwrap()
            .0,
        Api::Images
    ));
}
