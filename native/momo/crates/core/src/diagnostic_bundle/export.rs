//! Authorize, choose the destination, request a redacted archive on its owning tab, and release
//! that exact tab's archive after publishing (or on any failure). The port never selects local files.
use super::{BUNDLE_PORT, Params, REPORT, publish};
use crate::ipc::{IpcContext, shell_request};
use crate::server::Fault;
use serde::Deserialize;
use serde_json::{Value, json};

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
    let opened = BUNDLE_PORT
        .ask_value("openTab", ctx.clone(), vec![req.clone()])
        .await?
        .unwrap_or(Value::Null);
    let Some(id) = opened["id"].as_u64() else {
        return Ok(Some(if req.get("tabId").is_some() {
            failure("unknown_tab", "That tab is not open")
        } else {
            failure("session_not_open", "That session is not open in a tab")
        }));
    };
    let outcome = export(&ctx, &req, id, opened["remote"] == true).await;
    let _ = BUNDLE_PORT.ask_void("release", ctx, vec![id.into()]).await;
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

async fn export(ctx: &IpcContext, req: &Value, id: u64, remote: bool) -> Result<Value, Fault> {
    let Some(file) = destination(ctx, req).await? else {
        return Ok(json!({"ok":false, "cancelled":true}));
    };
    let dump = BUNDLE_PORT
        .ask_value(
            "dump",
            ctx.clone(),
            vec![id.into(), req["anonymized"].clone()],
        )
        .await?
        .unwrap_or(Value::Null);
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
        || archive.path.is_empty()
        || archive.subagent_count > (1_u64 << 53) - 1
        || dump["archive"]
            .get("subagentError")
            .is_some_and(|s| !s.is_string())
    {
        return Ok(protocol());
    }
    let bin = if remote {
        let (read, bytes) = BUNDLE_PORT
            .ask_value_bin(
                "readHost",
                ctx.clone(),
                vec![id.into(), json!(archive.path)],
                None,
            )
            .await?;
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
        source: (!remote).then(|| archive.path.into()),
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
