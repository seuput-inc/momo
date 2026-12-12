//! Authorize, choose the destination, request a redacted archive on its owning tab, and release
//! that exact tab's archive after publishing (or on any failure). The port never selects local files.
use super::{BUNDLE_PORT, Params, REPORT, publish};
use crate::ipc::{IpcContext, shell_request};
use crate::pool::{self, CommandTarget};
use crate::remote::devices::tab::RemoteTab;
use crate::server::Fault;
use crate::sidecar::LocalLane;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

fn failure(code: &str, message: &str) -> Value {
    json!({"ok": false, "code": code, "error": message})
}

fn valid(req: &Value) -> bool {
    let string = |field: &str, min, max| {
        req.get(field).is_none_or(|value| {
            value
                .as_str()
                .is_some_and(|s| (min..=max).contains(&s.encode_utf16().count()))
        })
    };
    req["anonymized"].is_boolean()
        && (req.get("tabId").is_some() || req.get("sessionPath").is_some())
        && string("tabId", 1, 256)
        && string("sessionPath", 1, 4096)
        && string("device", 1, 256)
        && string("title", 0, 1000)
        && req.get("forAgent").is_none_or(|v| *v == true)
        && req
            .get("destination")
            .is_none_or(|v| match v["kind"].as_str() {
                Some("downloads" | "dialog") => true,
                Some("path") => v["path"]
                    .as_str()
                    .is_some_and(|s| (1..=4096).contains(&s.encode_utf16().count())),
                _ => false,
            })
}

/// Uses the preference owner's accepted state, including writes that have not flushed yet.
async fn hidden(ctx: &IpcContext, req: &Value) -> Result<bool, Fault> {
    if req["forAgent"] != true || req.get("device").is_some() {
        return Ok(false);
    }
    let Some(session) = req["sessionPath"].as_str() else {
        return Ok(false);
    };
    let file = ctx
        .user_data
        .as_ref()
        .ok_or_else(|| Fault::new("no_profile", "The profile is unavailable"))?
        .join("prefs.json");
    let sidebar =
        tokio::task::spawn_blocking(move || crate::prefs::get(&file.to_string_lossy(), "sidebar"))
            .await
            .map_err(Fault::internal)??;
    Ok(sidebar
        .as_ref()
        .and_then(|v| v["agentHidden"].as_array())
        .is_some_and(|items| items.iter().any(|p| p.as_str() == Some(session))))
}

pub(super) async fn run(ctx: IpcContext, args: Vec<Value>) -> Result<Option<Value>, Fault> {
    let req = args.into_iter().next().unwrap_or(Value::Null);
    if !valid(&req) {
        return Err(Fault::new(
            "invalid_content",
            "[invalid_content] Invalid diagnostic bundle request",
        ));
    }
    if hidden(&ctx, &req).await? {
        return Ok(Some(failure(
            "session_hidden",
            "The user hid that session from agents.",
        )));
    }
    let Some(source) = source(&ctx, &req).await? else {
        return Ok(Some(if req.get("tabId").is_some() {
            failure("unknown_tab", "That tab is not open")
        } else {
            failure("session_not_open", "That session is not open in a tab")
        }));
    };
    let outcome = export(&ctx, &req, &source).await;
    if let Source::Mirror { id, .. } = source {
        let _ = BUNDLE_PORT.ask_void("release", ctx, vec![id.into()]).await;
    }
    Ok(Some(outcome.unwrap_or_else(|fault| {
        if matches!(
            fault.code.as_ref(),
            "no_window" | "not_absolute_path" | "remote_protocol"
        ) {
            failure(fault.code.as_ref(), &fault.message)
        } else {
            json!({"ok": false, "error": fault.message})
        }
    })))
}

enum Source {
    Local(LocalLane),
    Peer { window: i64, tab: Arc<RemoteTab> },
    Mirror { id: u64, remote: bool },
}

