//! What the core asks of the OS's shell on the shell's port (`core_ipc.rs`, PROTOCOL.md › "core → shell port"): open a
//! path with its registered handler (`shell.openPath`), show an item in the file manager (`shell.revealPath`) and hand
//! a URL to the system (`shell.openExternal`), and put a password in the clipboard's password slot, cleared after its
//! timeout (`clipboard.writePassword`). Main and the core share these OS calls
//! (`native_services/shellops.rs`, `native_services/clipboard.rs`).

use serde_json::{Value, json};

use crate::wire::WireError;

/// The OS calls behind the asks: the system's in the app, recorders in a test.
struct Ops {
    open_path: fn(&str) -> Result<(), String>,
    reveal: fn(&str) -> Result<(), String>,
    open_external: fn(&str) -> Result<(), String>,
    write_password: fn(&str) -> Result<(), String>,
}

#[cfg(any(windows, target_os = "macos"))]
const SYSTEM: Ops = {
    #[cfg(windows)]
    use crate::sys::shellops as native;
    #[cfg(target_os = "macos")]
    use crate::sys_mac::shellops as native;
    Ops {
        open_path: native::open_path,
        reveal: native::show_item_in_folder,
        open_external: crate::external_open::open,
        write_password: crate::native_services::clipboard::write_password,
    }
};

#[cfg(not(any(windows, target_os = "macos")))]
const SYSTEM: Ops = {
    fn none(_: &str) -> Result<(), String> {
        Err("no system shell on this OS".into())
    }
    Ops {
        open_path: none,
        reveal: none,
        open_external: crate::external_open::open,
        write_password: none,
    }
};

/// Whether `method` is one of the asks this module answers.
pub(crate) fn asks(method: &str) -> bool {
    matches!(
        method,
        "shell.openPath"
            | "shell.revealPath"
            | "shell.openExternal"
            | "shell.openPageExternal"
            | "clipboard.writePassword"
    )
}

/// Answers the core's `method` ask on the thread selected by `core_ipc::port_ask`.
pub(crate) fn run(method: &str, params: &Value) -> Result<Value, WireError> {
    run_with(&SYSTEM, method, params)
}

fn text<'a>(params: &'a Value, key: &str, method: &str) -> Result<&'a str, WireError> {
    params[key]
        .as_str()
        .ok_or_else(|| WireError::new("invalid", format!("{method} needs a {key}")))
}

/// `shell.openPath` answers `{error}` as Electron's `shell.openPath` resolves: empty when the handler took the path,
/// the system's reason otherwise, never a failed request. `shell.revealPath` (main's `shell.showItemInFolder`) and
/// `shell.openExternal` answer `{}` or fail `failed` with the system's reason; so does `clipboard.writePassword`, which
/// refuses empty text as main's request does.
fn run_with(ops: &Ops, method: &str, params: &Value) -> Result<Value, WireError> {
    match method {
        "shell.openPath" => {
            let path = text(params, "path", method)?;
            let result = (ops.open_path)(path);
            Ok(crate::native_services::shellops::open_answer(result))
        }
        "shell.revealPath" => {
            let path = text(params, "path", method)?;
            (ops.reveal)(path)
                .map(|()| json!({}))
                .map_err(|why| WireError::new("failed", why))
        }
        "shell.openExternal" | "shell.openPageExternal" => {
            if method == "shell.openPageExternal"
                && !params["url"]
                    .as_str()
                    .is_some_and(crate::shell_args::page_external_url)
            {
                return Ok(json!({}));
            }
            let url = text(params, "url", method)?;
            (ops.open_external)(url).map(|()| json!({})).map_err(|why| {
                crate::log::log("shell.open_external_failed", json!({ "error": why }));
                WireError::new("failed", why)
            })
        }
        "clipboard.writePassword" => {
            let text = text(params, "text", method)?;
            if text.is_empty() {
                return Err(WireError::new(
                    "invalid",
                    format!("{method} needs non-empty text"),
                ));
            }
            (ops.write_password)(text)
                .map(|()| json!({}))
                .map_err(|why| WireError::new("failed", why))
        }
        _ => Err(WireError::new("unknown_method", method)),
    }
}

