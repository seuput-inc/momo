//! Resolve each page request against the owner catalog before allocating a pool entry.
//! Only the runtime can mint a bot launch. Never deserialize an Acquire from the page.
use super::{Handled, IpcContext, Value, json, pool_window};
use crate::agent::{BackendId, ResumeHandle};
use crate::pool::{self, PageTab};
use crate::schedules::rules::native_session_id;
use crate::server::Fault;
use crate::sessions::{
    deleted::{self, Opening},
    ipc as sessions,
};

fn invalid() -> Fault {
    Fault::new(
        "invalid_agent_backend",
        "The resume handle does not name this conversation.",
    )
}

fn clean_folder(s: &str) -> Option<String> {
    if s.starts_with('/') && !s.starts_with("//") {
        return (!s.contains('\0') && !s.split(['/', '\\']).any(|s| matches!(s, "." | "..")))
            .then(|| s.to_owned());
    }
    crate::agentctl::service::host::windows_session_path(s)
}

/// Both remote entry points leave native IDs and WSL references to tab.open.
/// Only a stock file needs the owning computer's kind and folder probes.
fn remote_stock_file(path: &str) -> Result<bool, Fault> {
    if native_session_id(path) || matches!(crate::wsl_copy::reference::parse_ref(path), Some(Ok(_)))
    {
        return Ok(false);
    }
    if sessions::stock_file(path) {
        return Ok(true);
    }
    Err(Fault::new("invalid_session_path", "Invalid session path"))
}

