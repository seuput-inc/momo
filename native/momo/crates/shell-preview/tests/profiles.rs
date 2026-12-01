//! Persistent Preview profiles against a real Chromium (absorb item 77 unit 19): what one profile stores survives its
//! browser's restart and is seen by no other profile nor by an ephemeral context; an extension runs only in the
//! profile it was added to and stops at once when it is revoked; a deleted profile leaves no folder behind.
//!
//!   MOMO_PREVIEW_TEST_BROWSER=<chromium> MOMO_PREVIEW_TEST_SCRATCH=<absolute dir> \
//!     cargo test --test profiles -- --ignored

use std::{
    env,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use momo_shell_preview::{
    AttachedPage, Browser, LaunchConfig, Navigation, NavigationHandler, Page, PageInitializer,
    Partition, Viewport, profiles::Store,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};

struct Allow;

impl NavigationHandler for Allow {
    fn allow(&self, _navigation: Navigation) -> Pin<Box<dyn Future<Output = bool> + Send>> {
        Box::pin(async { true })
    }
}

impl PageInitializer for Allow {
    fn initialize(
        &self,
        _page: AttachedPage,
    ) -> Pin<Box<dyn Future<Output = momo_shell_preview::Result<()>> + Send>> {
        Box::pin(async { Ok(()) })
    }
}

/// One HTML page on 127.0.0.1 that every context loads.
async fn serve() -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fixture");
    let url = format!(
        "http://{}/",
        listener.local_addr().expect("fixture address")
    );
    let task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buffer = [0; 4096];
                let _ = stream.read(&mut buffer).await;
                let body = "<!doctype html><title>profile fixture</title><p>fixture</p>";
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });
    (url, task)
}

fn config(executable: &Path, root: &Path) -> LaunchConfig {
    LaunchConfig {
        executable: executable.to_path_buf(),
        profile_root: root.to_path_buf(),
        command_timeout: LaunchConfig::COMMAND_TIMEOUT,
    }
}

const VIEWPORT: Viewport = Viewport {
    width: 400,
    height: 300,
    device_scale_factor: 1.0,
};

