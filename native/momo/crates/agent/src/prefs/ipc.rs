//! Direct core IPC handlers for all `prefs:*` channels (9 channels, H(c), routed
//! `tauri-shell -> momo-core`).
//!
//! The store owns reads and writes and emits each committed edit to the desktop mirror.
//!
//! Preference mutations (`prefs:set`, `prefs:update-launch-profile`, `prefs:update-sidebar`) enqueue
//! synchronously onto a per-caller FIFO write lane before returning their async future, guaranteeing that
//! back-to-back writes from the same window/connection execute strictly in arrival order even
//! across independently spawned `Dir::Invoke` tasks.

use super::page;
use crate::relock::Relock;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock};

use momo_remote::remote::devices::host_call;
use momo_services::browsers;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::ipc::{BinOutcome, Handled, HandledBin, IpcContext};
use crate::server::{Events, Fault, Registry, Reply};

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    prefs_file: String,
    locale: String,
    #[serde(default)]
    browser_probe: Value,
    agent_desktop: Option<DesktopSources>,
}

// Facts from the main connection that registered this profile. The core can also receive an
// explicit userData from the shell before main attaches.
static PROFILE: Mutex<Option<(Events, Profile)>> = Mutex::new(None);

pub fn register(registry: &mut Registry) {
    registry.add("prefs.bind", |call| {
        Box::pin(async move {
            let profile = call.params::<Profile>()?;
            // Seed before a window can read its first-visit tours. A spotlight would
            // otherwise cover the controls a headless run is exercising.
            seed_test_guide(&profile.prefs_file, |key| {
                std::env::var(key).as_deref() == Ok("1")
            })?;
            *PROFILE.relock() = Some((call.events, profile));
            Reply::json(&())
        })
    });
}

fn seed_test_guide(file: &str, enabled: impl Fn(&str) -> bool) -> Result<(), Fault> {
    if enabled("MOMO_HEADLESS") && !enabled("MOMO_TEST_TOURS") {
        super::update(file, "starterGuide", |saved| {
            saved.is_none().then(|| json!({"seenAll":true}))
        })?;
    }
    Ok(())
}

fn profile_fact<T>(read: impl FnOnce(&Profile) -> T) -> Option<T> {
    let profile = PROFILE.relock();
    let (owner, facts) = profile.as_ref()?;
    owner.same_output(owner).then(|| read(facts))
}

/// Window and sidecar mirrors receive edits in commit order. A writer with an explicit profile
/// works before the desktop binds and does not wait on a round trip back through main.
pub fn profile_events() -> Option<Events> {
    PROFILE.relock().as_ref().map(|(owner, _)| owner.clone())
}

fn publish(event: &str, data: Value) {
    if let Some(owner) = profile_events() {
        owner.send(event, &data);
    }
}

static LAYOUT_CHANGED: OnceLock<fn()> = OnceLock::new();

/// What runs after an edit here that moves the sidebar's layout (a pin, an archive, an order): the project list, which
/// tells the paired computers that show this one's section. The first owner stays.
pub fn on_layout_changed(run: fn()) {
    let _ = LAYOUT_CHANGED.set(run);
}

static KEY_CHANGED: OnceLock<fn(&str)> = OnceLock::new();

/// What runs with the key of every preference written here, by a window, a page or a paired computer: a service that
/// acts at the change itself (the updaters), not at its next read. The first owner stays.
pub fn on_key_changed(run: fn(&str)) {
    let _ = KEY_CHANGED.set(run);
}

fn changed(ctx: &IpcContext, effect: Value) {
    notify_change(ctx.caller.window, effect);
}

pub fn archive_worker(file: &str, id: &str) -> Result<(), Fault> {
    if super::sidebar::archive_worker(file, id)? {
        notify_change(
            None,
            json!({"key": super::sidebar::KEY, "refreshProjects": true, "log": null}),
        );
    }
    Ok(())
}

fn notify_change(window: Option<i64>, effect: Value) {
    // The private mirror receives extra effects such as logging information.
    // Other pages receive only the key and read their own preference overlay.
    momo_remote::pages::broadcast_except("prefs:changed", json!({"key":effect["key"]}), window);
    if let (Some(run), Some(key)) = (KEY_CHANGED.get(), effect["key"].as_str()) {
        run(key);
    }
    if effect["refreshProjects"] == true
        && let Some(run) = LAYOUT_CHANGED.get()
    {
        run();
    }
    publish("prefs.changed", json!({"window":window,"effect":effect}));
}

