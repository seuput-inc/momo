use crate::{host::Call, runtime, update_auth_files};
use serde_json::Value;
use std::io;

pub(super) fn dispatch(call: Call) -> Option<Call> {
    match call.method.as_str() {
        #[cfg(windows)]
        "app.restartWithSetup" => crate::update_setup::restart(call),
        #[cfg(windows)]
        "app.startUninstaller" => {
            tauri::async_runtime::spawn_blocking(move || {
                let result = std::env::current_exe().and_then(|exe| {
                    crate::update_setup::start(&exe.with_file_name("Uninstall Momo.exe"), &[])
                });
                match result {
                    Ok(_) => call.ok(Value::Null),
                    Err(error) => call.err("failed", error.to_string()),
                }
            });
        }
        "updateAuth.read" | "updateAuth.status" | "updateAuth.save" | "updateAuth.drop"
        | "updateAuth.clear" => {
            tauri::async_runtime::spawn_blocking(move || auth(call));
        }
        #[cfg(target_os = "macos")]
        "app.startUpdateSwap" => start_swap(call),
        #[cfg(target_os = "macos")]
        "app.stageUpdateBundle" => {
            tauri::async_runtime::spawn_blocking(move || stage(call));
        }
        #[cfg(target_os = "macos")]
        "app.inspectUpdateBundle" => {
            tauri::async_runtime::spawn_blocking(move || inspect(call));
        }
        #[cfg(target_os = "macos")]
        "app.updateDestination" | "app.sweepUpdateFiles" => {
            tauri::async_runtime::spawn_blocking(move || {
                let host = runtime();
                match crate::update_files::handle(
                    &call.method,
                    &call.params,
                    &host.downloads,
                    &host.user_data.join("updates"),
                ) {
                    Ok(value) => call.ok(value),
                    Err(error) => call.err("failed", error),
                }
            });
        }
        _ => return Some(call),
    }
    None
}

fn auth(call: Call) {
    let profile = &runtime().user_data;
    let result = match call.method.as_str() {
        "updateAuth.read" => match update_auth_files::read(profile) {
            Ok(Some(bytes)) => return call.ok_bin(Value::Bool(true), &bytes),
            Ok(None) => return call.ok(Value::Bool(false)),
            Err(error) => Err(error),
        },
        "updateAuth.status" => return call.ok(update_auth_files::status(profile)),
        "updateAuth.save" => match call.bin.as_deref() {
            Some(bytes) if !bytes.is_empty() => update_auth_files::save(profile, bytes),
            _ => return call.err("invalid", "missing encrypted update token"),
        },
        "updateAuth.drop" => update_auth_files::drop_token(profile),
        "updateAuth.clear" => update_auth_files::clear(profile),
        _ => return call.unsupported(),
    };
    match result {
        Ok(()) => call.ok(Value::Null),
        Err(error) => {
            let code = match error.kind() {
                io::ErrorKind::PermissionDenied => "EACCES",
                io::ErrorKind::NotFound => "ENOENT",
                io::ErrorKind::IsADirectory => "EISDIR",
                io::ErrorKind::NotADirectory => "ENOTDIR",
                io::ErrorKind::StorageFull => "ENOSPC",
                _ => "EIO",
            };
            call.err(code, error.to_string());
        }
    }
}

#[cfg(target_os = "macos")]
fn own_bundle() -> Option<std::path::PathBuf> {
    if runtime().packaged {
        std::env::current_exe()
            .ok()
            .and_then(|exe| shell_core::startup::mac_bundle_paths(&exe).map(|(bundle, _)| bundle))
    } else {
        std::env::var_os("OMP_DEV_UPDATE_BUNDLE").map(std::path::PathBuf::from)
    }
}

#[cfg(target_os = "macos")]
fn start_swap(call: Call) {
    let (Some(bundle), Some(app), Some(version), Some(relaunch)) = (
        own_bundle(),
        call.params["app"].as_str(),
        call.params["version"].as_str(),
        call.params["relaunch"].as_bool(),
    ) else {
        return call.err("invalid", "missing swap options");
    };
    let staged = std::path::Path::new(app);
    let stage_dir = staged.parent();
    let dev_stage = !runtime().packaged
        && std::env::var_os("OMP_DEV_UPDATE_STAGED").as_deref() == Some(staged.as_os_str());
    if !dev_stage
        && !(stage_dir.and_then(std::path::Path::file_name) == Some(std::ffi::OsStr::new(version))
            && stage_dir.and_then(std::path::Path::parent)
                == Some(runtime().user_data.join("updates").as_path())
            && staged.extension() == Some("app".as_ref()))
    {
        return call.err("invalid", "not a staged update bundle");
    }
    // On the ordered socket reader: the helper must exist before the following app.exit can end the shell.
    match crate::update_swap::launch(&runtime().user_data, staged, &bundle, version, relaunch) {
        Ok(()) => call.ok(Value::Null),
        Err(error) => call.err("failed", error.to_string()),
    }
}

#[cfg(target_os = "macos")]
fn stage(call: Call) {
    use std::path::Path;
    let host = runtime();
    let (Some(bundle), Some(version), Some(dmg)) = (
        own_bundle(),
        call.params["version"].as_str(),
        call.params["dmgPath"].as_str(),
    ) else {
        return call.err("invalid", "missing update bundle, version or image");
    };
    if call.params["ownBundle"].as_str().map(Path::new) != Some(bundle.as_path()) {
        return call.err("invalid", "not the running update bundle");
    }
    let reply = crate::update_stage::stage(
        &host.user_data,
        &std::env::temp_dir(),
        Path::new(dmg),
        version,
        &bundle,
    );
    call.ok(serde_json::json!(reply));
}

/// A local build's image main copied into `<userData>/updates` (Settings › Updates & about, the local build switch).
#[cfg(target_os = "macos")]
fn inspect(call: Call) {
    let Some(dmg) = call.params["dmgPath"].as_str() else {
        return call.err("invalid", "missing local build image");
    };
    let host = runtime();
    let reply = crate::update_stage::inspect(
        &host.user_data,
        &std::env::temp_dir(),
        std::path::Path::new(dmg),
    );
    call.ok(serde_json::json!(reply));
}
