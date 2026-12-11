//! Opt-in persistent Preview profiles in the shell (absorb item 77 unit 19, P03·P04). `shell_preview::profiles::Store`
//! owns the folders and the validation; this module runs each profile's own browser and answers main's
//! `previewProfile.*` calls on the Preview queue, so a profile is never deleted while one of its pages is being made.
//! The core asks the same calls on the shell's port (`core_ask`). For deletion, it has already closed
//! the logical tabs in every window, including pages that Memory Saver unloaded.
//!
//! - A profile's browser is launched on its first page (`profile_browser`), with the extensions added to that profile
//!   alone; its event stream ending closes only its own pages.
//! - Deleting a profile closes its pages (every DevTools view first), ends its browser, then removes its folder and
//!   answers only once the folder is gone.
//! - No call answers a path, a cookie or a password: the list names profiles and extensions only. Who may call is the
//!   core's host policy (`momo_services::browsing` `profiles_checked`: this computer's own app window, never a paired
//!   device or web page), which checks every request before main or the shell hears it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use crate::wire::WireError;
use serde_json::{Value, json};
use shell_preview::profiles::{Extension, Profile, Review, Store, partition, profile_of};
use shell_preview::{Browser, LaunchConfig};

use super::{NavigationGate, Pages, close, close_each, devtools_first, initialize};
use crate::{node_host, runtime};

struct Running {
    browser: Arc<Browser>,
    observer: tauri::async_runtime::JoinHandle<()>,
}

static STORE: OnceLock<Result<Mutex<Store>, String>> = OnceLock::new();
/// The running browser of each profile, by profile id. Held across a launch, so a profile never gets two.
static RUNNING: LazyLock<tokio::sync::Mutex<HashMap<String, Running>>> =
    LazyLock::new(Default::default);

fn with_store<R>(f: impl FnOnce(&mut Store) -> shell_preview::Result<R>) -> Result<R, WireError> {
    let store = STORE
        .get_or_init(|| {
            Store::open(&runtime().user_data)
                .map(Mutex::new)
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(|error| WireError::new("failed", error.clone()))?;
    let mut store = store.lock().expect("Preview profile store");
    f(&mut store).map_err(super::wire)
}

/// The same, off the async workers: a removal may wait for a just-ended browser's files.
async fn blocking<R: Send + 'static>(
    f: impl FnOnce(&mut Store) -> shell_preview::Result<R> + Send + 'static,
) -> Result<R, WireError> {
    tauri::async_runtime::spawn_blocking(move || with_store(f))
        .await
        .map_err(|error| WireError::new("failed", error.to_string()))?
}

/// The live browser of the profile `partition` names, launching it with that profile's extensions when none runs.
pub(crate) async fn profile_browser(partition: &str) -> Result<Arc<Browser>, String> {
    let id = profile_of(partition)
        .ok_or("not a persistent Preview profile")?
        .to_string();
    let mut running = RUNNING.lock().await;
    if let Some(current) = running.get(&id) {
        if current.browser.is_alive() {
            return Ok(Arc::clone(&current.browser));
        }
        // It ended by itself: its pages closed with its event stream.
        if let Some(ended) = running.remove(&id) {
            ended.observer.abort();
        }
        crate::sessions::preview::forget_profile(partition);
    }
    let launched = launch(&id).await.map_err(|error| error.message)?;
    let browser = Arc::clone(&launched.browser);
    running.insert(id, launched);
    Ok(browser)
}

async fn launch(id: &str) -> Result<Running, WireError> {
    let service = &runtime().preview;
    let pages = Arc::clone(&service.pages);
    let owned = id.to_string();
    let (directory, extensions, revoked) = blocking(move |store| {
        Ok((
            store.browser_dir(&owned)?,
            store.extension_dirs(&owned)?,
            store.revoked(&owned),
        ))
    })
    .await?;
    let executable = crate::runtime_inputs::preview_binary(&service.resources, service.packaged)
        .map_err(|message| WireError::new("runtime-missing", message))?;
    let browser = Arc::new(
        Browser::launch_persistent(
            LaunchConfig {
                executable,
                profile_root: service.profile_root.clone(),
                command_timeout: LaunchConfig::COMMAND_TIMEOUT,
            },
            directory,
            Arc::new(NavigationGate(Arc::clone(&pages))),
            Arc::new(initialize::Initializer),
        )
        .await
        .map_err(super::wire)?,
    );
    let started = async {
        // Revoked while the browser was down: gone before any page of the profile opens.
        for extension in &revoked {
            if let Err(error) = browser.uninstall_extension(extension).await {
                crate::log::log(
                    "preview.profile.uninstall",
                    json!({"error":error.to_string()}),
                );
            }
        }
        let owned = id.to_string();
        blocking(move |store| store.forget_revoked(&owned)).await?;
        for (key, path) in extensions {
            match browser.load_extension(&path).await {
                Ok(loaded) => {
                    let (owned, key) = (id.to_string(), key.clone());
                    blocking(move |store| store.loaded(&owned, &key, &loaded)).await?;
                }
                // One extension Chromium will not load never keeps the profile from opening.
                Err(error) => crate::log::log(
                    "preview.profile.extension",
                    json!({"error":error.to_string()}),
                ),
            }
        }
        browser
            .command("Target.setDiscoverTargets", json!({"discover":true}), None)
            .await
            .map_err(super::wire)?;
        Ok::<(), WireError>(())
    }
    .await;
    if let Err(error) = started {
        let _ = browser.shutdown().await;
        return Err(error);
    }
    let observer = tauri::async_runtime::spawn(super::observe(
        pages,
        browser.subscribe(),
        Arc::clone(&browser),
    ));
    Ok(Running { browser, observer })
}

/// Ends profile `id`'s browser (its pages are already closed). A browser that was not running is nothing to end.
async fn end(id: &str) -> Result<(), String> {
    let ended = RUNNING.lock().await.remove(id);
    crate::sessions::preview::forget_profile(&partition(id));
    let Some(ended) = ended else {
        return Ok(());
    };
    let status = ended.browser.shutdown().await;
    ended.observer.abort();
    let _ = ended.observer.await;
    status.map(|_| ()).map_err(|error| error.to_string())
}

/// Whether any open page (by its partition), DevTools views included, is one of `partition`'s.
fn still_open<'a>(open: impl IntoIterator<Item = &'a str>, partition: &str) -> bool {
    open.into_iter().any(|owner| owner == partition)
}