// The app update owner lives in the core. A verified installer, the local
// selection and the approved quit survive a replacement of that core.
#[derive(Default)]
struct Updates {
    local: Value,
    started: Option<Value>,
    installer: Value,
    status: Value,
    trigger: Option<String>,
}

static UPDATES: std::sync::LazyLock<std::sync::Mutex<Updates>> =
    std::sync::LazyLock::new(Default::default);

#[cfg(target_os = "macos")]
fn bundle() -> Option<std::path::PathBuf> {
    let app = if crate::runtime().packaged {
        shell_core::startup::mac_bundle_path(&std::env::current_exe().ok()?)?
    } else {
        if std::env::var("OMP_DEV_UPDATE_MODE").as_deref() != Ok("relaunch") {
            return None;
        }
        std::env::var_os("OMP_DEV_UPDATE_BUNDLE")?.into()
    };
    if app.starts_with("/Volumes")
        || app
            .components()
            .any(|s| s.as_os_str() == "AppTranslocation")
    {
        return None;
    }
    let writable =
        |path: &std::path::Path| rustix::fs::access(path, rustix::fs::Access::WRITE_OK).is_ok();
    (writable(&app) && writable(app.parent()?)).then_some(app)
}

pub(crate) fn update_options() -> Value {
    let compat: Value = serde_json::from_str(include_str!(
        "../../../../../src/shared/app-compatibility.json"
    ))
    .expect("app compatibility");
    let mut options = json!({"mode":"manual","os":crate::system_info::os_facts(),"compat":compat});
    for key in [
        "checkFailed",
        "downloadFailed",
        "hashMismatch",
        "installerMissing",
        "noResult",
        "unsupportedArchitecture",
        "releaseInvalid",
    ] {
        options["labels"][key] =
            crate::labels::text(crate::tray::language(), &format!("updates.{key}")).into();
    }
    if crate::RUNTIME.get().is_none() {
        return options;
    }
    #[cfg(target_os = "macos")]
    if bundle().is_some() {
        options["mode"] = "relaunch".into();
    }
    #[cfg(windows)]
    if let Some(root) = crate::update_setup::cache_dir() {
        options["mode"] = "automatic".into();
        options["cache"] = json!(root);
    }
    let mut state = UPDATES.lock().expect("updates");
    // The unpackaged test host can exercise the complete restart path with an
    // explicitly staged stand-in. Its pretend Windows update never starts NSIS.
    if !crate::runtime().packaged
        && state.installer.is_null()
        && options["mode"] != "manual"
        && let Some(path) = std::env::var_os("OMP_DEV_UPDATE_STAGED").filter(|v| !v.is_empty())
    {
        let version =
            std::env::var("OMP_DEV_UPDATE_STAGED_VERSION").unwrap_or_else(|_| "0.0.0-dev".into());
        state.status = json!({"version":version,"mode":options["mode"],"state":"downloaded"});
        state.installer = json!({"version":version,"mode":options["mode"],"app":path.to_string_lossy(),"dry":cfg!(windows)});
    }
    options["local"] = state.local.clone();
    options["status"] = state.status.clone();
    options
}

pub(crate) fn update_asks(method: &str) -> bool {
    matches!(
        method,
        "update.ready"
            | "update.facts"
            | "update.confirm"
            | "update.install"
            | "update.local"
            | "update.verified"
            | "update.destination"
            | "update.inspect"
            | "update.openImage"
            | "update.dropLocal"
            | "update.storedToken"
            | "update.saveToken"
            | "update.clearToken"
            | "update.tokenInfo"
    )
}