/// Resolve the UI language from the stored choice, then the shell's app locale (mainT).
pub async fn ui_language(ctx: IpcContext) -> Result<&'static str, Fault> {
    with_file(ctx, |file| {
        let stored = super::get(file, "language")?;
        Ok(match stored.as_ref().and_then(Value::as_str) {
            Some("ko") => "ko",
            Some("en") => "en",
            _ if profile_fact(|p| p.locale.to_ascii_lowercase().starts_with("ko"))
                == Some(true) =>
            {
                "ko"
            }
            _ => "en",
        })
    })
    .await
}

struct WriteJob {
    run: HandledBin,
    reply: oneshot::Sender<BinOutcome>,
}

static WRITE_LANES: LazyLock<Mutex<HashMap<String, mpsc::UnboundedSender<WriteJob>>>> =
    LazyLock::new(Mutex::default);

fn write_lanes() -> MutexGuard<'static, HashMap<String, mpsc::UnboundedSender<WriteJob>>> {
    WRITE_LANES.relock()
}

/// Enqueues a preference write synchronously on `caller_key`'s FIFO lane so arrival order is preserved before
/// `ipc/mod.rs` spawns the invoke reply task.
fn enqueue_write_bin(caller_key: String, run: HandledBin) -> HandledBin {
    let (reply, answer) = oneshot::channel();
    let job = WriteJob { run, reply };
    let mut lanes = write_lanes();
    let job = match lanes.get(&caller_key) {
        Some(lane) => match lane.send(job) {
            Ok(()) => None,
            Err(mpsc::error::SendError(job)) => Some(job),
        },
        None => Some(job),
    };
    if let Some(job) = job {
        let (lane, queue) = mpsc::unbounded_channel();
        let _ = lane.send(job);
        lanes.insert(caller_key.clone(), lane);
        tokio::spawn(drain_write_lane(caller_key, queue));
    }
    drop(lanes);
    Box::pin(async move {
        answer.await.unwrap_or_else(|_| {
            Err(Fault::new(
                "internal",
                "The preference write lane ended before it answered",
            ))
        })
    })
}

fn enqueue_write(caller_key: String, run: Handled) -> Handled {
    let fut = enqueue_write_bin(
        caller_key,
        Box::pin(async move { run.await.map(|value| (value, None)) }),
    );
    Box::pin(async move { fut.await.map(|(value, _)| value) })
}

async fn drain_write_lane(key: String, mut queue: mpsc::UnboundedReceiver<WriteJob>) {
    loop {
        let job = {
            let mut lanes = write_lanes();
            match queue.try_recv() {
                Ok(job) => job,
                Err(_) => {
                    lanes.remove(&key);
                    return;
                }
            }
        };
        let _ = job.reply.send(job.run.await);
    }
}

fn coded_fault(fault: Fault) -> Fault {
    if matches!(
        fault.code.as_ref(),
        "invalid_preference_key" | "invalid_launch_profile"
    ) {
        fault.marked()
    } else {
        fault
    }
}

/// Resolves `user_data` (including relative `--user-data-dir` paths and `..` segments) lexically
/// like Node's `path.join(path.resolve(userData), "prefs.json")`, preserving `symlink/..` parity
/// with Node while `prefs::file_key` canonicalizes the deepest existing ancestor for the shared
/// `FILES` lock.
fn resolve_prefs_file(user_data: &Path) -> Result<String, Fault> {
    let abs = if user_data.is_absolute() {
        user_data.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| Fault::new("io", format!("cannot resolve userData: {error}")))?
            .join(user_data)
    };
    let dir = super::clean_path(&abs);
    Ok(dir.join("prefs.json").to_string_lossy().into_owned())
}

/// Run a file operation on the blocking pool against the same in-memory prefs owner as the hub.
pub fn with_file<T: Send + 'static>(
    ctx: IpcContext,
    work: impl FnOnce(&str) -> Result<T, Fault> + Send + 'static,
) -> std::pin::Pin<Box<dyn Future<Output = Result<T, Fault>> + Send>> {
    Box::pin(async move {
        // ipc.start without userData uses the prefs store main opened for this profile.
        let file = match ctx.user_data {
            Some(dir) => resolve_prefs_file(&dir)?,
            None => profile_fact(|p| p.prefs_file.clone()).ok_or_else(|| {
                Fault::new("prefs_unavailable", "Preferences service is not connected")
            })?,
        };
        crate::server::on_pool(move || work(&file), "Preference file operation panicked")
            .await?
            .map_err(coded_fault)
    })
}