async fn open(browser: &Browser, partition: &Partition, url: &str) -> Result<Page, String> {
    let page = browser
        .create_page(partition, VIEWPORT)
        .await
        .map_err(|e| format!("create page: {e}"))?;
    page.navigate(url)
        .await
        .map_err(|e| format!("navigate: {e}"))?;
    for _ in 0..100 {
        if page
            .evaluate("document.readyState", false)
            .await
            .map_err(|e| e.to_string())?
            == "complete"
        {
            return Ok(page);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("page did not finish loading".into())
}

/// What the page's origin stores: its cookie and its localStorage entry.
async fn stored(page: &Page) -> Result<String, String> {
    let value = page
        .evaluate(
            "JSON.stringify([document.cookie, localStorage.getItem('who')])",
            false,
        )
        .await
        .map_err(|e| e.to_string())?;
    Ok(value.as_str().unwrap_or_default().to_owned())
}

async fn store_as(page: &Page, who: &str) -> Result<(), String> {
    page.evaluate(
        &format!("document.cookie='who={who}; max-age=3600; path=/'; localStorage.setItem('who','{who}'); 1"),
        false,
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Whether the test extension's content script marked the page (it runs after the document is idle).
async fn marked(page: &Page) -> Result<bool, String> {
    for _ in 0..40 {
        let value = page
            .evaluate("document.documentElement.dataset.momoExt === 'yes'", false)
            .await
            .map_err(|e| e.to_string())?;
        if value == true {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(false)
}

async fn launch(
    executable: &Path,
    root: &Path,
    store: &Store,
    id: &str,
) -> Result<Browser, String> {
    Browser::launch_persistent(
        config(executable, root),
        store.browser_dir(id).map_err(|e| e.to_string())?,
        Arc::new(Allow),
        Arc::new(Allow),
    )
    .await
    .map_err(|e| format!("launch persistent: {e}"))
}

async fn scenario(executable: &Path, data: &Path, url: &str) -> Result<(), String> {
    let root = data.join("disposable");
    let mut store = Store::open(data).map_err(|e| e.to_string())?;
    let work = store.create("Work").map_err(|e| e.to_string())?;
    let personal = store.create("Personal").map_err(|e| e.to_string())?;

    let ephemeral =
        Browser::launch_with_hooks(config(executable, &root), Arc::new(Allow), Arc::new(Allow))
            .await
            .map_err(|e| format!("launch ephemeral: {e}"))?;
    let first = launch(executable, &root, &store, &work.id).await?;
    let second = launch(executable, &root, &store, &personal.id).await?;
    assert!(first.is_persistent() && !ephemeral.is_persistent());
    let first_context = first
        .default_partition()
        .ok_or("work has no default context")?;
    let second_context = second
        .default_partition()
        .ok_or("personal has no default context")?;
    assert_ne!(first_context.context_id, second_context.context_id);

    // What Work stores, no other profile and no ephemeral context sees.
    let page = open(&first, &first_context, url).await?;
    store_as(&page, "work").await?;
    assert_eq!(stored(&page).await?, r#"["who=work","work"]"#);
    let other = open(&second, &second_context, url).await?;
    assert_eq!(
        stored(&other).await?,
        r#"["",null]"#,
        "personal must not see work"
    );
    let context = ephemeral
        .create_partition()
        .await
        .map_err(|e| e.to_string())?;
    let temporary = open(&ephemeral, &context, url).await?;
    assert_eq!(
        stored(&temporary).await?,
        r#"["",null]"#,
        "ephemeral must not see work"
    );
    store_as(&temporary, "ephemeral").await?;
    // DevTools targets: each browser lists only its own pages.
    for (browser, own) in [(&first, &page), (&second, &other)] {
        let targets = browser
            .command("Target.getTargets", serde_json::json!({}), None)
            .await
            .map_err(|e| e.to_string())?;
        let ids: Vec<&str> = targets["targetInfos"]
            .as_array()
            .ok_or("no targets")?
            .iter()
            .filter(|t| t["type"] == "page")
            .filter_map(|t| t["targetId"].as_str())
            .collect();
        assert_eq!(ids, vec![own.target_id.as_str()]);
    }
    other.close().await.map_err(|e| e.to_string())?;
    temporary.close().await.map_err(|e| e.to_string())?;

    // An extension added to Work runs there alone.
    let source = data.join("extension-source");
    std::fs::create_dir_all(&source).map_err(|e| e.to_string())?;
    std::fs::write(
        source.join("manifest.json"),
        r#"{"manifest_version":3,"name":"Marker","version":"1.0","content_scripts":[{"matches":["http://127.0.0.1/*"],"js":["mark.js"]}]}"#,
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(
        source.join("mark.js"),
        "document.documentElement.dataset.momoExt='yes';",
    )
    .map_err(|e| e.to_string())?;
    let review = store
        .stage_extension(&work.id, &source)
        .map_err(|e| e.to_string())?;
    let (record, folder) = store
        .commit_extension(&work.id, &review.token, false)
        .map_err(|e| e.to_string())?;
    let id = first
        .load_extension(&folder)
        .await
        .map_err(|e| format!("load: {e}"))?;
    store
        .loaded(&work.id, &record.key, &id)
        .map_err(|e| e.to_string())?;
    assert!(
        ephemeral.load_extension(&folder).await.is_err(),
        "ephemeral never runs extensions"
    );
    let with = open(&first, &first_context, url).await?;
    assert!(
        marked(&with).await?,
        "the extension runs in its own profile"
    );
    let without = open(&second, &second_context, url).await?;
    assert!(
        !marked(&without).await?,
        "the extension never runs in another profile"
    );
    without.close().await.map_err(|e| e.to_string())?;
    with.close().await.map_err(|e| e.to_string())?;

    // Revoked: gone at once, and its copy too.
    first
        .uninstall_extension(&id)
        .await
        .map_err(|e| format!("uninstall: {e}"))?;
    store
        .revoke_extension(&work.id, &record.key, true)
        .map_err(|e| e.to_string())?;
    assert!(!folder.exists());
    let after = open(&first, &first_context, url).await?;
    assert!(!marked(&after).await?, "a revoked extension stops at once");
    after.close().await.map_err(|e| e.to_string())?;
    page.close().await.map_err(|e| e.to_string())?;

    // Work keeps its sign-in across its browser's restart; the ephemeral browser's is gone with it.
    first.shutdown().await.map_err(|e| e.to_string())?;
    ephemeral.shutdown().await.map_err(|e| e.to_string())?;
    let first = launch(executable, &root, &store, &work.id).await?;
    let again = open(&first, &first.default_partition().ok_or("no context")?, url).await?;
    assert_eq!(
        stored(&again).await?,
        r#"["who=work","work"]"#,
        "work persists"
    );
    assert!(
        !marked(&again).await?,
        "a revoked extension stays gone after a restart"
    );
    again.close().await.map_err(|e| e.to_string())?;
    first.shutdown().await.map_err(|e| e.to_string())?;

    // Deleting Personal: its browser ends first, then its folder is gone for good.
    let personal_dir = store.browser_dir(&personal.id).map_err(|e| e.to_string())?;
    assert!(personal_dir.is_dir());
    second.shutdown().await.map_err(|e| e.to_string())?;
    store.delete(&personal.id).map_err(|e| e.to_string())?;
    assert!(!personal_dir.exists());
    assert!(!personal_dir.parent().ok_or("no parent")?.exists());
    store.delete(&work.id).map_err(|e| e.to_string())?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the explicitly supplied packaged Chromium test runtime"]
async fn real_chromium_persistent_profiles() {
    let executable = PathBuf::from(
        env::var_os("MOMO_PREVIEW_TEST_BROWSER").expect("MOMO_PREVIEW_TEST_BROWSER is required"),
    );
    let scratch = PathBuf::from(
        env::var_os("MOMO_PREVIEW_TEST_SCRATCH").expect("MOMO_PREVIEW_TEST_SCRATCH is required"),
    );
    assert!(scratch.is_absolute() && scratch.is_dir());
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock before epoch")
        .as_nanos();
    let data = scratch.join(format!("profiles-test-{}-{nonce}", std::process::id()));
    std::fs::create_dir_all(&data).expect("scratch data");
    let (url, server) = serve().await;
    let result = scenario(&executable, &data, &url).await;
    server.abort();
    let _ = std::fs::remove_dir_all(&data);
    result.expect("persistent profile scenario");
}
