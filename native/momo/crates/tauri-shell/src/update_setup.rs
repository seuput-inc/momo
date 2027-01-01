//! Start the NSIS setup on the shell's worker. Defender can spend seconds inside CreateProcessW.
use crate::{host::Call, quit_chain, runtime};
use serde_json::Value;
use std::io;
use std::os::windows::{ffi::OsStrExt, process::CommandExt};
use std::path::Path;
use std::process::{Command, Stdio};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ELEVATION_REQUIRED};
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS, GetProcessId,
};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Only the setup the updater downloaded, or its checked private copy of a local build.
pub fn setup_path_allowed(file: &Path, local_build: bool) -> bool {
    if local_build && file == runtime().user_data.join("updates/momo-local-setup.exe") {
        return true;
    }
    cached_setup().as_deref() == Some(file)
}

pub(super) fn cached_setup() -> Option<std::path::PathBuf> {
    cache_dir().map(|root| root.join("pending/momo-windows-setup.exe"))
}

pub(super) fn cache_dir() -> Option<std::path::PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .map(|p| std::path::PathBuf::from(p).join("AppData/Local"))
        });
    local
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("momo-updater"))
}

pub fn restart(call: Call) {
    let (Some(file), Some(silent), Some(retry)) = (
        call.params["file"].as_str(),
        call.params["silent"].as_bool(),
        call.params["retryFailed"].as_bool(),
    ) else {
        return call.err("invalid", "missing setup or restart options");
    };
    let file = std::path::PathBuf::from(file);
    if !setup_path_allowed(&file, true) {
        return call.err("invalid", "not an update setup");
    }
    if !runtime().quit.lock().expect("quit chain").begin_installer() {
        return call.err("quitting", "quit already in progress");
    }
    tauri::async_runtime::spawn_blocking(move || {
        let args = restart_args(silent, retry);
        let receipt = match start(&file, &args) {
            Ok(pid) => {
                call.ok(Value::Null);
                quit_chain::Receipt::Started { pid }
            }
            Err(error) => {
                call.err("failed", error.to_string());
                quit_chain::Receipt::Failed {
                    message: error.to_string(),
                    code: error.raw_os_error().map(|code| code.to_string()),
                }
            }
        };
        quit_chain::installer_finished(receipt);
    });
}

fn restart_args(silent: bool, retry: bool) -> Vec<&'static str> {
    let mut args = vec!["--updated"];
    if silent {
        args.push("/S");
    }
    args.push("--force-run");
    if retry {
        args.push("--retry-failed");
    }
    args
}

fn command(file: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(file);
    // PowerShell 7's module path breaks Windows PowerShell 5.1 inside NSIS.
    command
        .args(args)
        .env_remove("PSModulePath")
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

pub fn start(file: &Path, args: &[&str]) -> io::Result<u32> {
    match command(file, args).spawn() {
        Err(error) if error.raw_os_error() == Some(ERROR_ELEVATION_REQUIRED as i32) => {
            elevate(file, args)
        }
        result => result.map(|child| child.id()),
    }
}

#[allow(unsafe_code)]
fn elevate(file: &Path, args: &[&str]) -> io::Result<u32> {
    shell_core::sys::comthread::init();
    let file: Vec<_> = file.as_os_str().encode_wide().chain([0]).collect();
    // All parameters are fixed NSIS flags. The executable path has its own field.
    let parameters: Vec<_> = args.join(" ").encode_utf16().chain([0]).collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI,
        lpVerb: windows_sys::w!("runas"),
        lpFile: file.as_ptr(),
        lpParameters: parameters.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    // SAFETY: strings are nul-terminated and outlive the synchronous call. NOCLOSEPROCESS
    // transfers the new process handle to us; close it once after reading its PID.
    unsafe {
        if ShellExecuteExW(&mut info) == 0 {
            return Err(io::Error::last_os_error());
        }
        if info.hProcess.is_null() {
            return Err(io::Error::other(
                "the elevated installer returned no process handle",
            ));
        }
        let pid = GetProcessId(info.hProcess);
        let result = if pid == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(pid)
        };
        CloseHandle(info.hProcess);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_flags_include_only_requested_options() {
        assert_eq!(restart_args(false, false), ["--updated", "--force-run"]);
        assert_eq!(
            restart_args(true, true),
            ["--updated", "/S", "--force-run", "--retry-failed"]
        );
    }

    #[test]
    fn starts_a_detached_child_with_a_pid_and_leaves_powershell_its_own_modules() {
        let file = std::path::PathBuf::from(std::env::var_os("ComSpec").unwrap());
        assert!(start(&file, &["/d", "/c", "exit 0"]).unwrap() > 0);
        let status = command(&file, &["/d", "/c", "if defined PSModulePath exit 1"])
            .status()
            .unwrap();
        assert!(status.success());
        let missing = tempfile::tempdir().unwrap().path().join("missing.exe");
        assert_eq!(
            start(&missing, &[]).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
}