// Resolve the same owner as poolTabFor. Never re-resolve a tab ID after the save dialog.
async fn source(ctx: &IpcContext, req: &Value) -> Result<Option<Source>, Fault> {
    let owner;
    let (window, tab) = if let Some(tab) = req["tabId"].as_str() {
        (ctx.caller.window, Some(tab))
    } else {
        owner = pool::ipc_session_owner(
            None,
            req["sessionPath"].as_str().unwrap_or_default().into(),
            req["device"].as_str().map(str::to_owned),
        )
        .await?;
        (owner["winId"].as_i64(), owner["tabId"].as_str())
    };
    if let (Some(window), Some(tab)) = (window, tab) {
        match pool::ipc_command_target(None, window, Some(tab.into())).await? {
            Some(CommandTarget::Local(_, lane)) if lane.local_spawn().await.is_some() => {
                return Ok(Some(Source::Local(lane)));
            }
            Some(CommandTarget::Peer(tab)) => return Ok(Some(Source::Peer { window, tab })),
            _ => {}
        }
    }
    // Only a hosted launch has a mirror for a tab that lacks a ready native command target.
    if BUNDLE_PORT.is_connected() {
        let opened = BUNDLE_PORT
            .ask_value("openTab", ctx.clone(), vec![req.clone()])
            .await?
            .unwrap_or(Value::Null);
        return Ok(opened["id"].as_u64().map(|id| Source::Mirror {
            id,
            remote: opened["remote"] == true,
        }));
    }
    Ok(None)
}

