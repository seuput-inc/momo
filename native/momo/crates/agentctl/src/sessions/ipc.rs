//! Direct core IPC handlers for sessions and window-open channels
//! (15 channels, H(c), routed `tauri-shell -> momo-core`).

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use momo_base::relock::Relock;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use momo_base::repo_images;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry, Reply, Scope};

static PORT: IpcPort = IpcPort::new(
    "sessions_unavailable",
    "Sessions IPC service is not connected",
);

/// Inputs supplied by the desktop index, never by a page.
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Binding {
    sessions_root: Option<PathBuf>,
    bots: Option<Value>,
    control_port: Option<u64>,
}
static INDEX: Mutex<Option<Binding>> = Mutex::new(None);

/// Lookup in the window pool, installed by the core. None means no cwd on the requested host.
type PeerCwd = fn(IpcContext, String) -> Handled;
static PEER_CWD: OnceLock<PeerCwd> = OnceLock::new();

pub fn install_peer_cwd(read: PeerCwd) {
    let _ = PEER_CWD.set(read);
}

async fn peer_scope(ctx: IpcContext, device: &str, scope: &str) -> Result<Value, Fault> {
    let mut params = json!({"scope":scope});
    if scope == "local"
        && let Some(read) = PEER_CWD.get()
        && let Some(Value::String(cwd)) = read(ctx, device.to_owned()).await?
    {
        params["cwd"] = cwd.into();
    }
    Ok(params)
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("sessions.targets", |call| {
        Box::pin(async move {
            let rows = targets(call.params()?, None, call.scope).await?;
            Reply::json(&rows)
        })
    });
    registry.add("sessions.artwork", |call| {
        Box::pin(async move {
            let images = artwork(call.params()?, None, call.scope).await?;
            Reply::json(&images)
        })
    });
    registry.add("sessions.ipcPort", |call| {
        Box::pin(async move {
            let binding: Binding = call.params()?;
            let reply = PORT.open_call(call).await?;
            *INDEX.relock() = Some(binding);
            Ok(reply)
        })
    });
}

pub fn ipc_board_open_window(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("openBoardWindow", ctx, args)
}

pub fn ipc_session_open_new_window(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("openNewWindow", ctx, args)
}

pub fn ipc_sessions_artwork(_: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.into_iter().next().unwrap_or(Value::Null);
        Ok(Some(
            artwork(
                serde_json::from_value(payload.clone()).map_err(Fault::invalid_params)?,
                device(&payload),
                Scope::detached(),
            )
            .await?,
        ))
    })
}

fn device(payload: &Value) -> Option<&str> {
    payload["device"].as_str().filter(|id| !id.is_empty())
}

/// A saved stock file or a native conversation id, the same admission for each mutation.
fn session_path(args: &[Value]) -> Result<&str, Fault> {
    args.first()
        .and_then(|p| p["sessionPath"].as_str())
        .filter(|path| path.ends_with(".jsonl") || crate::schedules::rules::native_session_id(path))
        .ok_or_else(|| Fault::new("invalid_session_path", "Invalid session path"))
}

fn mutate(method: &'static str, ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        session_path(&args)?;
        PORT.ask_void(method, ctx, args).await
    })
}

pub fn ipc_sessions_delete(ctx: IpcContext, args: Vec<Value>) -> Handled {
    mutate("delete", ctx, args)
}

pub fn ipc_sessions_hand_off(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("handOff", ctx, args)
}

/// The owner index and agent control consume the same summary changes. Only an opening
/// service may lack the first snapshot. In that case use the ordinary summaries read.
pub async fn hosted_holds(ctx: IpcContext, path: &str) -> Result<bool, Fault> {
    use crate::agentctl::service::{instance, types::SessionSummary};
    if path.starts_with("tab:") {
        return Ok(false);
    }
    let port = INDEX
        .relock()
        .as_ref()
        .and_then(|binding| binding.control_port);
    if let Some(port) = port
        && let Ok(control) = instance(port)
    {
        let state = control.host.state();
        if state.summaries_known(None) {
            return Ok(state
                .summaries(None)
                .iter()
                .any(|s| s.session_path == path && s.is_hosted()));
        }
    }
    let Some(whole) = ipc_sessions_summaries(ctx, vec![]).await? else {
        return Ok(false);
    };
    let rows: Vec<SessionSummary> =
        serde_json::from_value(whole["sessions"].clone()).map_err(Fault::internal)?;
    Ok(rows.iter().any(|s| s.session_path == path && s.is_hosted()))
}