fn direct_id(path: &str) -> bool {
    let Some(uuid) = path.strip_prefix("direct:") else {
        return false;
    };
    uuid.len() == 36
        && uuid.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

pub(crate) fn resume(
    payload: &Value,
    path: Option<&str>,
    backend: Option<BackendId>,
) -> Result<Option<ResumeHandle>, Fault> {
    let (Some(value), Some(path)) = (payload.get("resumeHandle").filter(|v| !v.is_null()), path)
    else {
        return Ok(None);
    };
    if path.starts_with("momo-journal:") || backend.is_none_or(|b| b == BackendId::Omp) {
        return Ok(None);
    }
    let handle: ResumeHandle = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
    if Some(handle.backend) != backend || handle.native_id != path {
        return Err(invalid());
    }
    validate(handle).map(Some)
}

fn validate(mut handle: ResumeHandle) -> Result<ResumeHandle, Fault> {
    let path = &handle.native_id;
    if !native_session_id(path)
        || (path.contains(':')
            && !(matches!(handle.backend, BackendId::DirectApi(_)) && direct_id(path)))
    {
        return Err(invalid());
    }
    if let Some(folder) = handle.cwd.as_deref() {
        if folder.as_os_str().is_empty() {
            handle.cwd = None;
        } else {
            handle.cwd = Some(
                folder
                    .to_str()
                    .and_then(clean_folder)
                    .ok_or_else(invalid)?
                    .into(),
            );
        }
    }
    Ok(handle)
}

/// Only the owning host may turn an opaque ID into launch credentials.
/// A journal ref identifies its backend. A bare ID must agree with any backend supplied.
pub(crate) async fn owner_resume(
    ctx: &IpcContext,
    file: &str,
    backend: Option<BackendId>,
) -> Result<Option<ResumeHandle>, Fault> {
    let journal = file.starts_with("momo-journal:");
    if !journal && !native_session_id(file) {
        return Ok(None);
    }
    let handle = sessions::native_resume(ctx, file).await?;
    if !journal && backend.is_some_and(|b| b != handle.backend) {
        return Err(invalid());
    }
    validate(handle).map(Some)
}

fn text(v: &Value, field: &str) -> Option<String> {
    v[field]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// From here on, also while the session's header is read, an automatic retirement leaves a local session alone. It
/// stays so when no tab opens: a refused open leaves nothing else that says the session is wanted.
fn opening(target: &Value) -> Option<Opening> {
    let path = text(target, "sessionPath").filter(|_| text(target, "device").is_none())?;
    let backend = serde_json::from_value(target["backend"].clone()).ok();
    Some(Opening::begin(&path, backend))
}

/// The answer of an open. Only one that names the tab holding the session, a new one or its owner's, ends the asking.
pub(crate) fn settle(opening: Option<Opening>, reply: &Value) {
    if let Some(opening) = opening
        && (reply["tabId"].is_string() || reply["ownerTabId"].is_string())
    {
        opening.opened();
    }
}

/// Use the normal catalog and launch checks. A wake never asks a window to show the chat.
pub(crate) fn wake_payload(session: &str, handle: Option<Value>) -> Option<Value> {
    let mut payload = json!({"sessionPath":session, "background":true});
    if let Some(handle) = handle {
        if handle["nativeId"] != session || !handle["backend"].is_object() {
            return None;
        }
        payload["backend"] = handle["backend"].clone();
        payload["resumeHandle"] = handle;
    }
    Some(payload)
}

pub(super) fn spawn(ctx: IpcContext, payload: Value, home: bool) -> Handled {
    Box::pin(async move {
        let opening = opening(&payload);
        let reply = open_tab(ctx, payload, home).await?;
        settle(opening, reply.as_ref().unwrap_or(&Value::Null));
        Ok(reply)
    })
}

/// Revalidate the live reference while attaching. Never replace a vanished holder with a new lane.
pub(crate) async fn attach_live(
    win: i64,
    row: &Value,
    picked: Option<String>,
    background: bool,
) -> Result<Option<Value>, Fault> {
    let Some(live) = text(row, "liveRef") else {
        return Ok(None);
    };
    if sessions::hosted_lanes()
        .iter()
        .any(|lane| lane["ownerRef"] == live)
    {
        pool::attach_hosted(
            win,
            live,
            text(row, "path").ok_or_else(ended)?,
            None,
            picked,
            background,
        )
        .await
        .map(Some)
    } else {
        pool::attach_catalog(
            win,
            text(row, "ownerTabId").ok_or_else(ended)?,
            live,
            background,
        )
        .await
        .map(Some)
    }
}

/// Only a new local background chat can ask for the sign-in binding. Reject
/// conflicts before a session reference can attach to an existing tab.
fn omp_sign_in(payload: &Value, home: bool) -> Result<Option<String>, Fault> {
    if payload.get("ompSignInAccountId").is_none() {
        return Ok(None);
    }
    let invalid = || Fault::new("invalid_params", "Invalid OMP sign-in tab");
    if home
        || payload["background"] != true
        || payload["kind"] != "chat"
        || payload["placeholder"] == true
        || [
            "sessionPath",
            "resumeHandle",
            "backend",
            "device",
            "worktree",
            "role",
            "workerRoute",
            "botHome",
        ]
        .iter()
        .any(|key| !payload[*key].is_null())
    {
        return Err(invalid());
    }
    text(payload, "ompSignInAccountId")
        .map(Some)
        .ok_or_else(invalid)
}

fn open_tab(ctx: IpcContext, payload: Value, home: bool) -> Handled {
    Box::pin(async move {
        let Some(win) = pool_window(&ctx) else {
            return Ok(Some(Value::Null));
        };
        let device = text(&payload, "device");
        let omp_sign_in = omp_sign_in(&payload, home)?;
        let mut path = text(&payload, "sessionPath");
        let picked = text(&payload, "tabId");
        let background = payload["background"] == true;

        if device.is_none()
            && let Some(file) = path.as_deref()
            && (file.starts_with("momo-live:") || file.starts_with("momo-journal:"))
        {
            let row = sessions::opening_row(ctx.clone(), file).await?;
            if let Some(held) = attach_live(win, &row, picked.clone(), background).await? {
                return Ok(Some(held));
            }
            path = text(&row, "path");
        }
        let backend = match payload.get("backend") {
            None => None,
            Some(b) if b["kind"] == "omp" => Some(BackendId::Omp),
            Some(b) => Some(serde_json::from_value(b.clone()).map_err(|_| {
                Fault::new(
                    "invalid_agent_backend",
                    "Unknown agent backend for this tab.",
                )
            })?),
        };
        let handle = resume(&payload, path.as_deref(), backend)?;
        let mut request = PageTab {
            omp_sign_in,
            tab: picked.clone(),
            // Display only. A page can never set agent_opened or obtain a worker's launch privileges.
            background,
            session_path: path.clone(),
            device: device.clone(),
            backend,
            home,
            explicit_kind: payload.get("kind").is_some(),
            chat: payload["kind"] == "chat",
            cwd: text(&payload, "cwd"),
            role: text(&payload, "role"),
            task: text(&payload, "task"),
            worktree: payload.get("worktree").filter(|v| !v.is_null()).cloned(),
            placeholder: payload["placeholder"] == true,
            default_workspace: payload["defaultWorkspace"] == true,
            restore_saved: payload["restoreSaved"] == true,
            resume_handle: handle,
            ..Default::default()
        };
        if let Some(file) = path.as_deref() {
            if let Some(reply) = pool::reopen_held_file(
                None,
                win,
                file.into(),
                device.clone(),
                home,
                !request.background,
            )
            .await?
            {
                return Ok(Some(reply));
            }
            if device.is_none()
                && !file.starts_with("momo-journal:")
                && let Some(lane) = sessions::hosted_lanes()
                    .into_iter()
                    .find(|lane| lane["sessionPath"] == file)
            {
                let owner = text(&lane, "ownerRef").unwrap_or_else(|| file.into());
                return pool::attach_hosted(
                    win,
                    owner,
                    file.into(),
                    text(&payload, "kind"),
                    picked,
                    background,
                )
                .await
                .map(Some);
            }
            if device.is_none()
                && request.resume_handle.is_none()
                && let Some(handle) = owner_resume(&ctx, file, backend).await?
            {
                request.session_path = Some(handle.native_id.clone());
                request.backend = Some(handle.backend);
                request.resume_handle = Some(handle);
            }
            if let Some(handle) = &request.resume_handle {
                if let Some(cwd) = &handle.cwd {
                    if device.is_none() && !tokio::fs::metadata(cwd).await.is_ok_and(|d| d.is_dir())
                    {
                        return Ok(Some(
                            json!({"tabId":null,"refusal":"folder-missing","folder":cwd}),
                        ));
                    }
                    request.cwd = Some(cwd.to_string_lossy().into_owned());
                }
            } else if device.is_none() {
                let mut info = sessions::stored_folder(&ctx, file).await?;
                let chat = info["kind"] == "chat";
                if request.explicit_kind && chat != request.chat {
                    return Ok(Some(json!({"tabId":null,"refusal":"kind-mismatch"})));
                }
                request.chat = chat;
                if let Some(folder) = text(&info, "folder") {
                    if chat {
                        let legacy = momo_base::fs::path::omp_agent_dir()
                            .parent()
                            .map(|d| d.join("work"));
                        if info["missing"] != true
                            && legacy.as_deref() == Some(std::path::Path::new(&folder))
                        {
                            request.chat_home = Some(folder);
                        }
                    } else {
                        sessions::restore_folder(&ctx, file, &mut info, request.restore_saved)
                            .await?;
                        if info["missing"] == true {
                            let mut refusal =
                                json!({"tabId":null,"refusal":"folder-missing","folder":folder});
                            if let Some(saved) = info.get("saved") {
                                refusal["saved"] = saved.clone();
                            }
                            return Ok(Some(refusal));
                        }
                        request.cwd = Some(folder);
                    }
                }
            } else {
                remote_stock_file(file)?;
            }
        }
        Ok(Some(
            pool::spawn_page_tab(None, win, request)
                .await?
                .unwrap_or_default(),
        ))
    })
}

fn ended() -> Fault {
    Fault::new("session_not_open", "This session has ended.")
}

pub(super) fn bot(ctx: IpcContext, request: &Value, home: bool) -> Handled {
    let id = text(request, "botId");
    let path = text(request, "sessionPath");
    let valid = request.as_object().is_some_and(|o| {
        o.keys()
            .all(|key| matches!(key.as_str(), "botId" | "sessionPath" | "tabId"))
    }) && request
        .get("sessionPath")
        .is_some_and(|value| value.is_null() || path.is_some());
    // Legacy desktop clients used {botId, sessionPath: null} for a new chat.
    if valid
        && path.is_none()
        && let Some(id) = id.as_deref()
    {
        return super::open_home(ctx, id, None, true, None, request);
    }
    let picked = text(request, "tabId");
    Box::pin(async move {
        let (Some(win), Some(id), true) = (pool_window(&ctx), id, valid) else {
            return Ok(Some(Value::Null));
        };
        let opening = path.as_deref().map(|path| Opening::begin(path, None));
        let mut launch = sessions::bot_launch(&id, path.as_deref()).await?;
        if launch["botId"].is_null() {
            let reply = spawn(
                ctx,
                json!({"cwd":launch["cwd"],"kind":"agent","sessionPath":path,"tabId":picked}),
                true,
            )
            .await?;
            settle(opening, reply.as_ref().unwrap_or(&Value::Null));
            return Ok(reply);
        }
        launch["tabId"] = json!(picked);
        let reply = pool::open_bot(win, launch, home).await?;
        settle(opening, &reply);
        Ok(Some(reply))
    })
}

fn missing_folder(folder: &str) -> Fault {
    Fault::new(
        "session_folder_missing",
        format!("The folder this session belongs in no longer exists: {folder}"),
    )
}

fn native_window(handle: &ResumeHandle, kind: &Value) -> Value {
    // The ordinary window target carries only a path. Restore a single verified tab
    // so the backend, account and handle survive the shell's window round trip.
    json!({"layout":{"version":1,"activeIndex":0,"tabs":[{
        "sessionPath":handle.native_id,"backend":handle.backend,"accountId":handle.account_id(),
        "resumeHandle":handle,"cwd":handle.cwd,"kind":if kind == "chat" {"chat"} else {"agent"}
    }]}})
}

async fn focus_owner(window: &Value) -> Result<bool, Fault> {
    let Some(owner) = window.as_i64().filter(|id| *id > 0) else {
        return Ok(false);
    };
    crate::ipc::shell_request("win.focus", &json!({"win":owner})).await
}

pub(super) async fn new_window(ctx: IpcContext, target: &Value) -> Result<Value, Fault> {
    use crate::ipc::shell_request;
    if focus_owner(&target["ownerWindow"]).await? {
        return Ok(json!(true));
    }
    // The new window opens the tab itself, once it is there. Marked first: it can be faster than this answer.
    if let Some(path) = text(target, "sessionPath").filter(|_| text(target, "device").is_none()) {
        deleted::ask(&path, None);
    }
    let mut request = json!({});
    if target["page"] == "board" {
        request["page"] = json!("board");
    } else {
        let device = text(target, "device");
        let mut cwd = text(target, "cwd").or_else(|| text(target, "callerCwd"));
        if let Some(host) = &device {
            request["device"] = json!(host);
        }
        if let Some(path) = text(target, "sessionPath") {
            if device.is_none()
                && let Some(handle) = owner_resume(&ctx, &path, None).await?
            {
                if path != handle.native_id {
                    let held =
                        pool::ipc_session_owner(None, handle.native_id.clone(), None).await?;
                    if focus_owner(&held["winId"]).await? {
                        deleted::opened(&path);
                        return Ok(json!(true));
                    }
                }
                let folder = handle.cwd.as_ref().ok_or_else(invalid)?;
                if !tokio::fs::metadata(folder).await.is_ok_and(|d| d.is_dir()) {
                    return Err(missing_folder(&folder.to_string_lossy()));
                }
                return shell_request::<bool>("win.open", &native_window(&handle, &target["kind"]))
                    .await
                    .map(Value::Bool);
            }
            let info = if let Some(host) = &device {
                if !remote_stock_file(&path)? {
                    json!({"kind":target["kind"]})
                } else {
                    use crate::remote::devices::host_call::page_request;
                    let kind =
                        page_request(host, "sessions.kindFor", json!({"sessionPath":path}), None)
                            .await?;
                    let mut info = if kind == "chat" {
                        json!({})
                    } else {
                        page_request(
                            host,
                            "sessions.folder",
                            json!({"sessionPath":path,"restore":false}),
                            None,
                        )
                        .await
                        .unwrap_or_default()
                    };
                    info["kind"] = kind;
                    info
                }
            } else {
                sessions::stored_folder(&ctx, &path).await?
            };
            request["sessionPath"] = json!(path);
            if info["kind"] == "chat" {
                cwd = None;
                request["kind"] = json!("chat");
            } else {
                if info["missing"] == true {
                    return Err(missing_folder(info["folder"].as_str().unwrap_or_default()));
                }
                cwd = text(&info, "folder").or(cwd);
                request["kind"] = json!("agent");
            }
        }
        request["cwd"] = match cwd {
            Some(cwd) => json!(cwd),
            None if device.is_none() && request["kind"] != "chat" => json!(sessions::initial_cwd()),
            None => super::super::sidecar::ipc_default_workspace(ctx, vec![json!(device)])
                .await?
                .unwrap_or_default(),
        };
    }
    shell_request::<bool>("win.open", &request)
        .await
        .map(Value::Bool)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_sign_in_never_overrides_an_existing_or_remote_owner() {
        let valid = json!({"kind":"chat","background":true,"ompSignInAccountId":"new"});
        assert_eq!(omp_sign_in(&valid, false).unwrap().as_deref(), Some("new"));
        for (key, value) in [
            ("device", json!("peer")),
            ("sessionPath", json!("existing")),
            ("backend", json!({"kind":"omp"})),
            ("placeholder", json!(true)),
            ("background", json!(false)),
            ("ompSignInAccountId", Value::Null),
        ] {
            let mut request = valid.clone();
            request[key] = value;
            assert!(omp_sign_in(&request, false).is_err());
        }
    }

    #[test]
    fn windows_bot_targets_keep_the_owner_and_the_verified_conversation() {
        let folder = r"C:\Users\admin\.momo\bots\스풋";
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        let mut handle = ResumeHandle::new(backend, "thread");
        handle.cwd = Some(r"\\?\c:\Users/admin\.momo/bots\스풋".into());
        handle.set_account_id("owner");
        let payload = json!({"resumeHandle":handle});
        let verified = resume(&payload, Some("thread"), Some(backend))
            .unwrap()
            .unwrap();
        let window = native_window(&verified, &json!("agent"));
        let tab = &window["layout"]["tabs"][0];
        assert_eq!(tab["cwd"], folder);
        assert_eq!(tab["accountId"], "owner");
        assert_eq!(tab["sessionPath"], "thread");
        assert!(remote_stock_file(r"\\?\c:\Users/admin\.momo/bots\스풋\chat.JSONL").unwrap());
        for key in ["thread", "momo-journal:codex:cli-codex-0123"] {
            assert!(!remote_stock_file(key).unwrap());
        }
        for bad in [
            r"C:chat.jsonl",
            r"\\?\C:\bots/../chat.jsonl",
            "momo-journal:codex:../thread",
        ] {
            assert!(remote_stock_file(bad).is_err());
        }
    }

    #[test]
    fn direct_conversation_ids_are_uuid_shaped() {
        assert!(direct_id("direct:12345678-0123-abcd-EF01-abcdef123456"));
        assert!(!direct_id("direct:bad"));
        assert!(!direct_id("direct:12345678-0123-abcd-EF01-abcdef12345Z"));
    }

    #[test]
    fn new_window_restores_the_verified_native_tab_with_its_account() {
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        let mut handle = ResumeHandle::new(backend, "thread");
        handle.cwd = Some("/saved/project".into());
        handle.set_account_id("owner");
        let request = native_window(&handle, &json!("chat"));
        let tab = &request["layout"]["tabs"][0];
        assert_eq!(tab["sessionPath"], "thread");
        assert_eq!(tab["backend"], json!(backend));
        assert_eq!(tab["accountId"], "owner");
        assert_eq!(tab["kind"], "chat");
        assert_eq!(tab["cwd"], "/saved/project");
        assert_eq!(tab["resumeHandle"], json!(handle));
        assert!(
            resume(tab, Some("momo-journal:codex:ref"), Some(backend))
                .unwrap()
                .is_none()
        );
        assert!(
            resume(&json!({"resumeHandle":null}), Some("thread"), Some(backend))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn account_and_conversation_stay_bound_to_a_clean_folder() {
        let b = json!({"kind":"provider_cli","provider":"codex"});
        let backend: BackendId = serde_json::from_value(b.clone()).unwrap();
        let mut payload = json!({"resumeHandle":{"nativeId":"thread","backend":b,"cwd":"/repo","metadata":{"accountId":"mine"}}});
        assert_eq!(
            resume(&payload, Some("thread"), Some(backend))
                .unwrap()
                .unwrap()
                .account_id(),
            Some("mine")
        );
        assert!(resume(&payload, Some("other"), Some(backend)).is_err());
        for bad in [
            "/tmp/../repo",
            "rel",
            r"C:\repo\.\child",
            "//server",
            "/a\0b",
        ] {
            payload["resumeHandle"]["cwd"] = json!(bad);
            assert!(resume(&payload, Some("thread"), Some(backend)).is_err());
        }
        assert!(clean_folder(r"C:\repo").is_some() && clean_folder(r"\\host\share\repo").is_some());
    }
}
