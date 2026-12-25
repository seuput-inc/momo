//! Where the running Momo listens, and the checks made before its token goes anywhere.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::number::js_trim;
use crate::protocol::{
    CONTROL_DIR_ENV, CONTROL_SOCKET_ENV, ENDPOINT_FILE, START_FAILURE_FILE, TOKEN_FILE,
};
use crate::run::Io;

pub fn control_dir(env: &HashMap<String, String>, platform: &str, home: &Path) -> PathBuf {
    let set = |name: &str| env.get(name).filter(|v| !v.is_empty());
    if let Some(explicit) = set(CONTROL_DIR_ENV) {
        return PathBuf::from(explicit);
    }
    // The profile whose core started this command (a terminal), which need not be the person's own.
    if let Some(profile) = set("MOMO_USER_DATA") {
        return Path::new(profile).join("control");
    }
    // Older provider sessions may predate the explicit locator. Their home has this exact layout.
    if home.is_absolute()
        && let Some(accounts) = home.parent().and_then(Path::parent)
        && accounts.file_name().is_some_and(|s| s == "accounts")
        && home
            .parent()
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
            .is_some_and(|p| matches!(p, "antigravity" | "claude_code" | "codex" | "omp"))
        && let Some(profile) = accounts.parent()
    {
        return profile.join("control");
    }
    let base = match platform {
        "darwin" => home.join("Library").join("Application Support"),
        "win32" => {
            set("APPDATA").map_or_else(|| home.join("AppData").join("Roaming"), PathBuf::from)
        }
        _ => set("XDG_CONFIG_HOME").map_or_else(|| home.join(".config"), PathBuf::from),
    };
    base.join("momo").join("control")
}

/// Only the saved sidebar of a stopped, single-profile app. Live refusals, another
/// device and multi-profile state require the app's own permission and profile checks.
pub fn saved_projects(io: &Io) -> Option<Value> {
    let control = control_dir(&io.env, io.platform, &io.home);
    if control.file_name()? != "control" || !missing(&control.join(ENDPOINT_FILE)) {
        return None;
    }
    let profile = control.parent()?;
    let profiles = profile.join("profiles");
    if !missing(&profiles) {
        if !fs::symlink_metadata(&profiles).ok()?.is_dir() {
            return None;
        }
        let registry: Value = read_json(&profiles.join("registry.json"))?;
        let list = registry["profiles"].as_array()?;
        if list.len() != 1 || registry["active"] != "default" || list[0]["id"] != "default" {
            return None;
        }
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Saved {
        agent_control: Option<bool>,
        sidebar_projects: Value,
        #[serde(default)]
        sidebar: Sidebar,
    }
    #[derive(Default, serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Sidebar {
        #[serde(default)]
        group_aliases: HashMap<String, String>,
    }
    let prefs: Saved = read_json(&profile.join("prefs.json"))?;
    if prefs.agent_control == Some(false) {
        return None;
    }
    let projects = prefs.sidebar_projects["projects"].as_array()?;
    let rows: Vec<_> = projects
        .iter()
        .filter_map(|entry| {
            let path = entry["path"].as_str()?;
            let name = prefs
                .sidebar
                .group_aliases
                .get(path)
                .map(String::as_str)
                .unwrap_or_else(|| {
                    path.split(['/', '\\'])
                        .rfind(|s| !s.is_empty())
                        .unwrap_or(path)
                });
            Some(serde_json::json!({"id":path,"name":name,"path":path}))
        })
        .collect();
    Some(rows.into())
}

fn missing(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    use std::io::Read;
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > 16 * 1024 * 1024 {
        return None;
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000);
    } // FILE_FLAG_OPEN_REPARSE_POINT
    let file = options.open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    serde_json::from_reader(file.take(16 * 1024 * 1024)).ok()
}

pub struct Endpoint {
    pub path: String,
    pub token: String,
}

/// POSIX: `path` must be `uid`'s alone (`lstat`, no group or other mode bits), so a socket another user planted, or
/// one whose folder others can write, never receives the token. Windows has no such check: there the pipe's name is
/// unguessable and published only in this user's files.
#[cfg(unix)]
pub fn owner_only(path: &Path, what: &str, uid: Option<u32>) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let meta =
        fs::symlink_metadata(path).map_err(|e| format!("{e}, lstat '{}'", path.display()))?;
    if let Some(uid) = uid
        && meta.uid() != uid
    {
        return Err(format!(
            "refused: {what} {} belongs to another user",
            path.display()
        ));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(format!(
            "refused: {what} {} is open to other users",
            path.display()
        ));
    }
    Ok(())
}

