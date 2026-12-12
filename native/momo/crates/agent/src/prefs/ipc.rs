//! Direct core IPC handlers for all `prefs:*` channels (9 channels, H(c), routed
//! `tauri-shell -> momo-core`).
//!
//! The store owns reads and writes. Main applies the live effects after a commit. The inspector
//! can intercept get, set and launch profile edits before their normal paths, including on a paired host.
//!
//! Preference mutations (`prefs:set`, `prefs:update-launch-profile`, `prefs:update-sidebar`) enqueue
//! synchronously onto a per-caller FIFO write lane before returning their async future, guaranteeing that
//! back-to-back writes from the same window/connection execute and reach Node strictly in arrival order even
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

use crate::ipc::port::IpcPort;
use crate::ipc::{BinOutcome, Handled, HandledBin, IpcContext};
use crate::server::{Events, Fault, Registry};

static PORT: IpcPort = IpcPort::new("prefs_unavailable", "Preferences service is not connected");

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    prefs_file: String,
    locale: String,
    #[serde(default)]
    browser_probe: Value,
}

// Facts from the main connection that registered this profile. The core can also receive an
// explicit userData from the shell before main attaches.
static PROFILE: Mutex<Option<(Events, Profile)>> = Mutex::new(None);

pub fn register(registry: &mut Registry) {
    registry.add("prefs.ipcPort", |call| {
        Box::pin(async move {
            let profile = call.params::<Profile>()?;
            let owner = call.events.clone();
            let reply = PORT.open_call(call).await?;
            *PROFILE.relock() = Some((owner, profile));
            Ok(reply)
        })
    });
}

fn profile_fact<T>(read: impl FnOnce(&Profile) -> T) -> Option<T> {
    let port = PORT.connected().ok()?;
    let profile = PROFILE.relock();
    let (owner, facts) = profile.as_ref()?;
    port.serves(owner).then(|| read(facts))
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

fn inspector_overrides() -> bool {
    std::env::var("MOMO_TEST_NODE_INSPECT").as_deref() == Ok("1")
}

/// Only the test inspector can install an ipcMain.handle override. Fall through to the
/// same native operation as production when none was installed, including for undefined results.
async fn inspect(
    ctx: &IpcContext,
    channel: &str,
    args: &[Value],
    bin: Option<&[u8]>,
) -> Result<Option<Option<Value>>, Fault> {
    if !inspector_overrides() {
        return Ok(None);
    }
    let (answer, _) = PORT
        .ask_value_bin(
            "inspect",
            ctx.clone(),
            vec![json!(channel), Value::Array(args.to_vec())],
            bin.map(<[u8]>::to_vec),
        )
        .await?;
    Ok(answer.as_ref().and_then(|r| {
        r["defined"]
            .as_bool()
            .map(|defined| defined.then(|| r["value"].clone()))
    }))
}

pub fn ipc_get(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(result) = inspect(&ctx, "prefs:get", &args, None).await? {
            return Ok(result);
        }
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

/// The model switches have live effects of their own (pool, detector and hosted sessions).
/// Both settings APIs must use the same writer, installed by momo-core's models module.
type ModelWriter = fn(IpcContext, Vec<Value>) -> Handled;
static MODEL_WRITERS: OnceLock<[(&str, ModelWriter); 3]> = OnceLock::new();

pub fn install_model_writers(writers: [(&'static str, ModelWriter); 3]) {
    let _ = MODEL_WRITERS.set(writers);
}

pub fn ipc_set(ctx: IpcContext, args: Vec<Value>, bin: Option<Vec<u8>>) -> HandledBin {
    enqueue_write_bin(
        ctx.caller.key.clone(),
        Box::pin(async move {
            if inspect(&ctx, "prefs:set", &args, bin.as_deref())
                .await?
                .is_some()
            {
                return Ok((None, None));
            }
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
            page::check(&key, value.as_ref())?;
            PORT.connected()?;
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
            PORT.ask_void("changed", ctx, vec![effect]).await?;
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
            PORT.connected()?;
            let applied = with_file(ctx.clone(), move |file| {
                super::sidebar::update(file, args.first().unwrap_or(&Value::Null), from)
                    .map(|change| change.page_effects())
            })
            .await?;
            PORT.ask_void("changed", ctx, vec![applied]).await
        }),
    )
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
        Box::pin(async move {
            if let Some(answer) = inspect(&ctx, "prefs:update-launch-profile", &args, None).await? {
                return Ok(answer);
            }
            launch_profile(ctx, args, true).await
        }),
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
            PORT.connected()?
                .ask::<(), _>("browserChanged", &json!({}))
                .await?;
        }
        Ok(Some(result["status"].clone()))
    })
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
        let port = PORT.connected()?;
        let omp: Value = port.ask("relayOmp", &json!({})).await?;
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
        let result = json!({"dir":dir});
        // The instructions remain usable through the revealed folder even if opening the browser fails.
        port.ask::<(), _>("revealRelay", &result).await?;
        browsers::open_extensions(browser, scope).await?;
        Ok(Some(result))
    })
}