async fn destination(ctx: &IpcContext, req: &Value) -> Result<Option<String>, Fault> {
    if let Some(path) = req["destination"]["path"]
        .as_str()
        .filter(|_| req["destination"]["kind"] == "path")
    {
        if !crate::fs::path::is_absolute(cfg!(windows), path) {
            return Err(Fault::new(
                "not_absolute_path",
                "The bundle's path must be absolute",
            ));
        }
        let file = if path.to_ascii_lowercase().ends_with(".zip") {
            path.to_owned()
        } else {
            format!("{path}.zip")
        };
        return Ok(Some(crate::fs::path::host_join(&[&file])));
    }
    let dialog = req["destination"]["kind"] != "downloads";
    let wc = ctx.caller.window.filter(|wc| {
        *wc > 0 && ctx.caller.conn_id.is_none() && ctx.caller.native_window != Some(false)
    });
    if dialog && wc.is_none() {
        return Err(Fault::new(
            "no_window",
            "No window to show the save dialog in",
        ));
    }
    let (y, m, d) = momo_base::sys::local_day((momo_base::clock::wall_ms() / 1000) as i64)
        .ok_or_else(|| Fault::internal("The local date is unavailable"))?;
    shell_request(
        "diagnosticBundle.destination",
        &json!({
            "title": req["title"].as_str().unwrap_or_default(), "localDate":[y, m, d],
            "anonymized":req["anonymized"], "dialog":dialog, "wc":wc
        }),
    )
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Archive {
    path: String,
    files: Vec<String>,
    subagent_count: u64,
    anonymized: bool,
    redacted: bool,
    #[serde(default)]
    dropped: Vec<String>,
    subagent_error: Option<String>,
}

async fn export(ctx: &IpcContext, req: &Value, source: &Source) -> Result<Value, Fault> {
    let Some(file) = destination(ctx, req).await? else {
        return Ok(json!({"ok":false, "cancelled":true}));
    };
    // The receipt remains private until publish returns. The bridge may never substitute a path
    // or change the anonymization choice, just as in the hosted dump_session_archive command.
    let grant;
    let dump = match source {
        Source::Local(lane) => {
            grant = crate::archive::Temporary::reserve().await?;
            let raw = lane
                .bridge(
                    "session_dump_redacted",
                    &json!({"output":grant.path(), "anonymized":req["anonymized"]}),
                    Duration::from_secs(120),
                )
                .await?;
            let archive = raw
                .map(|r| serde_json::from_str::<Value>(r.get()))
                .transpose()
                .map_err(Fault::internal)?
                .unwrap_or(Value::Null);
            if archive.is_null() {
                return Ok(failure("no_messages", "No messages to dump yet."));
            }
            if archive["path"] != grant.path() || archive["anonymized"] != req["anonymized"] {
                return Ok(failure(
                    "remote_protocol",
                    "Unexpected redacted archive response",
                ));
            }
            json!({"archive":archive})
        }
        Source::Peer { tab, .. } => {
            let answer = tab
                .command(
                    json!({"type":"dump_session_archive", "anonymized":req["anonymized"]}),
                    Some(120_000.0),
                )
                .await
                .map_err(|e| Fault::new(e.code, e.message))?;
            if answer["success"] != true {
                return Ok(failure(
                    answer["code"].as_str().unwrap_or("remote"),
                    answer["error"]
                        .as_str()
                        .unwrap_or("The host could not create a diagnostic bundle"),
                ));
            }
            json!({"archive":answer["data"]})
        }
        Source::Mirror { id, .. } => BUNDLE_PORT
            .ask_value(
                "dump",
                ctx.clone(),
                vec![(*id).into(), req["anonymized"].clone()],
            )
            .await?
            .unwrap_or(Value::Null),
    };
    let result = publish_dump(ctx, req, source, file, &dump).await;
    // Even a rejected or unreadable dump belongs to the peer that produced it.
    if let Source::Peer { tab, .. } = source
        && let Some(path) = dump["archive"]["path"].as_str().filter(|s| !s.is_empty())
    {
        let _ = tab
            .command(json!({"type":"discard_session_archive","path":path}), None)
            .await;
    }
    result
}

async fn publish_dump(
    ctx: &IpcContext,
    req: &Value,
    source: &Source,
    file: String,
    dump: &Value,
) -> Result<Value, Fault> {
    if let Some(error) = dump["error"].as_str() {
        let mut result = json!({"ok":false, "error":error});
        if let Some(code) = dump.get("code") {
            result["code"] = code.clone();
        }
        return Ok(result);
    }
    let protocol = || {
        failure(
            "remote_protocol",
            "The omp answered the dump in a form this app does not know",
        )
    };
    let Ok(mut archive) = Archive::deserialize(&dump["archive"]) else {
        return Ok(protocol());
    };
    if !archive.redacted
        || archive.anonymized != req["anonymized"]
        || archive.path.is_empty()
        || archive.subagent_count > (1_u64 << 53) - 1
        || dump["archive"]
            .get("subagentError")
            .is_some_and(|s| !s.is_string())
    {
        return Ok(protocol());
    }
    let remote = match source {
        Source::Peer { window, tab } => {
            // A session path may resolve to a different window. The filesystem transfer checks
            // the tab and device in that window before asking the host for bounded bytes.
            let mut owner = ctx.clone();
            owner.caller.window = Some(*window);
            Some(
                crate::ipc::fs::read_peer(
                    &owner,
                    &tab.device(),
                    tab.rtab(),
                    crate::fs::workspace::Read::Binary,
                    json!({"path":archive.path}),
                    failure("unknown_tab", "That tab is not open"),
                )
                .await?,
            )
        }
        Source::Mirror { id, remote: true } => Some(
            BUNDLE_PORT
                .ask_value_bin(
                    "readHost",
                    ctx.clone(),
                    vec![(*id).into(), json!(archive.path)],
                    None,
                )
                .await?,
        ),
        _ => None,
    };
    let bin = if let Some((read, bytes)) = remote {
        let read = read.unwrap_or(Value::Null);
        if read["ok"] != true {
            let mut result = json!({"ok":false, "error":read["error"].as_str().unwrap_or("The host's archive could not be read")});
            if let Some(code) = read.get("code") {
                result["code"] = code.clone();
            }
            return Ok(result);
        }
        if read["truncated"] == true {
            return Ok(failure(
                "file_too_large",
                "The host's archive was truncated",
            ));
        }
        Some(
            bytes.ok_or_else(|| {
                Fault::new("remote_protocol", "The host's archive bytes are missing")
            })?,
        )
    } else {
        None
    };
    let diagnostics = crate::diagnostics::build(ctx.clone(), vec![])
        .await?
        .and_then(|v| v.as_str().map(str::to_owned))
        .ok_or_else(|| Fault::internal("Diagnostics report is missing"))?;
    let params = Params {
        file: file.into(),
        unique: req["destination"]["kind"] == "downloads",
        source: bin.is_none().then(|| archive.path.into()),
        diagnostics,
    };
    let file = publish(params, bin).await?;
    archive.files.push(REPORT.into());
    let mut result = json!({"ok":true, "path":file, "files":archive.files, "subagentCount":archive.subagent_count, "anonymized":archive.anonymized});
    if !archive.dropped.is_empty() {
        result["dropped"] = json!(archive.dropped);
    }
    if let Some(error) = archive.subagent_error.filter(|s| !s.is_empty()) {
        result["subagentError"] = json!(error);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::devices::{
        client::LinkState,
        tab::{LinkError, Out, Sink, TabLink, TabOptions},
    };
    use crate::sidecar;
    use std::sync::Mutex;

    struct Peer(Mutex<Vec<Value>>);

    impl Sink for Peer {
        fn emit(&self, _: Out) {}
    }

    impl TabLink for Peer {
        fn device(&self) -> String {
            "other".into()
        }
        fn state(&self) -> LinkState {
            LinkState::Online
        }
        fn request(
            &self,
            method: &str,
            params: Value,
            _: Option<u64>,
        ) -> futures_util::future::BoxFuture<'static, Result<Value, LinkError>> {
            let reply = match method {
                "tab.open" => json!({"cwd":"/other","kind":"agent","attached":true}),
                "tab.shown" => Value::Null,
                "tab.command" => {
                    self.0.lock().unwrap().push(params["command"].clone());
                    json!({"success":true,"data":{"path":"/tmp/old.zip","files":[],"subagentCount":0,
                        "redacted":true,"anonymized":false}})
                }
                _ => panic!("unexpected method {method}"),
            };
            Box::pin(async move { Ok(reply) })
        }
    }

    #[tokio::test]
    async fn a_native_peer_dump_must_match_the_anonymization_and_is_discarded_even_on_refusal() {
        let peer = Arc::new(Peer(Mutex::default()));
        let tab = RemoteTab::new(
            TabOptions {
                rtab: "test-peer".into(),
                cwd: "/other".into(),
                kind: "agent".into(),
                fresh: false,
                worker_route: None,
                backend: None,
                resume_handle: None,
                session_title: None,
                lists_ref: None,
                offline_message: Arc::new(String::new),
                unanswered_message: Arc::new(String::new),
                keep_on_host: Arc::new(|| false),
                max_command_timeout_ms: 120_000,
                known_codes: Arc::default(),
                bytes: None,
                sign_in: None,
            },
            peer.clone(),
            peer.clone(),
        );
        let ctx = IpcContext {
            user_data: None,
            caller: serde_json::from_value(json!({"key":"w1","window":1})).unwrap(),
        };
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("diagnostic.zip");
        let req = json!({"anonymized":true, "destination":{"kind":"path","path":file}});
        let result = export(&ctx, &req, &Source::Peer { window: 1, tab })
            .await
            .unwrap();
        assert_eq!(result["code"], "remote_protocol");
        assert!(!file.exists());
        assert_eq!(
            *peer.0.lock().unwrap(),
            [
                json!({"type":"dump_session_archive","anonymized":true}),
                json!({"type":"discard_session_archive","path":"/tmp/old.zip"}),
            ]
        );
    }

    #[tokio::test]
    async fn local_export_uses_a_private_output_and_reports_an_empty_bridge_dump() {
        let id = "diagnostic-local-empty";
        let (task, mut requests) = sidecar::register_test_bridge_lane(id);
        let lane = sidecar::local_lane(id).unwrap();
        let ctx = IpcContext {
            user_data: None,
            caller: serde_json::from_value(json!({"key":"w1","window":1})).unwrap(),
        };
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("diagnostic.zip");
        let req = json!({"anonymized":true, "destination":{"kind":"path","path":file}});
        let result = export(&ctx, &req, &Source::Local(lane)).await.unwrap();
        let (method, params) = requests.try_recv().unwrap();
        sidecar::unregister_test_lane(id);
        task.abort();
        assert_eq!(method, "session_dump_redacted");
        assert_eq!(params["anonymized"], true);
        assert_ne!(params["output"], req["destination"]["path"]);
        assert_eq!(result["code"], "no_messages");
        assert!(!file.exists());
    }
}