/// SessionLinksParams. Local mutations still use the shared URL parser and notify all readers.
fn link_command(command: &Value) -> Result<bool, Fault> {
    let invalid = || Fault::new("invalid_params", "Invalid session link command");
    let fields = command.as_object().ok_or_else(invalid)?;
    let valid = |v: &Value| v.as_str().is_some_and(|s| !s.is_empty() && valid_path(s));
    match command["type"].as_str() {
        Some("session_links")
            if fields
                .keys()
                .all(|k| matches!(k.as_str(), "type" | "sessionPath"))
                && command.get("sessionPath").is_none_or(valid) =>
        {
            Ok(true)
        }
        Some("session_link_add" | "session_link_remove")
            if fields.len() == 3 && valid(&command["sessionPath"]) && valid(&command["url"]) =>
        {
            Ok(false)
        }
        _ => Err(invalid()),
    }
}

pub fn ipc_sessions_links(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().unwrap_or(&Value::Null);
        let command = &payload["command"];
        let read = link_command(command)?;
        if let Some(device) = device(payload) {
            return crate::remote::devices::host_call::request(
                device,
                "sessions.links",
                json!({"command":command}),
                None,
            )
            .await
            .map(Some);
        }
        if read && let Some(dir) = ctx.user_data.as_ref() {
            let file = dir.join("session-links.json");
            let path = command["sessionPath"].as_str().map(str::to_owned);
            return super::blocking(move || {
                let mut rows = crate::prefs::store(&file.to_string_lossy())?;
                if let Some(path) = path {
                    rows.retain(|key, row| key == &path && !row.is_null());
                }
                Ok(Some(Value::Object(rows)))
            })
            .await;
        }
        PORT.ask_value("links", ctx, vec![command.clone()]).await
    })
}

/// Stock rows and their live folder facts, before owner history is folded in. Null means the
/// index could not be read, so callers must retain the last known registrations.
pub(crate) fn list_known(ctx: IpcContext) -> Handled {
    PORT.ask_value("listKnown", ctx, Vec::new())
}

pub fn ipc_sessions_list(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().unwrap_or(&Value::Null);
        // A versioned list and the global copy share the same publication with every window.
        if payload["versioned"] != true
            && payload["scope"] == "local"
            && let Some(device) = device(payload)
        {
            let params = peer_scope(ctx, device, "local").await?;
            let rows =
                crate::remote::devices::host_call::request(device, "sessions.list", params, None)
                    .await?;
            let Value::Array(mut rows) = rows else {
                return Err(Fault::new("port_error", "Expected a session list"));
            };
            for row in &mut rows {
                let fields = row
                    .as_object_mut()
                    .ok_or_else(|| Fault::new("port_error", "Expected a session row"))?;
                fields.insert("device".into(), json!(device));
            }
            return Ok(Some(Value::Array(rows)));
        }
        PORT.ask_value("list", ctx, args).await
    })
}

