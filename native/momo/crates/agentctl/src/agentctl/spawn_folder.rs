//! Resolve only an explicit local folder against this machine's filesystem. The default belongs
//! to the destination, and restoring a stored session lets the session supply its own cwd.
use crate::fs::{disk, path};
use crate::server::{Call, Fault, Reply};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Spawn {
    cwd: String,
    owner_window: Option<i64>,
    caller_tab: Option<String>,
    caller_device: Option<String>,
    /// The effective destination, after main resolved "this computer" or the caller's device.
    device: Option<String>,
    folder: Option<String>,
    session_path: Option<String>,
    #[serde(default)]
    worktree: bool,
}

fn refused(message: impl Into<String>) -> Fault {
    Fault::new("spawn_folder", message)
}

fn drive_prefix(folder: &str) -> bool {
    matches!(folder.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic())
}

/// An absolute path on the destination OS. Only a paired computer may open its own WSL shares.
fn absolute_folder(folder: &str, paired: bool) -> Option<String> {
    let bytes = folder.as_bytes();
    if matches!(bytes, [b'/' | b'\\', b'/' | b'\\', ..]) {
        let unc = folder.replace('/', "\\");
        // Canonical drive paths from Windows carry a verbatim prefix. Validate
        // the drive spelling before dropping it, keeping other namespaces out.
        if let Some(drive) = unc.strip_prefix(r"\\?\")
            && drive_prefix(drive)
        {
            return super::service::host::windows_session_path(drive);
        }
        let mut parts = unc[2..].split('\\');
        let server = parts.next()?;
        let distro = parts.next()?;
        return (paired
            && (server.eq_ignore_ascii_case("wsl.localhost")
                || server.eq_ignore_ascii_case("wsl$"))
            && !matches!(distro, "" | "." | "..")
            && !distro.contains([':', '*', '?', '"', '<', '>', '|']))
        .then_some(unc);
    }
    (folder.starts_with('/') || drive_prefix(folder) && matches!(bytes.get(2), Some(b'/' | b'\\')))
        .then(|| folder.to_owned())
}

fn local_folder(cwd: &str, folder: &str) -> Result<String, Fault> {
    let target = if path::is_absolute(cfg!(windows), folder) {
        // Keep an absolute spelling (including links followed by '..') for both stat and spawn.
        folder.to_owned()
    } else {
        let base = super::service::host::node_resolve(if cwd.is_empty() { "." } else { cwd });
        // resolve(caller.cwd, "C:sub") uses the caller's C: folder before the ambient
        // per-drive cwd. If the caller names a different drive, node instead considers process.cwd().
        if cfg!(windows) && drive_prefix(folder) {
            if base
                .get(..2)
                .is_some_and(|drive| drive.eq_ignore_ascii_case(&folder[..2]))
            {
                path::resolve(true, &folder[2..], &base)
            } else {
                path::resolve(true, folder, &super::service::host::node_resolve("."))
            }
        } else {
            path::resolve(cfg!(windows), folder, &base)
        }
    };
    if !disk::stat(&target).is_ok_and(|meta| meta.is_dir()) {
        return Err(refused(format!(
            r#""{target}" is not a folder on this computer."#
        )));
    }
    Ok(target)
}

async fn resolve<F: Future<Output = Result<Option<String>, Fault>>>(
    request: Spawn,
    local_cwd: impl FnOnce(i64, String) -> F,
) -> Result<Option<String>, Fault> {
    let folder = request.folder.filter(|s| !s.is_empty());
    let stored = request
        .session_path
        .as_deref()
        .is_some_and(|s| !s.is_empty());
    let paired = request.device.as_deref().is_some_and(|id| !id.is_empty());
    if request.device != request.caller_device {
        if let Some(folder) = folder {
            if !stored && let Some(absolute) = absolute_folder(&folder, paired) {
                return Ok(Some(absolute));
            }
            return Err(refused(format!(
                r#"On another device the folder must be absolute (got "{folder}")."#
            )));
        }
        if request.worktree {
            return Err(refused(
                "A worktree on another device needs that device's repository: pass its absolute folder (the checkout to branch from).",
            ));
        }
        return Ok(None);
    }
    if stored {
        return Ok(None);
    }
    if paired {
        let Some(folder) = folder else {
            return Ok(Some(request.cwd));
        };
        if let Some(absolute) = absolute_folder(&folder, true) {
            return Ok(Some(absolute));
        }
        if folder.starts_with(['/', '\\']) || drive_prefix(&folder) {
            return Err(refused(format!(
                r#"Not an absolute session folder: "{folder}"."#
            )));
        }
        // A POSIX join would treat an entire backslash-separated cwd as one
        // component and lose even its drive on the first parent traversal.
        let windows = drive_prefix(&request.cwd)
            || request.cwd.starts_with(r"\\")
            || request.cwd.starts_with("//");
        return Ok(Some(path::join(windows, &[&request.cwd, &folder])));
    }
    // Main knows the cwd for an outside/hosted caller or a tab whose owning window went
    // away. For an attached local tab, read the exact tab in its owner's live core pool.
    let mut cwd = request.cwd;
    if folder
        .as_ref()
        .is_none_or(|f| !path::is_absolute(cfg!(windows), f))
        && let Some(win) = request.owner_window
        && let Some(tab) = request.caller_tab.filter(|tab| !tab.is_empty())
        && let Some(current) = local_cwd(win, tab).await?
    {
        cwd = current;
    }
    let Some(folder) = folder else {
        return Ok(Some(cwd));
    };
    crate::server::on_pool(
        move || local_folder(&cwd, &folder).map(Some),
        "Session folder lookup panicked",
    )
    .await?
}

/// The desktop supplies the owning entry's cwd and device and the resolved destination.
pub async fn desktop(
    cwd: String,
    caller_device: Option<&str>,
    device: Option<&str>,
    request: &serde_json::Value,
) -> Result<Option<String>, Fault> {
    let options = serde_json::json!({"cwd":cwd, "folder":request["folder"],
        "callerDevice":caller_device, "device":device, "sessionPath":request["sessionPath"],
        "worktree":request["worktree"].is_object()});
    resolve(
        serde_json::from_value(options).map_err(Fault::invalid_params)?,
        |_, _| async { Ok(None) },
    )
    .await
}

pub async fn handle<F: Future<Output = Result<Option<String>, Fault>>>(
    call: Call,
    local_cwd: impl FnOnce(i64, String) -> F,
) -> Result<Reply, Fault> {
    Reply::json(&resolve(call.params()?, local_cwd).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    async fn folder(params: Value) -> Result<Option<String>, Fault> {
        resolve(serde_json::from_value(params).unwrap(), |_, _| async {
            panic!("unexpected pool lookup")
        })
        .await
    }

    #[tokio::test]
    async fn desktop_resolves_a_mirrors_relative_folder_only_on_its_host() {
        let cwd = r"C:\work\parent";
        let request = json!({"folder": "../child"});
        let resolve_on = |device| desktop(cwd.into(), Some("studio"), device, &request);
        assert_eq!(
            resolve_on(Some("studio")).await.unwrap().as_deref(),
            Some(r"C:\work\child")
        );
        for other in [None, Some("other")] {
            assert_eq!(resolve_on(other).await.unwrap_err().code, "spawn_folder");
        }
    }

    #[tokio::test]
    async fn a_cross_device_folder_is_an_absolute_path_of_the_destination() {
        let mut request =
            json!({"cwd":"/local", "device":"peer", "ownerWindow":1, "callerTab":"tab"});
        assert_eq!(folder(request.clone()).await.unwrap(), None);
        request["worktree"] = json!(true);
        assert!(
            folder(request.clone())
                .await
                .unwrap_err()
                .message
                .contains("needs that device's repository")
        );
        for (given, want) in [
            (r"C:\work", r"C:\work"),
            (
                r"\\?\c:\Users/admin\스풋게임즈",
                r"C:\Users\admin\스풋게임즈",
            ),
            ("//?/d:/", r"D:\"),
            ("//WsL$/Distro/path", r"\\WsL$\Distro\path"),
            (r"/\wsl.localhost/Test", r"\\wsl.localhost\Test"),
            ("/work//.", "/work//."),
        ] {
            request["folder"] = json!(given);
            assert_eq!(
                folder(request.clone()).await.unwrap().as_deref(),
                Some(want)
            );
        }
        for forbidden in [
            "relative",
            "C:relative",
            r"\work",
            "//server/share",
            "//wsl$/..",
            "//wsl$/bad:share",
            "//wsl$/",
            "//wsl.localhost.other/share",
            "//?/UNC/wsl.localhost/share",
            r"\\?\C:relative",
            r"\\?\C:\work\..\other",
            r"\\?\C:\work:stream",
            r"\\?\GLOBALROOT\Device",
            r"\\.\C:\work",
        ] {
            request["folder"] = json!(forbidden);
            assert!(
                folder(request.clone())
                    .await
                    .unwrap_err()
                    .message
                    .contains("must be absolute")
            );
        }
        request["folder"] = json!("/absolute");
        request["sessionPath"] = json!("stored");
        assert!(
            folder(request)
                .await
                .unwrap_err()
                .message
                .contains("must be absolute")
        );
        // Returning to this computer from another one permits a local absolute path without probing it.
        assert_eq!(
            folder(
                json!({"cwd":"/remote","callerDevice":"peer","folder":"/nonexistent/remote/test"})
            )
            .await
            .unwrap()
            .as_deref(),
            Some("/nonexistent/remote/test")
        );
        assert!(
            folder(json!({"cwd":"/remote","callerDevice":"peer","folder":"//wsl$/Distro"}))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_same_host_relative_folder_uses_the_callers_path_rules() {
        let mut request = json!({"cwd":"/peer/work", "callerDevice":"peer","device":"peer","folder":"../project/", "ownerWindow":1, "callerTab":"tab"});
        assert_eq!(
            folder(request.clone()).await.unwrap().as_deref(),
            Some("/peer/project/")
        );
        for (cwd, relative, want) in [
            (r"C:\Users\admin", "../스풋", r"C:\Users\스풋"),
            ("c:/Users/admin", r"..\스풋게임즈", r"c:\Users\스풋게임즈"),
            (r"C:\", "../../project", r"C:\project"),
            (r"\\wsl$\Distro\home", "../../src", r"\\wsl$\Distro\src"),
        ] {
            request["cwd"] = json!(cwd);
            request["folder"] = json!(relative);
            assert_eq!(
                folder(request.clone()).await.unwrap().as_deref(),
                Some(want)
            );
        }
        request["folder"] = json!(r"\bad");
        assert!(
            folder(request.clone())
                .await
                .unwrap_err()
                .message
                .contains("Not an absolute session folder")
        );
        request["sessionPath"] = json!("stored");
        assert_eq!(folder(request).await.unwrap(), None);
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_str().unwrap();
        std::fs::create_dir(temp.path().join("project")).unwrap();
        let mut request = json!({"cwd":root,"folder":"missing/../project"});
        assert_eq!(
            folder(request.clone()).await.unwrap().unwrap(),
            temp.path().join("project").to_string_lossy()
        );
        request["folder"] = json!("missing");
        assert!(
            folder(request)
                .await
                .unwrap_err()
                .message
                .contains("is not a folder on this computer")
        );
        let spelled = format!("{root}/project/../project");
        assert_eq!(
            folder(json!({"cwd":root,"folder":spelled, "ownerWindow":1, "callerTab":"tab"}))
                .await
                .unwrap(),
            Some(spelled)
        );
        assert_eq!(
            folder(json!({"cwd":"implicit, unprobed"}))
                .await
                .unwrap()
                .as_deref(),
            Some("implicit, unprobed")
        );
    }

    #[tokio::test]
    async fn a_local_tab_uses_its_pool_cwd_and_a_missing_owner_uses_the_supplied_cwd() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_str().unwrap();
        let project = temp.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let mut req = json!({"cwd":"stale","ownerWindow":42,"callerTab":"worker"});
        let live = |win, tab: String| {
            assert_eq!(win, 42);
            assert_eq!(tab, "worker");
            std::future::ready(Ok(Some(root.to_owned())))
        };
        let request = |v: &Value| serde_json::from_value(v.clone()).unwrap();
        assert_eq!(
            resolve(request(&req), live).await.unwrap().as_deref(),
            Some(root)
        );
        assert_eq!(
            resolve(request(&req), |_, _| async { Ok(None) })
                .await
                .unwrap()
                .as_deref(),
            Some("stale")
        );
        req["folder"] = json!("project");
        assert_eq!(
            resolve(request(&req), live).await.unwrap().unwrap(),
            project.to_string_lossy()
        );
        let moved = resolve(request(&req), |_, _| async {
            Err(Fault::new("spawn_folder", "remote tab"))
        })
        .await;
        assert_eq!(moved.unwrap_err().message, "remote tab");
        req["sessionPath"] = json!("stored");
        assert_eq!(folder(req).await.unwrap(), None);
    }
}