/// Ends profile `partition`'s browser when no page of it is left (its last one just closed). Runs on the Preview
/// queue, so no page of it is being made meanwhile.
pub(super) async fn end_if_idle(pages: &Arc<Pages>, partition: &str) {
    let Some(id) = profile_of(partition) else {
        return;
    };
    let open = still_open(
        pages
            .entries
            .lock()
            .expect("Preview pages")
            .values()
            .map(|entry| entry.partition.as_str()),
        partition,
    );
    if open {
        return;
    }
    if let Err(error) = end(id).await {
        crate::log::log("preview.profile.end", json!({"error":error}));
    }
}

/// Ends every profile browser: the Preview service is stopping and every page is closed.
pub(super) async fn end_all() -> Result<(), String> {
    let ids: Vec<String> = RUNNING.lock().await.keys().cloned().collect();
    let mut errors = Vec::new();
    for id in ids {
        if let Err(error) = end(&id).await {
            errors.push(format!("profile {id}: {error}"));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Profile `partition`'s pages among `pages` (`wc`, partition, is a DevTools view) in close order: its DevTools views
/// first (Unit 15's order), then its pages; no page of another partition.
fn close_order(pages: Vec<(u64, String, bool)>, partition: &str) -> Vec<u64> {
    devtools_first(
        pages
            .into_iter()
            .filter(|(_, owner, _)| owner == partition)
            .map(|(wc, _, devtools)| (wc, devtools))
            .collect(),
    )
}

/// Closes every page of profile `partition`, each DevTools view before the pages.
async fn close_pages(pages: &Arc<Pages>, partition: &str) -> Result<(), String> {
    let records = pages
        .entries
        .lock()
        .expect("Preview pages")
        .iter()
        .map(|(wc, entry)| (*wc, entry.partition.clone(), entry.inspects.is_some()))
        .collect();
    close_each(close_order(records, partition), |wc| close(pages, wc)).await
}

fn extension_json(extension: &Extension) -> Value {
    json!({
        "key": extension.key,
        "name": extension.name,
        "version": extension.version,
        "permissions": extension.permissions,
        "dangerous": extension.dangerous,
    })
}

fn profile_json(profile: &Profile) -> Value {
    json!({
        "id": profile.id,
        "name": profile.name,
        "created": profile.created,
        "deleting": profile.deleting,
        "extensions": profile.extensions.iter().map(extension_json).collect::<Vec<_>>(),
    })
}

fn review_json(review: &Review) -> Value {
    json!({
        "token": review.token,
        "profile": review.profile,
        "name": review.name,
        "version": review.version,
        "permissions": review.permissions,
        "dangerous": review.dangerous,
    })
}

fn list() -> Result<Value, WireError> {
    with_store(|store| {
        Ok(json!({"profiles": store.list().iter().map(profile_json).collect::<Vec<_>>()}))
    })
}

/// One `previewProfile.*` call on the Preview queue: main's (`node_host::Call`) or the core's (`core_ask`), answered
/// once through `reply`.
pub(super) struct ProfileCall {
    method: String,
    params: Value,
    reply: Box<dyn FnOnce(Result<Value, WireError>) + Send>,
}

impl ProfileCall {
    pub(super) fn from_main(call: node_host::Call) -> Self {
        Self {
            method: call.method.clone(),
            params: call.params.clone(),
            reply: Box::new(move |result| match result {
                Ok(value) => call.ok(value),
                Err(error) => call.err(&error.code, error.message),
            }),
        }
    }

    pub(super) fn refuse(self, code: &str, message: &str) {
        (self.reply)(Err(WireError::new(code, message)));
    }
}

/// The core's asks the Preview answers on the blocking pool (`core_ipc.rs` `port_ask`): a profile change here, a
/// live page's PDF or selection in `page_asks`.
pub(crate) fn core_asks(method: &str) -> bool {
    super::page_asks::core_asks(method)
        || matches!(
            method,
            "previewProfile.create"
                | "previewProfile.delete"
                | "previewProfile.pickExtension"
                | "previewProfile.commitExtension"
                | "previewProfile.discardExtension"
                | "previewProfile.revokeExtension"
        )
}

/// Answers one core ask (`core_asks`) on the blocking pool: the call waits its turn on the Preview queue as main's do.
/// `pickExtension {profile, wc}` is main's former pick: the folder dialog over the asking page's window, then the
/// shell's `stageExtension` of the chosen folder; a cancelled dialog answers null, else the review.
pub(crate) fn core_ask(method: &str, params: &Value) -> Result<Value, WireError> {
    if super::page_asks::core_asks(method) {
        return super::page_asks::core_ask(method, params);
    }
    if method != "previewProfile.pickExtension" {
        return queued(method, params.clone());
    }
    let profile = text(params, "profile")?;
    let Some(folder) = crate::page_dialogs::extension_folder(params)? else {
        return Ok(Value::Null);
    };
    let staged = queued(
        "previewProfile.stageExtension",
        json!({"profile": profile, "path": folder}),
    )?;
    Ok(staged["review"].clone())
}

/// `method` on the Preview queue, waited for on this (blocking-pool) thread.
fn queued(method: &str, params: Value) -> Result<Value, WireError> {
    let (send, receive) = std::sync::mpsc::channel();
    runtime().preview.profile(ProfileCall {
        method: method.to_owned(),
        params,
        reply: Box::new(move |result| {
            let _ = send.send(result);
        }),
    });
    receive
        .recv()
        .map_err(|_| WireError::new("gone", "Preview service stopped"))?
}

fn text(params: &Value, key: &str) -> Result<String, WireError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(String::from)
        .ok_or_else(|| WireError::new("invalid", format!("{key} is required")))
}

/// Answers one `previewProfile.*` call. Runs on the Preview queue.
pub(super) async fn handle(pages: &Arc<Pages>, call: ProfileCall) {
    let result = answer(pages, &call.method, &call.params).await;
    (call.reply)(result);
}

async fn answer(pages: &Arc<Pages>, method: &str, params: &Value) -> Result<Value, WireError> {
    let param = |key: &str| text(params, key);
    match method {
        "previewProfile.list" => list(),
        "previewProfile.create" => {
            let name = param("name")?;
            let profile = blocking(move |store| store.create(&name)).await?;
            Ok(json!({"profile": profile_json(&profile)}))
        }
        "previewProfile.delete" => {
            let id = param("id")?;
            let owned = id.clone();
            blocking(move |store| {
                if !store.list().iter().any(|profile| profile.id == owned) {
                    return Err(shell_preview::Error::new(
                        "invalid",
                        "unknown Preview profile",
                    ));
                }
                Ok(())
            })
            .await?;
            let closed = close_pages(pages, &partition(&id)).await;
            // Its files are removed only once its browser has ended: a running one would write them again.
            end(&id)
                .await
                .map_err(|message| WireError::new("cleanup", message))?;
            if let Err(message) = closed {
                crate::log::log("preview.profile.close", json!({"error":message}));
            }
            let owned = id.clone();
            blocking(move |store| store.delete(&owned)).await?;
            Ok(json!({"deleted": id}))
        }
        "previewProfile.stageExtension" => {
            let profile = param("profile")?;
            let path = PathBuf::from(param("path")?);
            let review = blocking(move |store| store.stage_extension(&profile, &path)).await?;
            Ok(json!({"review": review_json(&review)}))
        }
        "previewProfile.commitExtension" => {
            let profile = param("profile")?;
            let token = param("token")?;
            let consent = params["consent"] == true;
            let owned = profile.clone();
            let (extension, folder) =
                blocking(move |store| store.commit_extension(&owned, &token, consent)).await?;
            // A running browser of the profile runs it at once; another starts with it.
            let running = RUNNING
                .lock()
                .await
                .get(&profile)
                .map(|running| Arc::clone(&running.browser))
                .filter(|browser| browser.is_alive());
            if let Some(browser) = running {
                match browser.load_extension(&folder).await {
                    Ok(loaded) => {
                        let (owned, key) = (profile.clone(), extension.key.clone());
                        blocking(move |store| store.loaded(&owned, &key, &loaded)).await?;
                    }
                    Err(error) => {
                        let (owned, key) = (profile.clone(), extension.key.clone());
                        let _ =
                            blocking(move |store| store.revoke_extension(&owned, &key, true)).await;
                        return Err(super::wire(error));
                    }
                }
            }
            Ok(json!({"extension": extension_json(&extension)}))
        }
        "previewProfile.discardExtension" => {
            let profile = param("profile")?;
            let token = param("token")?;
            blocking(move |store| store.discard_extension(&profile, &token)).await?;
            Ok(json!({}))
        }
        "previewProfile.revokeExtension" => {
            let profile = param("profile")?;
            let key = param("key")?;
            let (owned, owned_key) = (profile.clone(), key.clone());
            let loaded = blocking(move |store| {
                Ok(store
                    .get(&owned)?
                    .extensions
                    .iter()
                    .find(|extension| extension.key == owned_key)
                    .ok_or_else(|| shell_preview::Error::new("invalid", "unknown extension"))?
                    .id
                    .clone())
            })
            .await?;
            let running = RUNNING
                .lock()
                .await
                .get(&profile)
                .map(|running| Arc::clone(&running.browser))
                .filter(|browser| browser.is_alive());
            // Off in the running browser first, so a revoke never leaves it running behind a removed record.
            if let (Some(browser), Some(id)) = (&running, &loaded) {
                browser.uninstall_extension(id).await.map_err(super::wire)?;
            }
            let live = running.is_some();
            blocking(move |store| store.revoke_extension(&profile, &key, live)).await?;
            Ok(json!({}))
        }
        other => Err(WireError::new(
            "unsupported",
            format!("{other} is not implemented by this shell"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::{close_order, core_asks, still_open};
    use crate::preview::{devtools_admissible, devtools_first};

    const WORK: &str = "preview-profile-0123456789abcdef0123456789abcdef";
    const HOME: &str = "preview-profile-fedcba9876543210fedcba9876543210";

    #[test]
    fn deleting_a_profile_closes_its_devtools_first_and_nothing_of_another_partition() {
        let pages = vec![
            (1, "preview-1".to_owned(), false),
            (2, "preview-1".to_owned(), true),
            (3, WORK.to_owned(), false),
            (4, HOME.to_owned(), false),
            (5, WORK.to_owned(), false),
            (6, WORK.to_owned(), true),
            (7, HOME.to_owned(), true),
        ];
        assert_eq!(close_order(pages.clone(), WORK), vec![6, 3, 5]);
        assert_eq!(close_order(pages, HOME), vec![7, 4]);
        assert!(close_order(vec![(1, "preview-1".to_owned(), false)], WORK).is_empty());
    }

    #[test]
    fn the_core_asks_each_change_and_never_a_list() {
        for method in [
            "previewProfile.create",
            "previewProfile.delete",
            "previewProfile.pickExtension",
            "previewProfile.commitExtension",
            "previewProfile.discardExtension",
            "previewProfile.revokeExtension",
        ] {
            assert!(core_asks(method), "{method}");
        }
        for method in [
            "previewProfile.list",
            "previewProfile.stageExtension",
            "shell.openPath",
        ] {
            assert!(!core_asks(method), "{method}");
        }
    }

    #[test]
    fn a_profile_browser_ends_only_once_no_page_of_that_profile_is_left() {
        assert!(still_open([WORK, "preview-1"], WORK));
        // Another profile's or a temporary page keeps nothing of this one alive.
        assert!(!still_open([HOME, "preview-1", "preview-visual-1"], WORK));
        assert!(!still_open([], WORK));
    }

    #[test]
    fn closing_a_window_or_the_service_with_a_profile_page_docked_still_closes_devtools_first() {
        // CloseParent and serve()'s shutdown hand every page of every browser to devtools_first.
        assert_eq!(
            devtools_first(vec![
                (3, false),
                (1, false),
                (6, true),
                (2, true),
                (5, false)
            ]),
            vec![6, 2, 3, 1, 5]
        );
    }

    #[test]
    fn devtools_never_cross_a_profile_or_the_ephemeral_boundary() {
        assert!(devtools_admissible(false, WORK, WORK, false).is_ok());
        for partition in [HOME, "preview-1", "preview-visual-1"] {
            assert_eq!(
                devtools_admissible(false, WORK, partition, false)
                    .unwrap_err()
                    .code,
                "denied"
            );
            assert_eq!(
                devtools_admissible(false, partition, WORK, false)
                    .unwrap_err()
                    .code,
                "denied"
            );
        }
    }
}