pub fn ipc_sessions_messages(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().unwrap_or(&Value::Null);
        let path = payload["sessionPath"]
            .as_str()
            .ok_or_else(|| Fault::new("port_error", "A session path is required."))?;
        if let Some(device) = device(payload) {
            let params = serde_json::json!({"sessionPath": path});
            return Ok(Some(
                crate::remote::devices::host_call::request(
                    device,
                    "sessions.messages",
                    params,
                    None,
                )
                .await?,
            ));
        }
        if crate::wsl_copy::reference::parse_ref(path).is_some() {
            return Err(Fault::new(
                "wsl_session_unavailable",
                "WSL session is not a stock session file",
            ));
        }
        let index = INDEX.relock().clone().unwrap_or_default();
        if path.starts_with("momo-journal:")
            && let (Some(profile), Some(bots)) = (&ctx.user_data, index.bots)
        {
            let input =
                serde_json::from_value(json!({"profile":profile,"bots":bots,"sessionRef":path}))
                    .map_err(Fault::invalid_params)?;
            let messages = super::blocking(move || super::catalog::history(input)).await?;
            return Ok(Some(Value::Array(messages)));
        }
        if let Some(root) = index.sessions_root
            && std::path::Path::new(path).is_absolute()
            && let Some((host, events)) = crate::stock::desktop()
        {
            // The stock reader checks real paths (including dangling links) against the bound
            // index root before opening the file. Never take the root from a page argument.
            let messages = crate::stock::request_in_process(
                &events,
                host,
                "sessions.messages",
                &json!({"sessionsRoot":root,"sessionPath":path}),
                Duration::from_secs(30),
            )
            .await
            .map_err(|fault| {
                if fault.message == "Invalid session path" {
                    Fault::new("invalid_session_path", fault.message)
                } else if fault.code.starts_with("stock_") {
                    Fault::new("port_error", fault.message)
                } else {
                    fault
                }
            })?;
            return Ok(Some(if messages.is_array() {
                messages
            } else {
                json!([])
            }));
        }
        PORT.ask_value("messages", ctx, args).await
    })
}

pub fn ipc_sessions_move(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        session_path(&args)?;
        let payload = &args[0];
        if !payload["cwd"].as_str().is_some_and(|cwd| {
            device(payload).is_some() || momo_base::fs::path::is_absolute(cfg!(windows), cwd)
        }) {
            return Err(Fault::new("not_absolute_path", "Not an absolute path"));
        }
        PORT.ask_value("move", ctx, args).await
    })
}

pub fn ipc_sessions_pull_request(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().unwrap_or(&Value::Null);
        let Some(device) = device(payload) else {
            return PORT.ask_value("pullRequest", ctx, args).await;
        };
        let (Some(root), Some(branch)) = (payload["root"].as_str(), payload["branch"].as_str())
        else {
            return Err(Fault::new("invalid_params", "Invalid checkout or branch"));
        };
        if !absolute(root)
            || !valid_path(root)
            || !(1..=255).contains(&branch.encode_utf16().count())
        {
            return Err(Fault::new("invalid_params", "Invalid checkout or branch"));
        }
        crate::remote::devices::host_call::request(
            device,
            "sessions.pullRequest",
            json!({"root":root,"branch":branch}),
            None,
        )
        .await
        .map(Some)
    })
}

pub fn ipc_sessions_rename(ctx: IpcContext, args: Vec<Value>) -> Handled {
    mutate("rename", ctx, args)
}

pub fn ipc_sessions_search(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().unwrap_or(&Value::Null);
        let Some(device) = device(payload) else {
            return PORT.ask_value("search", ctx, args).await;
        };
        let scope = if payload["scope"] == "local" {
            "local"
        } else {
            "global"
        };
        let mut params = peer_scope(ctx, device, scope).await?;
        params["query"] = json!(payload["query"].as_str().unwrap_or_default());
        let hits =
            crate::remote::devices::host_call::request(device, "sessions.search", params, None)
                .await?;
        // Older hosts return bare paths. Keep newer hosts' excerpts.
        let hits = hits
            .as_array()
            .ok_or_else(|| Fault::new("port_error", "Expected session search results"))?
            .iter()
            .map(|hit| match hit.as_str() {
                Some(path) => json!({"path": path}),
                None => hit.clone(),
            })
            .collect();
        Ok(Some(Value::Array(hits)))
    })
}

pub fn ipc_sessions_stop(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let path = session_path(&args)?;
        if let Some(device) = device(&args[0]) {
            crate::remote::devices::host_call::request(
                device,
                "sessions.stop",
                serde_json::json!({"sessionPath": path}),
                Some(90_000),
            )
            .await?;
            return Ok(None);
        }
        PORT.ask_void("stop", ctx, args).await
    })
}

