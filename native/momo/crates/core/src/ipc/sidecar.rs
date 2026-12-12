//! Direct core IPC handlers for all `sidecar:*` and `wsl-host:project-*` channels
//! (7 channels, H(c), routed `tauri-shell -> momo-core`):
//! The pool resolves the active entry, status, restarts and project changes. The shell shows
//! the native sheet. The default workspace resolves locally or on its host. The WSL project channels
//! use the caller's pool window and active tab, the sidebar's project list in `<userData>/prefs.json` and the
//! choice kept by `setup/wsl/project.rs`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry, Scope};

/// The sidebar's project list in `<userData>/prefs.json` (`SIDEBAR_PROJECTS_PREF`, `src/shared/sidebar-projects.ts`).
const SIDEBAR_PROJECTS_PREF: &str = "sidebarProjects";

pub(super) fn register(registry: &mut Registry) {
    registry.add("pool.openLane", crate::pool::open_local_lane);
}

pub(super) fn ipc_default_workspace(_: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(device) = args
            .first()
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        {
            return Ok(Some(
                crate::remote::devices::host_call::request(
                    device,
                    "workspace.default",
                    serde_json::json!({}),
                    None,
                )
                .await?,
            ));
        }
        let dir = crate::server::on_pool(
            || momo_base::fs::default_workspace(&momo_base::paths::momo_home(), true),
            "The file system call panicked",
        )
        .await??;
        Ok(Some(serde_json::json!(dir)))
    })
}

pub(super) fn ipc_restart(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let win =
            super::tabs::pool_window(&ctx).ok_or_else(|| Fault::new("no_window", "No window"))?;
        let payload = args.first().unwrap_or(&Value::Null);
        let tab = payload["tabId"].as_str().map(str::to_owned);
        let session = payload["sessionPath"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if std::env::var("MOMO_TEST_NODE_INSPECT").as_deref() == Ok("1")
            && super::tabs::restart_overridden(ctx, args).await?
        {
            return Ok(None);
        }
        if !crate::pool::ipc_restart(win, tab, session).await? {
            return Err(Fault::new("unknown_tab", "Unknown tab"));
        }
        Ok(None)
    })
}

pub(super) fn ipc_select_project(ctx: IpcContext, _: Vec<Value>) -> Handled {
    if !ctx.caller.window.is_some_and(|win| win > 0)
        || ctx.caller.conn_id.is_some()
        || ctx.caller.native_window == Some(false)
    {
        return Box::pin(async { Ok(Some(Value::Null)) });
    }
    change_project(ctx, None)
}

pub(super) fn ipc_set_project(ctx: IpcContext, args: Vec<Value>) -> Handled {
    match args
        .first()
        .and_then(|p| p["cwd"].as_str())
        .filter(|s| !s.is_empty())
    {
        Some(cwd) => change_project(ctx, Some(cwd.to_owned())),
        None => Box::pin(async { Ok(Some(false.into())) }),
    }
}

async fn pick_folder(win: i64, cwd: &str) -> Result<Option<String>, Fault> {
    let chosen: Option<String> =
        super::shell_request("sidecar.pickFolder", &json!({"wc":win, "cwd":cwd})).await?;
    Ok(chosen.filter(|path| !path.is_empty()))
}

fn change_project(ctx: IpcContext, requested: Option<String>) -> Handled {
    Box::pin(async move {
        let picked = requested.is_none();
        let declined = if picked { Value::Null } else { false.into() };
        let Some(win) = super::tabs::pool_window(&ctx) else {
            return Ok(Some(declined));
        };
        let Some(target) = crate::pool::ipc_project_target(None, win).await? else {
            return Ok(Some(declined));
        };
        let device = target.device.clone();
        let cwd = match requested {
            Some(cwd) => cwd,
            None if device.is_some() => {
                return Err(Fault::new(
                    "remote_path_native",
                    "The project is on another device",
                ));
            }
            None => {
                let Some(cwd) = pick_folder(win, &target.cwd).await? else {
                    return Ok(Some(declined));
                };
                cwd
            }
        };
        let cwd = if let Some(host) = device.as_deref() {
            if crate::remote::devices::host_call::request(
                host,
                "fs.listDirs",
                json!({"path":cwd}),
                None,
            )
            .await
            .is_err()
            {
                return Ok(Some(declined));
            }
            cwd
        } else {
            #[cfg(not(windows))]
            let cwd = tokio::fs::canonicalize(&cwd)
                .await
                .map_or(cwd, |p| p.to_string_lossy().into_owned());
            if !picked && !tokio::fs::metadata(&cwd).await.is_ok_and(|m| m.is_dir()) {
                return Ok(Some(declined));
            }
            cwd
        };
        if !target.apply(ctx.user_data.clone(), cwd.clone()).await? {
            return Ok(Some(declined));
        }
        // As before, a sidebar write never holds up a restart or undoes it on failure.
        tokio::spawn(crate::routines::ipc::ipc_sidebar_projects_command(
            ctx,
            vec![json!({"action":"add","path":cwd}), json!(device)],
        ));
        Ok(Some(if picked { cwd.into() } else { true.into() }))
    })
}

