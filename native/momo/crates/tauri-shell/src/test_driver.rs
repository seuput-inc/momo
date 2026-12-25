//! Private per-launch mailbox for Playwright. Never compiled into a release host.
//! No listener or WebView binding. A test may inspect Preview pages, never run host code.
use crate::{failed, host::Call, runtime, wire::WireError};
use serde_json::{Value, json};
use std::{fs, sync::Mutex, time::Duration};
static DIALOG: Mutex<Option<Value>> = Mutex::new(None);

pub fn dialog(method: &str) -> Option<Value> {
    let mut pending = DIALOG.lock().unwrap();
    pending
        .take_if(|p| p["method"] == method)
        .map(|p| p["answer"].clone())
}
pub fn start() {
    let Some(id) = std::env::var_os("MOMO_TEST_DRIVER") else {
        return;
    };
    let profile = &runtime().user_data;
    if std::env::var_os("MOMO_TEST_USER_DATA_DIR").as_deref() != Some(profile.as_os_str())
        || id.len() != 32
        || !id.to_string_lossy().bytes().all(|b| b.is_ascii_hexdigit())
    {
        return;
    }
    let dir = profile.join(id);
    if !dir.is_dir() {
        return;
    }
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(30));
            if LAG.lock().unwrap().is_some() {
                let start = std::time::Instant::now();
                crate::ui::post(move || {
                    if let Some(lag) = LAG.lock().unwrap().as_mut() {
                        lag.push(start.elapsed().as_secs_f64() * 1000.)
                    }
                });
            }
            let Ok(entries) = fs::read_dir(&dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_none_or(|v| v != "request") {
                    continue;
                }
                let Ok(bytes) = fs::read(&path) else { continue };
                if fs::remove_file(&path).is_err() {
                    continue;
                }
                let Ok(p) = serde_json::from_slice::<Value>(&bytes) else {
                    continue;
                };
                crate::ui::run(move || {
                    let call = Call::local("test", p, move |result| {
                        let value = match result {
                            Ok((_, Some(bin))) => {
                                use base64::Engine;
                                json!({"value":base64::engine::general_purpose::STANDARD.encode(bin)})
                            }
                            Ok((v, None)) => json!({"value":v}),
                            Err(e) => json!({"error":e.message}),
                        };
                        if fs::write(path.with_extension("writing"), value.to_string()).is_ok() {
                            let _ = fs::rename(
                                path.with_extension("writing"),
                                path.with_extension("reply"),
                            );
                        }
                    });
                    dispatch(call);
                });
            }
        }
    });
}
fn dispatch(mut call: Call) {
    let p = &call.params;
    let method = p["method"].as_str().unwrap_or("");
    if matches!(method, "wc.op" | "wc.input" | "wc.frame" | "wc.cdp.send") {
        let wc = p["wcId"].as_u64().unwrap_or_default();
        if !runtime().registry.lock().unwrap().is_preview(wc) {
            return call.err("invalid", "expected Preview");
        }
        call.method = method.into();
        if call.method == "wc.cdp.send" {
            call.params["method"] = call.params["command"].take();
        }
        crate::dispatch_ui(call);
        return;
    }
    if method == "theme.facts" {
        call.method = method.into();
        crate::theme::handle(call);
        return;
    }
    #[cfg(windows)]
    if method == "restartWithSetup" {
        call.params["silent"] = json!(true);
        call.params["retryFailed"] = json!(false);
        return crate::update_setup::restart(call);
    }
    if method == "quit" {
        call.ok(Value::Null);
        crate::quit_chain::ask("test");
        return;
    }
    match read(p, method) {
        Ok(target) if method == "resize" => resized(call, target, std::time::Instant::now()),
        Ok(value) => call.ok(value),
        Err(e) => call.err("failed", e.message),
    }
}
// Window setters enqueue native events. A synchronous query can still see
// the old content size, especially on macOS.
fn resized(call: Call, target: Value, started: std::time::Instant) {
    crate::ui::post_delayed(25, move || match read(&target, "contentBounds") {
        Ok(size)
            if ["width", "height"].iter().all(|key| {
                (size[*key].as_f64().unwrap_or_default()
                    - target[*key].as_f64().unwrap_or_default())
                .abs()
                    <= 1.
            }) =>
        {
            call.ok(size)
        }
        Ok(_) if started.elapsed() < std::time::Duration::from_secs(5) => {
            resized(call, target, started)
        }
        Ok(size) => call.err("failed", format!("Expected {target}, observed {size}")),
        Err(e) => call.err("failed", e.message),
    });
}
fn read(p: &Value, method: &str) -> Result<Value, WireError> {
    let registry = || runtime().registry.lock().unwrap();
    match method {
        #[cfg(windows)]
        "menu.selectAll" => {
            crate::sys::menu::test_select_all().map_err(failed)?;
            return Ok(Value::Null);
        }
        "open-stats" | "open-project" => {
            crate::entry::menu_action(method);
            return Ok(Value::Null);
        }
        "pages" => {
            let mut pages = registry().test_pages();
            for page in pages.as_array_mut().unwrap() {
                if let Some(id) = page["wcId"].as_u64() {
                    page["partition"] = json!(crate::preview::test_partition(id));
                }
            }
            return Ok(pages);
        }
        "startIpc" => {
            *IPC.lock().unwrap() = Some(Default::default());
            return Ok(Value::Null);
        }
        "counts" => return Ok(json!(*IPC.lock().unwrap())),
        "startLag" => {
            *LAG.lock().unwrap() = Some(Vec::new());
            return Ok(Value::Null);
        }
        "lag" => return Ok(json!(LAG.lock().unwrap().take())),
        "languages" => return Ok(json!(crate::sessions::system_languages())),
        "awake" => return Ok(json!(crate::native_services::power::blocked())),
        "dialog" => {
            *DIALOG.lock().unwrap() = Some(p["dialog"].clone());
            return Ok(Value::Null);
        }
        _ => {}
    }
    let id = p["winId"]
        .as_u64()
        .or_else(|| registry().app_documents().filter_map(|id| id.win).min())
        .ok_or_else(|| failed("no app window"))?;
    if method == "closed" {
        return Ok(json!(registry().by_window(id).is_none()));
    }
    let window = crate::window_for_win(id)?;
    match method {
        "focused" => Ok(json!(crate::window_focused(&window)?)),
        "resize" => {
            let monitor = window
                .primary_monitor()
                .map_err(failed)?
                .ok_or_else(|| failed("no display"))?;
            let area = monitor.work_area();
            let size = area.size.to_logical::<f64>(monitor.scale_factor());
            window.set_position(area.position).map_err(failed)?;
            let width = crate::dimension(p, "width")?.min(size.width);
            let height = crate::dimension(p, "height")?.min(size.height);
            window
                .set_size(tauri::LogicalSize::new(width, height))
                .map_err(failed)?;
            window
                .set_zoom(p["zoom"].as_f64().unwrap_or(1.))
                .map_err(failed)?;
            Ok(json!({"winId":id,"width":width,"height":height}))
        }
        "contentBounds" => Ok(crate::win_state(&window, id)?["contentBounds"].clone()),
        "restore" | "hide" | "showInactive" | "setFullScreen" => {
            crate::win_op(&json!({"winId":id,"op":method,"args":p}))
        }
        _ => Err(failed("unknown test command")),
    }
}
static IPC: Mutex<Option<std::collections::HashMap<String, u64>>> = Mutex::new(None);
static LAG: Mutex<Option<Vec<f64>>> = Mutex::new(None);
pub fn count(channel: &str, invoke: Option<&Value>) {
    if let Some(counts) = IPC.lock().unwrap().as_mut() {
        let key = match invoke {
            Some(args) => match args.get("command").unwrap_or(args)["type"].as_str() {
                Some(name) => format!("invoke:{channel}:{name}"),
                None => format!("invoke:{channel}"),
            },
            None => channel.into(),
        };
        *counts.entry(key).or_default() += 1;
    }
}
pub fn trash(path: &str) -> Result<bool, WireError> {
    if std::env::var_os("MOMO_TEST_TRASH").is_none() {
        return Ok(false);
    }
    let root = runtime()
        .user_data
        .parent()
        .ok_or_else(|| failed("no fixture root"))?;
    let file = trash_fixture(root, path)?;
    fs::rename(file, root.join("trashed.ts")).map_err(failed)?;
    Ok(true)
}

/// The one file a test may trash, `project/src/renamed.ts` beside the profile, reached through no link. Both sides are
/// resolved: on Windows that gives `\\?\C:\…`, which the path the page names never is.
fn trash_fixture(root: &std::path::Path, path: &str) -> Result<std::path::PathBuf, WireError> {
    let file = fs::canonicalize(root)
        .map_err(failed)?
        .join("project")
        .join("src")
        .join("renamed.ts");
    if fs::canonicalize(path).map_err(failed)? != file {
        return Err(failed("outside trash fixture"));
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_fixture_file_is_trashed_however_the_system_spells_it() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("project").join("src");
        fs::create_dir_all(&src).unwrap();
        for name in ["renamed.ts", "app.ts"] {
            fs::write(src.join(name), "").unwrap();
        }
        let named = |name: &str| src.join(name).to_string_lossy().into_owned();
        // The plain spelling the page sends, which on Windows differs from the resolved one.
        let file = trash_fixture(root.path(), &named("renamed.ts")).unwrap();
        assert_eq!(file, fs::canonicalize(src.join("renamed.ts")).unwrap());
        assert!(trash_fixture(root.path(), &named("app.ts")).is_err());
        assert!(trash_fixture(root.path(), &named("gone.ts")).is_err());
    }
}