// Reuse the shell's own command handlers, with a local answer instead of a
// socket. Only called on a blocking worker or for the synchronous quit swap.
fn update_call(method: &str, params: Value) -> Result<Value, WireError> {
    let (tx, rx) = std::sync::mpsc::channel();
    let call = crate::host::Call::local(method, params, move |result| {
        let _ = tx.send(result);
    });
    if crate::update_commands::dispatch(call).is_some() {
        return Err(crate::unsupported(method));
    }
    Ok(rx.recv().map_err(crate::failed)??.0)
}

/// The token key of a private profile, in the profile: the login keychain's item is the person's own, and one item per
/// temporary profile would stay in it after the profile is gone. Windows' key already is the profile's (`Local State`).
#[cfg(any(target_os = "macos", test))]
fn profile_key(profile: &std::path::Path) -> Value {
    use base64::Engine;
    const FILE: &str = "safe-storage.key";
    let key = match std::fs::read_to_string(profile.join(FILE)) {
        Ok(key) => Ok(key),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut bytes = [0u8; 16];
            getrandom::fill(&mut bytes)
                .map_err(|error| error.to_string())
                .and_then(|()| {
                    let key = base64::engine::general_purpose::STANDARD.encode(bytes);
                    crate::profile_file::replace(profile, FILE, key.as_bytes())
                        .map_err(|error| error.to_string())
                        .map(|()| key)
                })
        }
        Err(error) => Err(error.to_string()),
    };
    match key {
        Ok(key) => json!({ "kind": "mac-v10", "password": key }),
        Err(why) => json!({ "unavailable": why }),
    }
}

// The shell already implements the Chromium v10 cipher as a private stdio
// subcommand. Neither the platform key nor a token goes in argv or logs.
fn cipher(op: &str, data: &[u8]) -> Result<Vec<u8>, WireError> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    static KEY: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    let key = KEY.get_or_init(|| {
        #[cfg(target_os = "macos")]
        {
            let profile = &crate::runtime().user_data;
            if crate::cores::private_profile().is_some_and(|private| !private.launcher_isolates()) {
                profile_key(profile)
            } else {
                shell_core::sys_mac::keychain::key_json(profile)
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            shell_core::migrate::safe_storage::facts(&crate::runtime().user_data, &mut |_, _| {})
        }
    });
    if key["unavailable"] == "keychain-would-ask" {
        return Err(WireError::new(
            "keychain_would_ask",
            "macOS would ask for the login password to open the keychain",
        ));
    }
    let fail = || {
        WireError::new(
            "safe_storage_unavailable",
            "Update token encryption is unavailable",
        )
    };
    let kind = key["kind"].as_str().ok_or_else(fail)?;
    let encoded = key["key"]
        .as_str()
        .or_else(|| key["password"].as_str())
        .ok_or_else(fail)?;
    let mut command = Command::new(std::env::current_exe().map_err(crate::failed)?);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000);
    let mut child = command
        .args(["--safe-storage", kind, op])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(crate::failed)?;
    let mut input = child.stdin.take().expect("piped");
    let sent = writeln!(input, "{encoded}").and_then(|()| input.write_all(data));
    drop(input);
    let result = child.wait_with_output().map_err(crate::failed)?;
    if sent.is_err() || !result.status.success() {
        return Err(fail());
    }
    Ok(result.stdout)
}