pub fn ipc_get(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        with_file(ctx, move |file| {
            let payload = args.first().and_then(Value::as_object).ok_or_else(|| {
                Fault::new("invalid_preference_key", "Invalid preference request")
            })?;
            match payload.get("key") {
                None => super::store(file).map(|map| Some(Value::Object(map))),
                Some(Value::String(key)) if key.is_empty() => {
                    super::store(file).map(|map| Some(Value::Object(map)))
                }
                Some(Value::String(key)) => super::get(file, key),
                _ => Err(Fault::new(
                    "invalid_preference_key",
                    "Invalid preference key",
                )),
            }
        })
        .await
    })
}

/// The model switches have live effects of their own (pool and hosted sessions).
/// Both settings APIs must use the same writer, installed by momo-core's models module.
type ModelWriter = fn(IpcContext, Vec<Value>) -> Handled;
static MODEL_WRITERS: OnceLock<[(&str, ModelWriter); 2]> = OnceLock::new();

pub fn install_model_writers(writers: [(&'static str, ModelWriter); 2]) {
    let _ = MODEL_WRITERS.set(writers);
}

pub fn ipc_set(ctx: IpcContext, args: Vec<Value>, bin: Option<Vec<u8>>) -> HandledBin {
    enqueue_write_bin(
        ctx.caller.key.clone(),
        Box::pin(async move {
            let mut payload = args.into_iter().next().unwrap_or(Value::Null);
            let key = payload["key"]
                .as_str()
                .ok_or_else(|| page::invalid("Invalid preference key"))?
                .to_owned();
            if payload.get("device").is_some() {
                // The host applies the setting and triggers the same checks as its own Settings window.
                let (Some(host), "toolsAutoUpdate", Some(enabled)) =
                    (device(&payload), key.as_str(), payload["value"].as_bool())
                else {
                    return Err(page::invalid("Invalid paired computer preference"));
                };
                host_call::page_request(
                    host,
                    "host.cliTools.setAutoUpdate",
                    json!({"enabled":enabled}),
                    None,
                )
                .await?;
                return Ok((None, None));
            }
            let mut value = payload
                .as_object_mut()
                .and_then(|object| object.remove("value"));
            if let (Some(value), Some(bin)) = (&mut value, bin) {
                page::buffers(value, &bin);
            }
            page::normalize(&key, &mut value);
            page::check(&key, value.as_ref())?;
            let effect = if let Some((_, write)) = MODEL_WRITERS
                .get()
                .and_then(|writers| writers.iter().find(|(k, _)| *k == key))
            {
                write(ctx.clone(), value.into_iter().collect()).await?;
                json!({"key":key,"machine":true})
            } else {
                let effect = if key == "language" {
                    json!({"key":key,"value":value})
                } else {
                    json!({"key":key})
                };
                with_file(ctx.clone(), move |file| page::store(file, &key, value)).await?;
                effect
            };
            changed(&ctx, effect);
            Ok((None, None))
        }),
    )
}

pub fn ipc_update_sidebar(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let key = ctx.caller.key.clone();
    enqueue_write(
        key,
        Box::pin(async move {
            let from = if ctx.caller.window.is_some_and(|win| win < 0) {
                "web"
            } else {
                "window"
            };
            let applied = with_file(ctx.clone(), move |file| {
                super::sidebar::update(file, args.first().unwrap_or(&Value::Null), from)
                    .map(|change| change.page_effects())
            })
            .await?;
            changed(&ctx, applied);
            Ok(None)
        }),
    )
}

/// A paired computer moved this computer's session file: its pin follows, and every window here hears of it.
pub async fn sidebar_session_moved(
    ctx: &IpcContext,
    from: String,
    to: String,
) -> Result<(), Fault> {
    let moved = with_file(ctx.clone(), move |file| {
        super::sidebar::move_pin(file, &from, &to)
    })
    .await?;
    if moved {
        changed(
            ctx,
            json!({"key": super::sidebar::KEY, "refreshProjects": true, "log": null}),
        );
    }
    Ok(())
}

/// Changes which sessions are hidden from agents (`sidebar::change_hidden`); every window hears of it.
pub async fn sidebar_hidden(
    ctx: &IpcContext,
    change: impl FnOnce(&mut Vec<String>) + Send + 'static,
) -> Result<bool, Fault> {
    let moved = with_file(ctx.clone(), move |file| {
        super::sidebar::change_hidden(file, change)
    })
    .await?;
    if moved {
        // The window that asked for the move did not write this itself, so it is told as well.
        let mut told = ctx.clone();
        told.caller.window = None;
        changed(
            &told,
            json!({"key": super::sidebar::KEY, "refreshProjects": false, "log": null}),
        );
    }
    Ok(moved)
}

fn device(payload: &Value) -> Option<&str> {
    momo_remote::remote::devices::machine::device(payload.get("device"))
}

fn launch_profile(ctx: IpcContext, args: Vec<Value>, write: bool) -> Handled {
    let payload = args.first().cloned().unwrap_or(Value::Null);
    if let Some(device) = device(&payload).map(str::to_owned) {
        return Box::pin(async move {
            let mut params = json!({});
            for key in ["cwd", "patch"] {
                if (write || key == "cwd")
                    && let Some(value) = payload.get(key)
                {
                    params[key] = value.clone();
                }
            }
            let method = if write {
                "launchProfile.update"
            } else {
                "launchProfile.get"
            };
            host_call::page_request(&device, method, params, None)
                .await
                .map(Some)
        });
    }
    with_file(ctx, move |file| {
        let profile = if write {
            super::launch_profile::update(file, &payload["cwd"], &payload["patch"])
        } else {
            super::launch_profile::get(file, &payload["cwd"])
        };
        profile.map(|map| Some(Value::Object(map)))
    })
}

pub fn ipc_get_launch_profile(ctx: IpcContext, args: Vec<Value>) -> Handled {
    launch_profile(ctx, args, false)
}

pub fn ipc_update_launch_profile(ctx: IpcContext, args: Vec<Value>) -> Handled {
    enqueue_write(
        ctx.caller.key.clone(),
        Box::pin(async move { launch_profile(ctx, args, true).await }),
    )
}

fn browser_probe() -> Result<Value, Fault> {
    profile_fact(|p| p.browser_probe.clone())
        .filter(Value::is_object)
        .ok_or_else(|| Fault::new("prefs_unavailable", "Browser probe is not connected"))
}

pub fn ipc_default_browser_status(_: IpcContext, _: Vec<Value>) -> Handled {
    Box::pin(async {
        let answer = browsers::status(browser_probe()?).await?;
        let result: Value = serde_json::from_str(answer.result.get()).map_err(Fault::internal)?;
        if result["changed"] == true {
            publish("prefs.browserChanged", Value::Null);
        }
        Ok(Some(result["status"].clone()))
    })
}

// The application layer supplies the profile-aware omp resolver and the shell's file manager.
type RelayFuture<T> = crate::hooks::Boxed<'static, Result<T, Fault>>;
pub struct Relay {
    pub omp: fn() -> RelayFuture<Value>,
    pub reveal: fn(String) -> RelayFuture<()>,
}

static RELAY: OnceLock<Relay> = OnceLock::new();

pub fn install_relay(relay: Relay) {
    let _ = RELAY.set(relay);
}

pub fn ipc_default_browser_install_relay(_: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let missing = || Fault::new("port_error", "That browser is not installed");
        let id: browsers::Id =
            serde_json::from_value(args.first().unwrap_or(&Value::Null)["browser"].clone())
                .map_err(|_| missing())?;
        let facts = browser_probe()?;
        let params = serde_json::from_value(facts["probe"].clone()).map_err(Fault::internal)?;
        let browser = browsers::installed(params)
            .await?
            .into_iter()
            .find(|browser| browser.id == id)
            .ok_or_else(missing)?;
        let relay = RELAY
            .get()
            .ok_or_else(|| Fault::new("prefs_unavailable", "Browser relay is not connected"))?;
        let omp = (relay.omp)().await?;
        let native: Vec<browsers::Id> =
            serde_json::from_value(facts["nativeHostBrowsers"].clone()).map_err(Fault::internal)?;
        if !native.contains(&id) {
            return Err(Fault::new(
                "port_error",
                format!(
                    "omp does not register a native messaging host for {} on this platform",
                    browser.name
                ),
            ));
        }
        let params = serde_json::from_value(
            json!({"omp":omp,"id":id,"home":facts["probe"]["places"]["home"]}),
        )
        .map_err(Fault::internal)?;
        let scope = crate::server::Scope::detached();
        let dir = browsers::install(params, scope.clone()).await?;
        // The instructions remain usable through the revealed folder even if opening the browser fails.
        (relay.reveal)(dir.clone()).await?;
        browsers::open_extensions(browser, scope).await?;
        Ok(Some(json!({"dir":dir})))
    })
}