pub fn ipc_mac_permissions_status(ctx: IpcContext, args: Vec<Value>) -> Handled {
    if let Some(host) = args.first().and_then(device).map(str::to_owned) {
        return Box::pin(async move {
            host_call::page_request(&host, "macPermissions.status", json!({}), None)
                .await
                .map(Some)
        });
    }
    if cfg!(target_os = "macos") {
        PORT.ask_value("macPermissionsStatus", ctx, args)
    } else {
        Box::pin(async { Ok(Some(Value::Null)) })
    }
}

pub fn ipc_mac_permissions_request(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let payload = args.first().unwrap_or(&Value::Null);
    if !matches!(
        payload["permission"].as_str(),
        Some(
            "accessibility"
                | "screen"
                | "notifications"
                | "microphone"
                | "automation"
                | "files_and_folders"
                | "full_disk_access"
        )
    ) {
        return Box::pin(async { Err(Fault::new("port_error", "Unknown macOS permission")) });
    }
    let params = json!({"permission":payload["permission"],"paneOnly":payload["paneOnly"] == true});
    if let Some(host) = device(payload).map(str::to_owned) {
        return Box::pin(async move {
            host_call::page_request(&host, "macPermissions.request", params, None)
                .await
                .map(Some)
        });
    }
    if cfg!(target_os = "macos") {
        PORT.ask_value("requestMacPermission", ctx, vec![params])
    } else {
        Box::pin(async { Ok(Some(Value::Null)) })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::ports::{Port, apply_answer};
    use crate::server::Events;
    use crate::test_ipc_context as ctx;

    #[tokio::test]
    async fn forwards_prefs_channels_over_port() {
        let _guard = crate::TEST_LOCK.lock().await;
        PORT.replace(None);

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
        registry.get("prefs.ipcPort").unwrap()(crate::server::Call {
            params: serde_json::value::to_raw_value(
                &json!({"port":93002,"prefsFile":file,"locale":"ko-KR","browserProbe":{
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
        let port = PORT.connected().unwrap();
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
        assert_eq!(parsed["data"]["method"], "browserChanged");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        let installed = refresh.await.unwrap().unwrap().unwrap();
        assert_eq!(installed["browsers"][0]["id"], "chrome");
        assert_eq!(status().await.unwrap(), Some(installed));
        assert!(frames.try_recv().is_err());

        let set_val = tokio::spawn(ipc_set(
            ctx(Some(2), None),
            vec![json!({"key": "fontSize", "value": 18})],
            None,
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "changed");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(set_val.await.unwrap().unwrap(), (None, None));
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
        assert_eq!(parsed["event"], "port");
        assert_eq!(parsed["data"]["method"], "changed");
        assert_eq!(parsed["data"]["args"]["args"][0]["key"], "sidebar");
        assert_eq!(parsed["data"]["args"]["args"][0]["refreshProjects"], false);
        assert_eq!(parsed["data"]["args"]["caller"]["window"], -4);
        assert_eq!(parsed["data"]["args"]["caller"]["connId"], "conn-p");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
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

        let perms = tokio::spawn(ipc_mac_permissions_request(
            ctx(Some(2), None),
            vec![json!({"permission": "screen"})],
        ));
        if cfg!(target_os = "macos") {
            let frame = frames.recv().await.unwrap();
            let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(parsed["data"]["method"], "requestMacPermission");
            apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("true"));
            assert_eq!(perms.await.unwrap().unwrap(), Some(json!(true)));
        } else {
            assert_eq!(perms.await.unwrap().unwrap(), Some(Value::Null));
            assert!(frames.try_recv().is_err());
        }

        PORT.replace(None);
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
        PORT.replace(None);

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_008, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        let dir = tempfile::tempdir().unwrap();
        let file = resolve_prefs_file(dir.path()).unwrap();
        let caller = |window| IpcContext {
            user_data: Some(dir.path().to_owned()),
            ..ctx(Some(window), None)
        };
        // Enqueue three back-to-back writes from the same window (`w9`) without awaiting any of them, plus one from a
        // separate window (`w10`). Even if we poll the later futures first, `w9`'s writes must hit the port strictly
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

        // Collect the two concurrently admitted frames: one from `w9` (must be `first`) and one from `w10`.
        let mut admitted = Vec::new();
        admitted.push(frames.recv().await.unwrap());
        admitted.push(frames.recv().await.unwrap());
        tokio::task::yield_now().await;
        // Neither `second` nor `third` may be dispatched before `first` settles.
        assert!(frames.try_recv().is_err());

        let mut ask_first = None;
        let mut ask_other = None;
        for frame in admitted {
            let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
            let window = parsed["data"]["args"]["caller"]["window"].as_i64();
            let ask = parsed["data"]["ask"].as_u64().unwrap();
            if window == Some(9) {
                assert_eq!(parsed["data"]["method"], "changed");
                assert_eq!(parsed["data"]["args"]["args"][0], json!({"key":"theme"}));
                assert_eq!(
                    super::super::get(&file, "theme").unwrap(),
                    Some(json!("first"))
                );
                assert_eq!(super::super::get(&file, "blob").unwrap(), None);
                ask_first = Some(ask);
            } else {
                assert_eq!(window, Some(10));
                assert_eq!(parsed["data"]["args"]["args"][0]["key"], "other");
                ask_other = Some(ask);
            }
        }
        apply_answer(&port, ask_other.unwrap(), Ok("null"));
        assert_eq!(ho.await.unwrap().unwrap(), (None, None));

        // Settling `first` releases `second` (the raw bytes stay in the core), still holding `third`.
        apply_answer(&port, ask_first.unwrap(), Ok("null"));
        assert_eq!(h1.await.unwrap().unwrap(), (None, None));

        let frame2 = frames.recv().await.unwrap();
        tokio::task::yield_now().await;
        assert!(frames.try_recv().is_err());
        let (head2, bin2) = frame2.parts();
        let parsed2: Value = serde_json::from_slice(head2).unwrap();
        assert_eq!(parsed2["data"]["method"], "changed");
        assert_eq!(parsed2["data"]["args"]["args"][0]["key"], "blob");
        assert_eq!(bin2, None);
        assert_eq!(
            super::super::get(&file, "blob").unwrap(),
            Some(json!({"type":"Buffer","data":[7,8,9]}))
        );
        assert!(!h3.is_finished());
        apply_answer(&port, parsed2["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(h2.await.unwrap().unwrap(), (None, None));

        // Settling `second` releases `third`.
        assert_eq!(h3.await.unwrap().unwrap(), Some(json!({"noRules": true})));
        assert!(frames.try_recv().is_err());
        super::super::flush(std::time::Duration::from_secs(5));

        PORT.replace(None);
    }

    #[tokio::test]
    async fn local_get_launch_profile_reads_prefs_directly_and_resolves_relative_user_data() {
        let _guard = crate::TEST_LOCK.lock().await;
        PORT.replace(None);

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