pub(super) fn ipc_status_get(ctx: IpcContext, _: Vec<Value>) -> Handled {
    Box::pin(async move {
        let Some(win) = super::tabs::pool_window(&ctx) else {
            return Ok(Some(json!({"status":"starting", "cwd":""})));
        };
        crate::pool::ipc_status(None, win).await.map(Some)
    })
}

/// `wsl-host:project-get(cwd)`: the listed project's saved host and the WSL 2 distributions to choose from.
pub(super) fn ipc_wsl_project_get(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if args.len() > 1 {
            return Err(local_only("The project host takes no device or profile."));
        }
        let (profile, cwd) = admitted(&ctx, args.first(), host_profile(&ctx)).await?;
        let host = crate::setup::wsl::project::host(&profile, &cwd, &Scope::detached()).await?;
        Ok(Some(host))
    })
}

/// `wsl-host:project-set(cwd, id)`: `id` a registered WSL 2 distribution, or null for Windows.
pub(super) fn ipc_wsl_project_set(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if args.len() > 2 {
            return Err(local_only("The project host takes no device or profile."));
        }
        let id = match args.get(1) {
            Some(Value::Null) => None,
            Some(Value::String(id)) => Some(id.clone()),
            _ => {
                return Err(Fault::new(
                    "invalid_params",
                    "Choose Windows or a registered WSL 2 distribution.",
                ));
            }
        };
        let (profile, cwd) = admitted(&ctx, args.first(), host_profile(&ctx)).await?;
        crate::setup::wsl::project::choose(&profile, &cwd, id, &Scope::detached()).await?;
        Ok(None)
    })
}

fn local_only(message: &str) -> Fault {
    Fault::new("wsl_host_local_only", message)
}

fn unavailable(message: &str) -> Fault {
    Fault::new("wsl_project_unavailable", message)
}

/// The host profile a project's choice is kept in: `<userData>` on Windows; none elsewhere (no WSL to choose).
fn host_profile(ctx: &IpcContext) -> Option<PathBuf> {
    if cfg!(windows) {
        ctx.user_data.clone()
    } else {
        None
    }
}

/// The caller and project as main's `createWslProjectIpc` admitted them: this computer's own window whose active tab
/// is a local tab of that window, and a listed local Windows project whose folder is there. The folder check yields,
/// so both are read again after it: a switch to a paired tab or a removal from the list revokes the request.
async fn admitted(
    ctx: &IpcContext,
    requested: Option<&Value>,
    profile: Option<PathBuf>,
) -> Result<(PathBuf, String), Fault> {
    let (profile, cwd) = known_project(ctx, requested, profile).await?;
    if !tokio::fs::metadata(&cwd)
        .await
        .is_ok_and(|meta| meta.is_dir())
    {
        return Err(unavailable("The project folder is gone."));
    }
    known_project(ctx, requested, Some(profile)).await
}

async fn known_project(
    ctx: &IpcContext,
    requested: Option<&Value>,
    profile: Option<PathBuf>,
) -> Result<(PathBuf, String), Fault> {
    let Some(profile) = profile else {
        return Err(local_only(
            "Choose the execution host on this Windows computer.",
        ));
    };
    let win = local_window(ctx)?;
    if !crate::pool::ipc_window_has_own_tab(win).await? {
        return Err(local_only("Choose the execution host from a local tab."));
    }
    let cwd = listed_project(&profile, requested)?;
    Ok((profile, cwd))
}

/// This computer's own desktop window: never a paired page, a paired device's caller or a main-delegated caller with
/// no window.
fn local_window(ctx: &IpcContext) -> Result<i64, Fault> {
    let caller = &ctx.caller;
    match caller.window {
        Some(win)
            if win > 0
                && caller.conn_id.is_none()
                && caller.device_id.is_none()
                && caller.native_window != Some(false) =>
        {
            Ok(win)
        }
        _ => Err(local_only(
            "Choose the execution host on this Windows computer.",
        )),
    }
}