fn token(method: &str, p: &Value) -> Result<Value, WireError> {
    use crate::update_auth_files as files;
    static UNREADABLE: std::sync::Mutex<bool> = std::sync::Mutex::new(false);
    let mut unreadable = UNREADABLE.lock().expect("update token");
    let profile = &crate::runtime().user_data;
    match method {
        "update.storedToken" => {
            let stored = files::read(profile)
                .map_err(crate::failed)
                .and_then(|blob| match blob {
                    None => Ok(Value::Null),
                    Some(bytes) => match cipher("decrypt", &bytes) {
                        Ok(plain) => String::from_utf8(plain)
                            .map(Value::String)
                            .map_err(|_| WireError::invalid("Invalid token encoding")),
                        Err(e) if e.code == "keychain_would_ask" => files::drop_token(profile)
                            .map(|_| Value::Null)
                            .map_err(crate::failed),
                        Err(e) => Err(e),
                    },
                });
            *unreadable = stored.is_err();
            if *unreadable {
                crate::log::log("update.stored_token_read_failed", Value::Null);
            }
            return Ok(stored.unwrap_or(Value::Null));
        }
        "update.saveToken" => files::save(
            profile,
            &cipher("encrypt", text(p, "token", method)?.as_bytes())?,
        )
        .map_err(crate::failed)?,
        "update.clearToken" => files::clear(profile).map_err(crate::failed)?,
        _ => {
            let mut info = files::status(profile);
            info["unreadable"] = json!(*unreadable && info["hasStoredToken"] == true);
            info["source"] = p["source"].clone();
            info["canStore"] = json!(cfg!(any(windows, target_os = "macos")));
            return Ok(info);
        }
    }
    *unreadable = false;
    Ok(Value::Null)
}

fn update_ready() -> Result<Value, WireError> {
    let mut state = UPDATES.lock().expect("updates");
    if let Some(started) = &state.started {
        return Ok(started.clone());
    }
    let loaded = {
        let registry = crate::runtime().registry.lock().expect("registry");
        registry.app_documents().any(|id| {
            registry
                .page(id.wc)
                .is_some_and(|page| !page.loading && crate::registry::trusted_url(&page.url))
        })
    };
    if !loaded {
        return Ok(Value::Null);
    }
    let started = update_call("app.updateReceipt", json!({"action":"started"}))?;
    if state.installer.is_object() && started["held"].is_string() {
        state.installer["held"] = json!(started["held"] == state.installer["version"]);
    }
    state.started = Some(started.clone());
    Ok(started)
}

fn verify_installer(p: &Value) -> Result<Value, WireError> {
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut installer = p.clone();
    #[cfg(target_os = "macos")]
    if p["mode"] == "relaunch" {
        let reply = update_call(
            "app.stageUpdateBundle",
            json!({"version":p["version"],"dmgPath":p["file"],"ownBundle":bundle()}),
        )?;
        if !reply["staged"].is_string() {
            return Err(WireError::new(
                "stage_failed",
                crate::labels::text(crate::tray::language(), "updates.hashMismatch"),
            ));
        }
        installer["app"] = reply["staged"].clone();
    }
    #[cfg(windows)]
    if crate::runtime().packaged
        && p["mode"] == "automatic"
        && p["local"] != true
        && let Err(error) = crate::update_repair::remember(
            &crate::runtime().user_data,
            &crate::ipc_router::app_version(&crate::runtime().app_package),
            p,
        )
    {
        crate::log::log(
            "update.repairRecordFailed",
            json!({"reason":error.to_string()}),
        );
    }
    let mut state = UPDATES.lock().expect("updates");
    state.status = installer["info"].clone();
    state.status["state"] = "downloaded".into();
    state.installer = installer;
    Ok(Value::Null)
}