/// Trusted launch facts for the core's permission requests. Never take an executable from the page.
#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopSources {
    pub tools_dir: String,
    pub bundle_dir: String,
    pub minimum: String,
    pub cwd: String,
}

pub fn desktop_sources() -> Option<DesktopSources> {
    profile_fact(|p| p.agent_desktop.clone()).flatten()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::json;

    use super::*;
    use crate::server::Events;
    use crate::test_ipc_context as ctx;

    #[test]
    fn only_a_fresh_headless_profile_skips_tours_unless_requested() {
        let dir = tempfile::tempdir().unwrap();
        let file = resolve_prefs_file(dir.path()).unwrap();
        let guide = || super::super::get(&file, "starterGuide").unwrap();
        seed_test_guide(&file, |_| false).unwrap();
        assert_eq!(guide(), None);
        seed_test_guide(&file, |_| true).unwrap();
        assert_eq!(guide(), None);
        let headless = |key: &str| key == "MOMO_HEADLESS";
        seed_test_guide(&file, headless).unwrap();
        assert_eq!(guide(), Some(json!({"seenAll":true})));
        let saved = json!({"toursSeen":["shell"]});
        super::super::set(&file, "starterGuide", saved.clone()).unwrap();
        seed_test_guide(&file, headless).unwrap();
        assert_eq!(guide(), Some(saved));
    }

    #[tokio::test]
    async fn publishes_commits_and_browser_changes_without_a_port() {
        let _guard = crate::TEST_LOCK.lock().await;
        *PROFILE.relock() = None;

        assert_eq!(
            ipc_get_launch_profile(ctx(Some(1), None), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "prefs_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let dir = tempfile::tempdir().unwrap();
        let file = resolve_prefs_file(dir.path()).unwrap();
        super::super::set(&file, "fontSize", json!(16)).unwrap();
        let local = IpcContext {
            user_data: Some(dir.path().to_owned()),
            ..ctx(Some(2), None)
        };
        let mut registry = Registry::default();
        register(&mut registry);
        registry.get("prefs.bind").unwrap()(crate::server::Call {
            params: serde_json::value::to_raw_value(
                &json!({"prefsFile":file,"locale":"ko-KR","browserProbe":{
                    "nativeHostBrowsers":["chrome"],
                    "probe":{
                        "places":{"platform":"darwin","home":dir.path(),"appDirs":[dir.path()],"programDirs":[],"localAppData":dir.path()},
                        "browsers":[{"id":"chrome","name":"Google Chrome"}],
                        "ego":{"home":dir.path(),"cwd":dir.path(),"pathEnv":""},
                        "refresh":true
                    }
                }}),
            )
            .unwrap(),
            scope: crate::server::Scope::detached(),
            bin: None,
            events: events.clone(),
        })
        .await
        .unwrap();
        assert_eq!(
            ipc_get(ctx(Some(2), None), vec![json!({"key":"missing"})])
                .await
                .unwrap(),
            None
        );
        assert_eq!(ui_language(ctx(Some(2), None)).await.unwrap(), "ko");
        super::super::set(&file, "language", json!("en")).unwrap();
        assert_eq!(ui_language(local.clone()).await.unwrap(), "en");
        assert!(frames.try_recv().is_err());
        assert_eq!(
            ipc_get(local.clone(), vec![json!({"key":"fontSize"})])
                .await
                .unwrap(),
            Some(json!(16))
        );
        assert_eq!(
            ipc_get(local.clone(), vec![]).await.unwrap_err().code,
            "invalid_preference_key"
        );
        assert_eq!(
            ipc_get(local.clone(), vec![json!({"key":null})])
                .await
                .unwrap_err()
                .code,
            "invalid_preference_key"
        );

        // Recheck settings against the same native snapshot as a spawn. Only a change reaches live tabs.
        let status = || ipc_default_browser_status(local.clone(), vec![]);
        assert_eq!(status().await.unwrap().unwrap()["browsers"], json!([]));
        for id in ["missing", "chrome"] {
            let err = ipc_default_browser_install_relay(local.clone(), vec![json!({"browser":id})])
                .await
                .unwrap_err();
            assert_eq!(err.message, "That browser is not installed");
        }
        assert!(frames.try_recv().is_err());
        std::fs::create_dir(dir.path().join("Google Chrome.app")).unwrap();
        let refresh = tokio::spawn(status());
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["event"], "prefs.browserChanged");
        let installed = refresh.await.unwrap().unwrap().unwrap();
        assert_eq!(installed["browsers"][0]["id"], "chrome");
        assert_eq!(status().await.unwrap(), Some(installed));
        assert!(frames.try_recv().is_err());

        static HEARD: Mutex<Vec<String>> = Mutex::new(Vec::new());
        on_key_changed(|key| HEARD.relock().push(key.to_owned()));
        let set_val = tokio::spawn(ipc_set(
            ctx(Some(2), None),
            vec![json!({"key": "fontSize", "value": 18})],
            None,
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["event"], "prefs.changed");
        assert_eq!(set_val.await.unwrap().unwrap(), (None, None));
        // A service that acts at the change (the updaters) hears the key once it is stored.
        assert!(HEARD.relock().iter().any(|key| key == "fontSize"));
        assert_eq!(
            super::super::get(&file, "fontSize").unwrap(),
            Some(json!(18))
        );

        let sidebar = tokio::spawn(ipc_update_sidebar(
            IpcContext {
                user_data: local.user_data.clone(),
                ..ctx(Some(-4), Some("conn-p"))
            },
            vec![json!({"op": "touch-workspace", "cwd": dir.path()})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["event"], "prefs.changed");
        assert_eq!(parsed["data"]["effect"]["key"], "sidebar");
        assert_eq!(parsed["data"]["effect"]["refreshProjects"], false);
        assert_eq!(parsed["data"]["window"], -4);
        assert_eq!(sidebar.await.unwrap().unwrap(), None);

        assert_eq!(
            ipc_update_launch_profile(
                local.clone(),
                vec![json!({"cwd":dir.path(),"patch":{"noRules":true}})]
            )
            .await
            .unwrap(),
            Some(json!({"noRules":true}))
        );
        assert_eq!(
            ipc_get_launch_profile(local, vec![json!({"cwd":dir.path()})])
                .await
                .unwrap(),
            Some(json!({"noRules":true}))
        );
        super::super::flush(std::time::Duration::from_secs(5));

        *PROFILE.relock() = None;
    }

    #[tokio::test]
    async fn account_rotation_stores_its_mode_and_legacy_even_as_drain() {
        let _guard = crate::TEST_LOCK.lock().await;
        *PROFILE.relock() = None;
        let dir = tempfile::tempdir().unwrap();
        let file = resolve_prefs_file(dir.path()).unwrap();
        let local = || IpcContext {
            user_data: Some(dir.path().to_owned()),
            ..ctx(Some(3), None)
        };
        let set = |value: Value| {
            ipc_set(
                local(),
                vec![json!({"key": "accountRotation", "value": value})],
                None,
            )
        };
        for (written, stored) in [("drain", "drain"), ("quota", "quota"), ("even", "drain")] {
            assert_eq!(
                set(json!(written)).await.unwrap(),
                (None, None),
                "{written}"
            );
            assert_eq!(
                super::super::get(&file, "accountRotation").unwrap(),
                Some(json!(stored)),
                "{written}"
            );
        }
        for refused in [json!("other"), json!(true)] {
            let err = set(refused.clone()).await.unwrap_err();
            assert_eq!(err.code, "invalid_preference_key", "{refused}");
            assert!(
                err.message.contains("Invalid account rotation"),
                "{}",
                err.message
            );
        }
        assert_eq!(
            super::super::get(&file, "accountRotation").unwrap(),
            Some(json!("drain"))
        );
        super::super::flush(std::time::Duration::from_secs(5));
    }

    #[tokio::test]
    async fn paired_writes_validate_and_use_the_host_link_without_main() {
        for (payload, code) in [
            (
                json!({"key":"toolsAutoUpdate","value":false,"device":"unknown"}),
                "remote_unknown_device",
            ),
            (
                json!({"key":"theme","value":false,"device":"unknown"}),
                "invalid_preference_key",
            ),
            (
                json!({"key":"toolsAutoUpdate","value":"false","device":"unknown"}),
                "invalid_preference_key",
            ),
            (
                json!({"key":"toolsAutoUpdate","value":false,"device":null}),
                "invalid_preference_key",
            ),
        ] {
            let err = ipc_set(ctx(Some(1), None), vec![payload], None)
                .await
                .unwrap_err();
            assert_eq!(err.code, code);
            assert!(err.message.starts_with(&format!("[{code}] ")));
        }
    }

    #[tokio::test]
    async fn writes_store_binary_tails_before_notifying_in_caller_order() {
        let _guard = crate::TEST_LOCK.lock().await;
        *PROFILE.relock() = None;

        let (events, _tx, mut frames) = Events::capture();
        *PROFILE.relock() = Some((
            events,
            Profile {
                prefs_file: String::new(),
                locale: "en".into(),
                browser_probe: Value::Null,
                agent_desktop: None,
            },
        ));

        let dir = tempfile::tempdir().unwrap();
        let file = resolve_prefs_file(dir.path()).unwrap();
        let caller = |window| IpcContext {
            user_data: Some(dir.path().to_owned()),
            ..ctx(Some(window), None)
        };
        // Enqueue three back-to-back writes from the same window (`w9`) without awaiting any of them, plus one from a
        // separate window (`w10`). Even if we poll the later futures first, `w9`'s writes must emit changes strictly
        // in arrival order (1 -> 2 -> 3), while `w10` is independent.
        let first = ipc_set(
            caller(9),
            vec![json!({"key": "theme", "value": "first"})],
            None,
        );
        let second = ipc_set(
            caller(9),
            vec![json!({"key": "blob", "value": {"$binRef": [0, 3]}})],
            Some(vec![7, 8, 9]),
        );
        let third = ipc_update_launch_profile(
            IpcContext {
                user_data: Some(dir.path().to_owned()),
                ..ctx(Some(9), None)
            },
            vec![json!({"cwd": dir.path(), "patch": {"noRules": true}})],
        );
        let other_win = ipc_set(
            caller(10),
            vec![json!({"key": "other", "value": true})],
            None,
        );

        // Spawn in reverse order to prove execution order depends on enqueue arrival, not task poll order.
        let h3 = tokio::spawn(third);
        let h2 = tokio::spawn(second);
        let h1 = tokio::spawn(first);
        let ho = tokio::spawn(other_win);

        assert_eq!(h3.await.unwrap().unwrap(), Some(json!({"noRules": true})));
        assert_eq!(h2.await.unwrap().unwrap(), (None, None));
        assert_eq!(h1.await.unwrap().unwrap(), (None, None));
        assert_eq!(ho.await.unwrap().unwrap(), (None, None));
        let mut by_window = HashMap::<i64, Vec<Value>>::new();
        for _ in 0..3 {
            let frame = frames.try_recv().unwrap();
            let (head, bin) = frame.parts();
            assert!(bin.is_none());
            let parsed: Value = serde_json::from_slice(head).unwrap();
            assert_eq!(parsed["event"], "prefs.changed");
            let window = parsed["data"]["window"].as_i64().unwrap();
            by_window
                .entry(window)
                .or_default()
                .push(parsed["data"]["effect"].clone());
        }
        assert_eq!(
            by_window[&9],
            vec![json!({"key":"theme"}), json!({"key":"blob"})]
        );
        assert_eq!(by_window[&10], vec![json!({"key":"other"})]);
        assert_eq!(
            super::super::get(&file, "theme").unwrap(),
            Some(json!("first"))
        );
        assert_eq!(
            super::super::get(&file, "blob").unwrap(),
            Some(json!({"type":"Buffer","data":[7,8,9]}))
        );
        assert!(frames.try_recv().is_err());
        super::super::flush(std::time::Duration::from_secs(5));

        *PROFILE.relock() = None;
    }

    #[tokio::test]
    async fn local_get_launch_profile_reads_prefs_directly_and_resolves_relative_user_data() {
        let _guard = crate::TEST_LOCK.lock().await;
        *PROFILE.relock() = None;

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("prefs.json").to_string_lossy().into_owned();
        let cwd = if cfg!(windows) {
            json!("C:\\work\\app")
        } else {
            json!("/work/app")
        };
        super::super::launch_profile::update(&file, &cwd, &json!({ "noRules": true })).unwrap();

        let mut local_ctx = ctx(Some(1), None);
        local_ctx.user_data = Some(dir.path().to_path_buf());
        let answered = ipc_get_launch_profile(local_ctx.clone(), vec![json!({ "cwd": cwd })])
            .await
            .unwrap();
        assert_eq!(answered, Some(json!({ "noRules": true })));

        // Non-canonical spelling (`dir/sub/..`) resolves to the exact same `FILES` lock and sees in-memory state.
        let sub = dir.path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let mut dotdot_ctx = ctx(Some(1), None);
        dotdot_ctx.user_data = Some(sub.join(".."));
        let answered_dotdot = ipc_get_launch_profile(dotdot_ctx, vec![json!({ "cwd": cwd })])
            .await
            .unwrap();
        assert_eq!(answered_dotdot, Some(json!({ "noRules": true })));

        // A genuinely relative `--user-data-dir` resolves cleanly without failing `is_absolute`.
        let cwd_now = std::env::current_dir().unwrap();
        let rel_parent = PathBuf::from("../../target");
        let (rel_base, rel_prefix) = if cwd_now.join(&rel_parent).is_dir() {
            (cwd_now.join(&rel_parent), rel_parent)
        } else {
            (cwd_now, PathBuf::from("."))
        };
        let rel_dir = tempfile::tempdir_in(&rel_base).unwrap();
        let rel_name = rel_dir.path().file_name().unwrap();
        let rel_file = rel_dir
            .path()
            .join("prefs.json")
            .to_string_lossy()
            .into_owned();
        super::super::launch_profile::update(&rel_file, &cwd, &json!({ "noLsp": true })).unwrap();
        let mut rel_ctx = ctx(Some(1), None);
        rel_ctx.user_data = Some(rel_prefix.join(rel_name));
        let answered_rel = ipc_get_launch_profile(rel_ctx, vec![json!({ "cwd": cwd })])
            .await
            .unwrap();
        assert_eq!(answered_rel, Some(json!({ "noLsp": true })));
        super::super::flush(std::time::Duration::from_secs(5));

        // Invalid relative workspace preserves `[invalid_launch_profile] ` coded error format.
        let err = ipc_get_launch_profile(local_ctx.clone(), vec![json!({ "cwd": "relative" })])
            .await
            .unwrap_err();
        assert_eq!(err.code, "invalid_launch_profile");
        assert!(err.message.starts_with("[invalid_launch_profile] "));

        // An unknown paired host fails on the link without consulting main.
        let err = ipc_get_launch_profile(
            local_ctx,
            vec![json!({ "cwd": cwd, "device": "studio-mac" })],
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "remote_unknown_device");
    }

    #[test]
    fn resolve_prefs_file_and_file_key_preserve_lexical_node_parity() {
        let dir = tempfile::tempdir().unwrap();
        // Before a nested profile directory exists on disk, `file_key` canonicalizes the deepest
        // existing ancestor so it matches the key produced after the directory is created.
        let future_profile = dir.path().join("nested").join("new-profile");
        let resolved = resolve_prefs_file(&future_profile).unwrap();
        assert_eq!(PathBuf::from(&resolved), future_profile.join("prefs.json"));
        let key_before = super::super::file_key(Path::new(&resolved));
        std::fs::create_dir_all(&future_profile).unwrap();
        let key_after = super::super::file_key(&future_profile.join("prefs.json"));
        assert_eq!(key_before, key_after);

        // `symlink/..` resolves lexically to the symlink's parent (matching Node's `path.resolve`),
        // not to the symlink target's parent.
        let target = dir.path().join("real").join("deep");
        std::fs::create_dir_all(&target).unwrap();
        let link = dir.path().join("link");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&target, &link).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&target, &link).is_ok();
        if linked {
            let through_link_parent = resolve_prefs_file(&link.join("..")).unwrap();
            assert_eq!(
                PathBuf::from(&through_link_parent),
                dir.path().join("prefs.json")
            );
            assert_eq!(
                super::super::file_key(Path::new(&through_link_parent)),
                super::super::file_key(&dir.path().join("prefs.json")),
            );
        }
    }
}