/// `requested` exactly as the sidebar lists it (present, a local Windows folder): never a renderer's own path.
fn listed_project(profile: &Path, requested: Option<&Value>) -> Result<String, Fault> {
    let refused = || unavailable("Choose an existing local project.");
    let requested = requested.and_then(Value::as_str).ok_or_else(refused)?;
    let prefs = profile.join("prefs.json");
    let listed = crate::prefs::get(&prefs.to_string_lossy(), SIDEBAR_PROJECTS_PREF)
        .ok()
        .flatten();
    let projects = listed
        .as_ref()
        .and_then(|state| state.get("projects"))
        .and_then(Value::as_array);
    let known = projects.is_some_and(|projects| {
        projects.iter().any(|entry| {
            entry.get("path").and_then(Value::as_str) == Some(requested)
                && entry.get("missing") != Some(&Value::Bool(true))
        })
    });
    if !known || !local_windows_project(requested) {
        return Err(refused());
    }
    Ok(requested.to_owned())
}

/// `isLocalWindowsProject` (`src/shared/sidebar-projects.ts`): a drive path, or a `\\wsl$\<distro>` /
/// `\\wsl.localhost\<distro>` share; never another network share.
fn local_windows_project(path: &str) -> bool {
    let sep = |c: char| c == '\\' || c == '/';
    let mut chars = path.chars();
    let (first, second, third) = (chars.next(), chars.next(), chars.next());
    if first.is_some_and(|c| c.is_ascii_alphabetic())
        && second == Some(':')
        && third.is_some_and(sep)
    {
        return true;
    }
    if !(first.is_some_and(sep) && second.is_some_and(sep)) {
        return false;
    }
    let rest = &path[2..];
    let Some(split) = rest.find(sep) else {
        return false;
    };
    let (host, rest) = (&rest[..split], &rest[split + 1..]);
    if !(host.eq_ignore_ascii_case("wsl$") || host.eq_ignore_ascii_case("wsl.localhost")) {
        return false;
    }
    let distro = rest.split(sep).next().unwrap_or_default();
    !distro.is_empty()
        && distro != "."
        && distro != ".."
        && !distro.contains([':', '*', '?', '"', '<', '>', '|'])
}

#[cfg(test)]
mod tests {

    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;