fn install(p: &Value) -> Result<Value, WireError> {
    let _ = update_call("app.updateReceipt", json!({"action":"capture"}));
    let (trigger, installer) = {
        let mut state = UPDATES.lock().expect("updates");
        if state.status["version"] != p["version"]
            || state.trigger.is_some()
            || !state.installer.is_object()
        {
            return Err(WireError::invalid("No verified update"));
        }
        let trigger = text(p, "trigger", "update.install")?.to_owned();
        state.trigger = Some(trigger.clone());
        (trigger, state.installer.clone())
    };
    #[cfg(windows)]
    {
        if !crate::runtime().packaged && installer["dry"] == true {
            crate::quit_chain::asked(
                "update",
                &json!({"detail":trigger}),
                crate::quit_chain::Admission::Approved,
            );
            return Ok(Value::Null);
        }
        let result = update_call(
            "app.updateReceipt",
            json!({"action":"record","mode":"nsis","version":installer["version"],"trigger":trigger,"local":installer["local"]}),
        ).and_then(|_|update_call(
            "app.restartWithSetup",
            json!({"file":installer["file"],"silent":trigger=="auto","retryFailed":p["retryFailed"]}),
        ));
        if result.is_err() {
            UPDATES.lock().expect("updates").trigger = None;
        }
        result
    }
    #[cfg(not(windows))]
    {
        if installer["mode"] != "relaunch" {
            return Err(WireError::invalid("Not a relaunch update"));
        }
        crate::quit_chain::asked(
            "update",
            &json!({"relaunch":true,"detail":trigger}),
            crate::quit_chain::Admission::Approved,
        );
        Ok(Value::Null)
    }
}

/// Run once at the approved final exit. A local build and a release whose
/// previous launch failed may only be installed by an explicit click.
pub(crate) fn install_on_quit() {
    let mut state = UPDATES.lock().expect("updates");
    let installer = state.installer.take();
    if !installer.is_object()
        || (state.trigger.is_none() && (installer["held"] == true || installer["local"] == true))
    {
        return;
    }
    #[cfg(target_os = "macos")]
    if installer["mode"] == "relaunch" {
        let result = update_call(
            "app.startUpdateSwap",
            json!({"app":installer["app"],"version":installer["version"],
            "trigger":state.trigger.as_deref().unwrap_or("quit"),"relaunch":state.trigger.is_some(),"local":installer["local"]}),
        );
        if let Err(err) = result {
            crate::log::log("update.swap_failed", json!({"reason":err.message}));
        }
    }
    #[cfg(windows)]
    if state.trigger.is_none()
        && let Some(path) = installer["file"].as_str().map(std::path::Path::new)
        && crate::update_setup::setup_path_allowed(path, false)
    {
        let _ = update_call(
            "app.updateReceipt",
            json!({"action":"record","mode":"nsis","version":installer["version"],"trigger":"quit"}),
        );
        if let Err(err) = crate::update_setup::start(path, &["--updated", "/S"]) {
            crate::log::log("update.setup_failed", json!({"reason":err.to_string()}));
        }
    }
}

fn restart_dialog(lang: crate::labels::Lang, work: &Value) -> Value {
    use crate::labels::{fill, text};
    let mut summary = Vec::new();
    let mut left = 3usize;
    for (kind, labels) in [
        ("subagents", "subagentLabels"),
        ("jobs", "jobLabels"),
        ("unknown", ""),
    ] {
        let n = work[kind].as_u64().unwrap_or_default();
        if n == 0 {
            continue;
        }
        let mut part = fill(
            lang,
            &format!("updates.restartWork.{kind}"),
            &[("count", &n.to_string())],
        );
        let mut names: Vec<_> = work[labels]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|s| !s.is_empty())
            .take(left + 1)
            .map(|s| {
                if s.chars().count() > 40 {
                    format!("{}…", s.chars().take(39).collect::<String>())
                } else {
                    s
                }
            })
            .collect();
        if !names.is_empty() && left > 0 {
            if names.len() > left {
                names[left] = "…".to_owned();
            }
            left = left.saturating_sub(names.len());
            part.push_str(&format!(" ({})", names.join(", ")));
        }
        summary.push(part);
    }
    let message = text(lang, "updates.restartWork.title");
    let what = summary.join(text(lang, "updates.restartWork.and"));
    let detail = fill(lang, "updates.restartWork.body", &[("work", &what)]);
    json!({"type":"warning","buttons":[text(lang,"updates.restartWork.restart"),text(lang,"updates.restartWork.cancel")],
        "defaultId":1,"cancelId":1,"message":message,"detail":detail})
}