pub fn ipc_sessions_summaries(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("summaries", ctx, args)
}

pub fn ipc_sessions_targets(_: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.into_iter().next().unwrap_or(Value::Null);
        Ok(Some(
            targets(
                serde_json::from_value(payload.clone()).map_err(Fault::invalid_params)?,
                device(&payload),
                Scope::detached(),
            )
            .await?,
        ))
    })
}

#[derive(Deserialize, Serialize)]
struct Targets {
    sessions: Vec<SessionFolder>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionFolder {
    session_path: String,
    cwd: String,
}

#[derive(Deserialize, Serialize)]
struct Artwork {
    roots: Vec<String>,
}

// The page and the link use the same limits (shared/session-target.ts, session-targets.ts).
fn valid_path(path: &str) -> bool {
    path.encode_utf16().take(4097).count() <= 4096
}

fn absolute(path: &str) -> bool {
    momo_base::fs::path::is_absolute(cfg!(windows), path)
}

async fn git_runner() -> Result<momo_base::run::Runner, Fault> {
    momo_base::git::project::default_git_runner()
        .await
        .ok_or_else(|| Fault::new("port_error", "git is not installed or not on PATH"))
}

async fn artwork(input: Artwork, device: Option<&str>, scope: Scope) -> Result<Value, Fault> {
    if input.roots.len() > 24 || input.roots.iter().any(|p| p.is_empty() || !valid_path(p)) {
        return Err(Fault::new(
            "invalid_params",
            "Invalid session artwork roots",
        ));
    }
    if let Some(device) = device {
        return crate::remote::devices::host_call::request(
            device,
            "sessions.artwork",
            json!(input),
            None,
        )
        .await;
    }
    let mut result = Map::new();
    let mut roots = Vec::new();
    for root in input.roots {
        result.insert(root.clone(), Value::Null);
        if absolute(&root) {
            roots.push(root);
        }
    }
    if !roots.is_empty() {
        let found = repo_images::shared()
            .artwork(roots, git_runner().await?, scope)
            .await?;
        if let Value::Object(images) = json!(found) {
            result.extend(images);
        }
    }
    Ok(Value::Object(result))
}

async fn targets(input: Targets, device: Option<&str>, scope: Scope) -> Result<Value, Fault> {
    if input.sessions.len() > 24
        || input.sessions.iter().any(|s| {
            s.session_path.is_empty() || !valid_path(&s.session_path) || !valid_path(&s.cwd)
        })
    {
        return Err(Fault::new(
            "invalid_params",
            "Invalid session target folders",
        ));
    }
    if let Some(device) = device {
        return crate::remote::devices::host_call::request(
            device,
            "sessions.targets",
            json!(input),
            None,
        )
        .await;
    }
    let mut result = Map::new();
    let mut queries = Vec::new();
    for row in input.sessions {
        result.insert(row.session_path.clone(), Value::Null);
        if absolute(&row.cwd) {
            let journal = (absolute(&row.session_path) && row.session_path.ends_with(".jsonl"))
                .then_some(&row.session_path);
            queries.push(
                serde_json::from_value(
                    json!({"key":row.session_path, "path":row.cwd, "session":journal}),
                )
                .map_err(Fault::internal)?,
            );
        }
    }
    if !queries.is_empty() {
        let found = repo_images::shared()
            .batch(queries, git_runner().await?, scope)
            .await?;
        if let Value::Object(rows) = json!(found) {
            for (key, row) in rows.into_iter().filter(|(_, row)| !row.is_null()) {
                let repo = &row["repository"];
                let mut target =
                    json!({"path":row["path"], "head":repo["head"], "repository":Value::Null});
                if !repo.is_null() {
                    target["repository"] = json!({"root":repo["root"], "name":row["project"]});
                    if let Some(owner) = repo["owner"].as_str().filter(|s| !s.is_empty()) {
                        target["repository"]["owner"] = json!(owner);
                    }
                }
                if let Some(image) = row.get("image") {
                    target["artwork"] = image.clone();
                }
                result.insert(key, target);
            }
        }
    }
    Ok(Value::Object(result))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;
    use crate::ports::{Port, apply_answer};
    use crate::server::Events;

    fn ctx() -> IpcContext {
        IpcContext {
            caller: Caller {
                key: "w3".into(),
                window: Some(3),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[tokio::test]
    async fn session_row_queries_return_empty_slots_and_admit_before_forwarding() {
        let rows = json!({"sessions":[{"sessionPath":"tab:a","cwd":"relative"}]});
        assert_eq!(
            ipc_sessions_targets(ctx(), vec![rows.clone()])
                .await
                .unwrap(),
            Some(json!({"tab:a":null}))
        );
        assert_eq!(
            ipc_sessions_artwork(ctx(), vec![json!({"roots":["relative"]})])
                .await
                .unwrap(),
            Some(json!({"relative":null}))
        );
        let mut remote = rows;
        remote["device"] = json!("missing");
        assert_eq!(
            ipc_sessions_targets(ctx(), vec![remote])
                .await
                .unwrap_err()
                .code,
            "remote_unknown_device"
        );
        assert_eq!(
            ipc_sessions_artwork(
                ctx(),
                vec![json!({"roots":vec!["x";25], "device":"missing"})]
            )
            .await
            .unwrap_err()
            .code,
            "invalid_params"
        );
        assert_eq!(
            ipc_sessions_targets(
                ctx(),
                vec![json!({"sessions":[{"sessionPath":"","cwd":"x"}], "device":"missing"})]
            )
            .await
            .unwrap_err()
            .code,
            "invalid_params"
        );
        assert_eq!(
            ipc_sessions_search(ctx(), vec![json!({"query":"text", "device":"missing"})])
                .await
                .unwrap_err()
                .code,
            "remote_unknown_device"
        );
    }

    #[tokio::test]
    async fn rejects_invalid_mutations_and_routes_peer_messages_without_main() {
        for route in [
            ipc_sessions_stop,
            ipc_sessions_delete,
            ipc_sessions_rename,
            ipc_sessions_move,
        ] {
            for path in [json!(null), json!("../other"), json!("momo-wsl:opaque")] {
                let fault = route(ctx(), vec![json!({"sessionPath": path})])
                    .await
                    .unwrap_err();
                assert_eq!(fault.code, "invalid_session_path");
            }
        }
        let moved = ipc_sessions_move(
            ctx(),
            vec![json!({"sessionPath":"native-1","cwd":"relative"})],
        );
        assert_eq!(moved.await.unwrap_err().code, "not_absolute_path");
        for path in [
            "momo-wsl:0123456789abcdef0123456789abcdef",
            "MOMO-WSL:../bad.jsonl",
        ] {
            let messages = ipc_sessions_messages(ctx(), vec![json!({"sessionPath":path})]);
            assert_eq!(messages.await.unwrap_err().code, "wsl_session_unavailable");
        }
        let messages = ipc_sessions_messages(ctx(), vec![json!({"device": "missing"})]);
        assert_eq!(
            messages.await.unwrap_err().message,
            "A session path is required."
        );
        let messages = ipc_sessions_messages(
            ctx(),
            vec![json!({"device": "missing", "sessionPath":"/s/a.jsonl"})],
        );
        assert_eq!(messages.await.unwrap_err().code, "remote_unknown_device");
    }

    #[tokio::test]
    async fn local_link_reads_keep_literal_session_keys_and_check_commands_before_routing() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = ctx();
        ctx.user_data = Some(dir.path().into());
        let rows = json!({"/a.b/c.jsonl":[{"url":"https://example.org","kind":"url"}],"/other":[]});
        crate::prefs::replace(
            &dir.path().join("session-links.json").to_string_lossy(),
            rows.as_object().unwrap().clone(),
        )
        .unwrap();
        let read = |command| ipc_sessions_links(ctx.clone(), vec![json!({"command":command})]);
        assert_eq!(
            read(json!({"type":"session_links"})).await.unwrap(),
            Some(rows.clone())
        );
        assert_eq!(
            read(json!({"type":"session_links","sessionPath":"/a.b/c.jsonl"}))
                .await
                .unwrap(),
            Some(json!({"/a.b/c.jsonl":rows["/a.b/c.jsonl"]}))
        );
        assert_eq!(
            read(json!({"type":"session_links","sessionPath":"missing"}))
                .await
                .unwrap(),
            Some(json!({}))
        );
        for command in [
            json!({"type":"session_links","all":true}),
            json!({"type":"session_link_add","url":"x"}),
            json!({"type":"other"}),
        ] {
            assert_eq!(read(command).await.unwrap_err().code, "invalid_params");
        }
    }

    #[tokio::test]
    async fn forwards_sessions_and_window_open_channels_over_port() {
        let _guard = crate::TEST_LOCK.lock().await;
        PORT.replace(None);

        assert_eq!(
            ipc_sessions_list(ctx(), vec![]).await.err().unwrap().code,
            "sessions_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_107, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        assert!(!hosted_holds(ctx(), "tab:a").await.unwrap());
        for (path, expected) in [("/peer", true), ("/owner", false), ("/missing", false)] {
            let held = tokio::spawn(hosted_holds(ctx(), path));
            let frame = frames.recv().await.unwrap();
            let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(parsed["data"]["method"], "summaries");
            let summary = json!({"sessions":[{"sessionPath":"/peer","openFor":"device","status":"ready"},
                                            {"sessionPath":"/owner","status":"ready"}]});
            apply_answer(
                &port,
                parsed["data"]["ask"].as_u64().unwrap(),
                Ok(&summary.to_string()),
            );
            assert_eq!(held.await.unwrap().unwrap(), expected);
        }

        let list = tokio::spawn(ipc_sessions_list(ctx(), vec![json!({"scope": "global"})]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "list");
        assert_eq!(parsed["data"]["args"]["caller"]["window"], 3);
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("[]"));
        assert_eq!(list.await.unwrap().unwrap(), Some(json!([])));

        for (method, call) in [
            (
                "stop",
                tokio::spawn(ipc_sessions_stop(
                    ctx(),
                    vec![json!({"sessionPath": "/s/a.jsonl"})],
                )),
            ),
            (
                "delete",
                tokio::spawn(ipc_sessions_delete(
                    ctx(),
                    vec![json!({"sessionPath": "/s/a.jsonl"})],
                )),
            ),
            (
                "rename",
                tokio::spawn(ipc_sessions_rename(
                    ctx(),
                    vec![json!({"sessionPath": "/s/a.jsonl", "name": "New"})],
                )),
            ),
        ] {
            let frame = frames.recv().await.unwrap();
            let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(parsed["data"]["method"], method);
            apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
            assert_eq!(call.await.unwrap().unwrap(), None);
        }

        let moved = tokio::spawn(ipc_sessions_move(
            ctx(),
            vec![json!({"sessionPath": "/s/a.jsonl", "cwd": "/repo"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "move");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#""/s/b.jsonl""#),
        );
        assert_eq!(moved.await.unwrap().unwrap(), Some(json!("/s/b.jsonl")));

        let board = tokio::spawn(ipc_board_open_window(ctx(), vec![]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "openBoardWindow");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("true"));
        assert_eq!(board.await.unwrap().unwrap(), Some(json!(true)));

        let new_win = tokio::spawn(ipc_session_open_new_window(
            ctx(),
            vec![json!({"sessionPath": "/s/b.jsonl"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "openNewWindow");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("true"));
        assert_eq!(new_win.await.unwrap().unwrap(), Some(json!(true)));

        let search = tokio::spawn(ipc_sessions_search(
            ctx(),
            vec![json!({"scope": "global", "query": "hello"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "search");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("[]"));
        assert_eq!(search.await.unwrap().unwrap(), Some(json!([])));

        PORT.replace(None);
    }
}