    fn ctx(window: Option<i64>, conn_id: Option<&str>) -> IpcContext {
        IpcContext {
            caller: Caller {
                key: match conn_id {
                    Some(id) => format!("c{id}"),
                    None => format!("w{}", window.unwrap_or(0)),
                },
                window,
                conn_id: conn_id.map(str::to_owned),
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[tokio::test]
    async fn a_project_picker_asks_the_shell_for_the_calling_window_and_honours_cancel() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let (shell, _out, mut frames) = crate::server::Events::capture();
        crate::ipc::windows::SHELL.send_replace(None);
        crate::ipc::windows::attach(&shell).unwrap();
        let port = crate::ipc::windows::SHELL.borrow().clone().unwrap();
        for (answer, expected) in [("null", None), (r#""/chosen""#, Some("/chosen"))] {
            let pick = tokio::spawn(pick_folder(42, "/current"));
            let frame = frames.recv().await.unwrap();
            let request: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(request["data"]["method"], "sidecar.pickFolder");
            assert_eq!(request["data"]["args"], json!({"wc":42,"cwd":"/current"}));
            crate::ports::apply_answer(&port, request["data"]["ask"].as_u64().unwrap(), Ok(answer));
            assert_eq!(pick.await.unwrap().unwrap().as_deref(), expected);
        }
        crate::ipc::windows::SHELL.send_replace(None);
    }

    #[tokio::test]
    async fn sidecar_calls_without_a_window_do_not_consult_main() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let caller = ctx(None, None);
        assert_eq!(
            ipc_status_get(caller.clone(), vec![]).await.unwrap(),
            Some(json!({"status":"starting","cwd":""}))
        );
        assert_eq!(
            ipc_restart(caller.clone(), vec![]).await.unwrap_err().code,
            "no_window"
        );
        assert_eq!(
            ipc_select_project(caller.clone(), vec![]).await.unwrap(),
            Some(Value::Null)
        );
        assert_eq!(
            ipc_set_project(caller, vec![json!({"cwd":"/tmp"})])
                .await
                .unwrap(),
            Some(false.into())
        );

        let mut delegated = ctx(Some(4), None);
        delegated.caller.native_window = Some(false);
        assert_eq!(super::super::tabs::pool_window(&delegated), Some(4));
        assert_eq!(
            ipc_select_project(delegated, vec![]).await.unwrap(),
            Some(Value::Null)
        );
        let remote = ipc_default_workspace(ctx(Some(4), None), vec![json!("missing")]).await;
        assert_eq!(remote.unwrap_err().code, "remote_unknown_device");
    }

    #[tokio::test]
    async fn wsl_project_host_is_refused_off_a_local_windows_window() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let project = json!(r"\\wsl.localhost\Ubuntu\home\proj");
        // No profile (any computer but Windows), a paired page, a main-delegated caller, and a window with no pool tab.
        for (context, profile) in [
            (ctx(Some(4), None), None),
            (
                ctx(Some(-2), Some("web-1")),
                Some(PathBuf::from("/profile")),
            ),
            (
                IpcContext {
                    caller: Caller {
                        native_window: Some(false),
                        ..ctx(Some(4), None).caller
                    },
                    user_data: None,
                },
                Some(PathBuf::from("/profile")),
            ),
            (ctx(Some(4), None), Some(PathBuf::from("/profile"))),
        ] {
            let fault = admitted(&context, Some(&project), profile)
                .await
                .unwrap_err();
            assert_eq!(fault.code, "wsl_host_local_only");
        }
        if !cfg!(windows) {
            for handled in [
                ipc_wsl_project_get(ctx(Some(4), None), vec![project.clone()]),
                ipc_wsl_project_set(ctx(Some(4), None), vec![project.clone(), Value::Null]),
            ] {
                assert_eq!(handled.await.unwrap_err().code, "wsl_host_local_only");
            }
        }
        // A device or profile argument, or an id that is neither a distribution nor null, is never a local call.
        let fault = ipc_wsl_project_get(ctx(Some(4), None), vec![project.clone(), json!("host")])
            .await
            .unwrap_err();
        assert_eq!(fault.code, "wsl_host_local_only");
        let fault = ipc_wsl_project_set(ctx(Some(4), None), vec![project.clone()])
            .await
            .unwrap_err();
        assert_eq!(fault.code, "invalid_params");
    }

    #[test]
    fn wsl_project_is_one_the_sidebar_lists_as_a_present_local_windows_folder() {
        let dir = tempfile::tempdir().unwrap();
        let wsl = r"\\wsl.localhost\Distro\home\Project";
        let network = r"\\some-server\share";
        let gone = r"C:\gone";
        // Nothing listed yet: nothing is admitted.
        assert_eq!(
            listed_project(dir.path(), Some(&json!(wsl)))
                .unwrap_err()
                .code,
            "wsl_project_unavailable"
        );
        let prefs = dir.path().join("prefs.json");
        crate::prefs::set(
            &prefs.to_string_lossy(),
            SIDEBAR_PROJECTS_PREF,
            json!({"projects": [
                {"path": wsl, "addedAt": 1},
                {"path": network, "addedAt": 2},
                {"path": gone, "addedAt": 3, "missing": true},
            ]}),
        )
        .unwrap();
        assert_eq!(listed_project(dir.path(), Some(&json!(wsl))).unwrap(), wsl);
        for requested in [
            json!(wsl.to_lowercase()),
            json!(r"C:\elsewhere"),
            json!(network),
            json!(gone),
            json!({"cwd": wsl}),
        ] {
            assert_eq!(
                listed_project(dir.path(), Some(&requested))
                    .unwrap_err()
                    .code,
                "wsl_project_unavailable",
                "{requested}"
            );
        }
        assert!(listed_project(dir.path(), None).is_err());
    }

    #[test]
    fn local_windows_project_matches_the_shared_rule() {
        for path in [
            r"C:\work",
            "d:/work",
            r"\\wsl$\Ubuntu",
            r"\\WSL.LOCALHOST\Ubuntu\home",
            "//wsl.localhost/Ubuntu/",
        ] {
            assert!(local_windows_project(path), "{path}");
        }
        for path in [
            "/home/me",
            "C:",
            r"\\server\share",
            r"\\wsl.localhost\..\x",
            r"\\wsl.localhost\.",
            r"\\wsl.localhost\",
            r"\\wsl.localhost",
            r"\\wsl$\a:b",
            "relative",
        ] {
            assert!(!local_windows_project(path), "{path}");
        }
    }
}