fn confirm_restart(work: &Value) -> bool {
    static OPEN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let Ok(_dialog) = OPEN.try_lock() else {
        return false;
    };
    let options = restart_dialog(crate::tray::language(), work);
    let (send, receive) = std::sync::mpsc::channel();
    crate::ui::run(move || {
        let owner = crate::entry::target(&crate::entry::app_windows());
        crate::native_chrome::dialog::handle(crate::host::Call::local(
            "dialog.messageBox",
            json!({"winId":owner,"options":options}),
            move |reply| {
                let _ = send.send(reply.is_ok_and(|(result, _)| result["response"] == 0));
            },
        ));
    });
    receive.recv().unwrap_or(false)
}

pub(crate) fn update(method: &str, p: &Value) -> Result<Value, WireError> {
    match method {
        "update.storedToken" | "update.saveToken" | "update.clearToken" | "update.tokenInfo" => {
            token(method, p)
        }
        "update.ready" => update_ready(),
        "update.facts" => Ok(
            json!({"focused":crate::entry::app_windows().iter().any(|(_,w)|crate::window_focused(w).unwrap_or(true))}),
        ),
        "update.confirm" => {
            if p.is_null() {
                crate::quit_chain::confirm_removal().map(|answer| Value::Bool(!answer.is_null()))
            } else {
                Ok(json!(confirm_restart(p)))
            }
        }
        "update.install" => install(p),
        "update.local" => {
            UPDATES.lock().expect("updates").local = p.clone();
            Ok(Value::Null)
        }
        "update.verified" => verify_installer(p),
        "update.dropLocal" => {
            let mut state = UPDATES.lock().expect("updates");
            if state.installer["local"] == true {
                state.installer = Value::Null;
                state.status = Value::Null;
            }
            Ok(Value::Null)
        }
        #[cfg(target_os = "macos")]
        "update.destination" => update_call("app.updateDestination", p.clone()),
        #[cfg(target_os = "macos")]
        "update.inspect" => update_call("app.inspectUpdateBundle", p.clone()),
        #[cfg(target_os = "macos")]
        "update.openImage" => {
            let state = UPDATES.lock().expect("updates");
            let file = text(&state.installer, "file", method)?;
            if state.installer["mode"] != "manual"
                || std::path::Path::new(file).parent() != Some(&crate::runtime().downloads)
            {
                return Err(WireError::invalid("Not a downloaded update image"));
            }
            (SYSTEM.open_path)(file).map_err(crate::failed)?;
            Ok(Value::Null)
        }
        _ => Err(crate::unsupported(method)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn restart_names_subagents_first_and_defaults_to_cancel() {
        let dialog = restart_dialog(
            crate::labels::Lang::En,
            &json!({
                "subagents":2,"subagentLabels":["A", "B"], "jobs":2, "jobLabels":["test\nserver","hidden"], "unknown":1,
            }),
        );
        let detail = dialog["detail"].as_str().unwrap();
        assert!(detail.contains("A, B") && detail.contains("test server, …"));
        assert!(!detail.contains("hidden"));
        assert_eq!(dialog["defaultId"], 1);
        assert_eq!(dialog["cancelId"], 1);
        assert!(update_asks("update.confirm"));
        assert!(!update_asks("app.startUpdateSwap"));
    }

    #[test]
    fn a_private_profile_keeps_its_token_key_in_the_profile() {
        let profile = tempfile::tempdir().unwrap();
        let key = profile_key(profile.path());
        assert_eq!(key["kind"], "mac-v10");
        assert_eq!(key["password"].as_str().unwrap().len(), 24);
        assert_eq!(profile_key(profile.path()), key, "the next launch's key");
        let file = profile.path().join("safe-storage.key");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), key["password"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let other = tempfile::tempdir().unwrap();
        assert_ne!(profile_key(other.path()), key);
        // A key that cannot be read is never replaced: the stored token needs it.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(profile_key(profile.path())["unavailable"].is_string());
    }

    static SEEN: Mutex<Vec<(&'static str, String)>> = Mutex::new(Vec::new());
    // The shell-operation tests share SEEN.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    fn record(kind: &'static str, arg: &str) -> Result<(), String> {
        SEEN.lock().unwrap().push((kind, arg.to_owned()));
        if arg.contains("missing") {
            Err(format!("'{arg}' does not exist"))
        } else {
            Ok(())
        }
    }

    const RECORD: Ops = Ops {
        open_path: |path| record("open", path),
        reveal: |path| record("reveal", path),
        open_external: |url| record("external", url),
        write_password: |text| record("password", text),
    };

    #[test]
    fn page_links_only_reach_the_os_after_the_page_url_check() {
        let _one = ONE_AT_A_TIME.lock().unwrap();
        SEEN.lock().unwrap().clear();
        assert!(asks("shell.openPageExternal"));
        for params in [
            json!({}),
            json!({"url":"file:///bad"}),
            json!({"url":"https://x.test"}),
        ] {
            assert_eq!(
                run_with(&RECORD, "shell.openPageExternal", &params).unwrap(),
                json!({})
            );
        }
        assert_eq!(
            *SEEN.lock().unwrap(),
            [("external", "https://x.test".to_owned())]
        );
    }

    #[test]
    fn answers_each_ask_with_the_shape_its_caller_reads() {
        let _one = ONE_AT_A_TIME.lock().unwrap();
        SEEN.lock().unwrap().clear();
        let open = |path: &str| run_with(&RECORD, "shell.openPath", &json!({ "path": path }));
        assert_eq!(open("/w/a.txt").unwrap(), json!({"error": ""}));
        // A refusal is the answer's text, as Electron's openPath resolves it, not a failed request.
        assert_eq!(
            open("/w/missing").unwrap(),
            json!({"error": "'/w/missing' does not exist"})
        );
        assert_eq!(
            run_with(&RECORD, "shell.revealPath", &json!({"path": "/w"})).unwrap(),
            json!({})
        );
        let refused = run_with(&RECORD, "shell.revealPath", &json!({"path": "/missing"}));
        assert_eq!(refused.unwrap_err().code, "failed");
        assert_eq!(
            run_with(
                &RECORD,
                "shell.openExternal",
                &json!({"url": "https://x.test"})
            )
            .unwrap(),
            json!({})
        );
        assert_eq!(
            run_with(&RECORD, "clipboard.writePassword", &json!({"text": "tok"})).unwrap(),
            json!({})
        );
        assert_eq!(
            *SEEN.lock().unwrap(),
            [
                ("open", "/w/a.txt".to_owned()),
                ("open", "/w/missing".to_owned()),
                ("reveal", "/w".to_owned()),
                ("reveal", "/missing".to_owned()),
                ("external", "https://x.test".to_owned()),
                ("password", "tok".to_owned()),
            ]
        );
    }

    #[test]
    fn refuses_an_ask_without_its_argument_before_any_os_call() {
        let _one = ONE_AT_A_TIME.lock().unwrap();
        SEEN.lock().unwrap().clear();
        for (method, params) in [
            ("shell.openPath", json!({})),
            ("shell.revealPath", json!({"path": 3})),
            ("shell.openExternal", json!({"path": "/w"})),
            ("clipboard.writePassword", json!({})),
            ("clipboard.writePassword", json!({"text": ""})),
        ] {
            assert_eq!(
                run_with(&RECORD, method, &params).unwrap_err().code,
                "invalid"
            );
        }
        assert_eq!(
            run_with(&RECORD, "shell.trashItem", &json!({"path": "/w"}))
                .unwrap_err()
                .code,
            "unknown_method"
        );
        assert!(SEEN.lock().unwrap().is_empty());
        assert!(asks("shell.openPath") && asks("shell.revealPath") && asks("shell.openExternal"));
        assert!(asks("clipboard.writePassword"));
        assert!(!asks("shell.trashItem") && !asks("win.create"));
    }
}