pub fn read_endpoint(socket: Option<&str>, io: &Io) -> Result<Endpoint, String> {
    let dir = control_dir(&io.env, io.platform, &io.home);
    let token_file = dir.join(TOKEN_FILE);
    let given = socket.or(io.env.get(CONTROL_SOCKET_ENV).map(String::as_str));
    let path = match given.filter(|p| !p.is_empty()) {
        Some(path) => path.to_string(),
        None => {
            let file = dir.join(ENDPOINT_FILE);
            if !file.exists() {
                // A running Momo whose socket could not start says why (main's control-socket/index.ts).
                let why = fs::read_to_string(dir.join(START_FAILURE_FILE))
                    .ok()
                    .map(|text| text.trim().to_string())
                    .filter(|text| !text.is_empty())
                    .map(|text| format!("; its control socket did not start: {text}"))
                    .unwrap_or_default();
                return Err(format!("Momo is not running (no {}){why}", file.display()));
            }
            let endpoint: Value = fs::read_to_string(&file)
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .ok_or_else(|| format!("{} is unreadable", file.display()))?;
            match endpoint.get("socket").and_then(Value::as_str) {
                Some(path) if !path.is_empty() => path.to_string(),
                _ => return Err(format!("{} names no socket", file.display())),
            }
        }
    };
    if !token_file.exists() {
        return Err(format!(
            "Momo is not running or its token is missing ({})",
            token_file.display()
        ));
    }
    if io.platform != "win32" && !Path::new(&path).exists() {
        return Err(format!("Momo is not running (no {path})"));
    }
    #[cfg(unix)]
    if io.platform != "win32" {
        let socket = Path::new(&path);
        let folder = match socket.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        owner_only(folder, "socket folder", io.uid)?;
        owner_only(socket, "socket", io.uid)?;
        owner_only(&token_file, "token", io.uid)?;
    }
    let token =
        fs::read(&token_file).map_err(|e| format!("{e}, open '{}'", token_file.display()))?;
    Ok(Endpoint {
        path,
        token: js_trim(&String::from_utf8_lossy(&token)).to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_dir_follows_the_platform() {
        let env = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let h = Path::new("/h");
        assert_eq!(
            control_dir(&env(&[("MOMO_CONTROL_DIR", "/c")]), "darwin", h),
            PathBuf::from("/c")
        );
        assert_eq!(
            control_dir(
                &env(&[("MOMO_USER_DATA", "/p"), ("APPDATA", "/a")]),
                "win32",
                h
            ),
            Path::new("/p").join("control")
        );
        assert_eq!(
            control_dir(
                &env(&[("MOMO_CONTROL_DIR", "/c"), ("MOMO_USER_DATA", "/p")]),
                "darwin",
                h
            ),
            PathBuf::from("/c")
        );
        assert_eq!(
            control_dir(&env(&[]), "darwin", h),
            Path::new("/h")
                .join("Library")
                .join("Application Support")
                .join("momo")
                .join("control")
        );
        assert_eq!(
            control_dir(&env(&[("APPDATA", "/a")]), "win32", h),
            Path::new("/a").join("momo").join("control")
        );
        assert_eq!(
            control_dir(&env(&[]), "win32", h),
            h.join("AppData")
                .join("Roaming")
                .join("momo")
                .join("control")
        );
        assert_eq!(
            control_dir(&env(&[("XDG_CONFIG_HOME", "/x")]), "linux", h),
            Path::new("/x").join("momo").join("control")
        );
        assert_eq!(
            control_dir(&env(&[]), "linux", h),
            h.join(".config").join("momo").join("control")
        );
        assert_eq!(
            control_dir(
                &env(&[("MOMO_CONTROL_DIR", ""), ("XDG_CONFIG_HOME", "")]),
                "linux",
                h
            ),
            h.join(".config").join("momo").join("control")
        );
    }

    #[cfg(unix)]
    #[test]
    fn owner_only_refuses_shared_or_foreign_files() {
        use std::os::unix::fs::PermissionsExt;
        let file = std::env::temp_dir().join(format!("momo-owner-{}", std::process::id()));
        fs::write(&file, "x").unwrap();
        let uid = crate::sys::uid();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(owner_only(&file, "token", uid), Ok(()));
        let foreign = owner_only(&file, "token", uid.map(|u| u + 1)).unwrap_err();
        assert!(
            foreign.starts_with("refused: token ") && foreign.ends_with("belongs to another user")
        );
        for mode in [0o640, 0o604, 0o660] {
            fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
            let open = owner_only(&file, "token", uid).unwrap_err();
            assert!(
                open.starts_with("refused: token ") && open.ends_with("is open to other users")
            );
        }
        fs::remove_file(&file).unwrap();
    }
}
