//! Stock owns the session file and tree. Decide which stock, bridge or stored-file action a
//! GUI session command needs; its host supplies those capabilities bound to the original spawn.
use super::transcript;
use crate::{
    agentctl::service::js,
    ports::Port,
    server::{Fault, Registry, Reply},
    wsl_copy::reference,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    port: u64,
    command: Value,
    cached: Option<transcript::Cached>,
}

pub(super) fn register(registry: &mut Registry) {
    momo_base::handle!(registry, "sessions.command", |call| async move {
        let req: Request = call.params()?;
        let port = Port::open(&call.events, req.port, ())?;
        let answer = tokio::select! {
            biased;
            () = call.scope.on_cancel() => Err(Fault::cancelled()),
            result = run(req, &port) => result,
        };
        port.close();
        answer
    });
}

fn field<'a>(cmd: &'a Value, key: &str, name: &str) -> Result<&'a str, Fault> {
    cmd[key]
        .as_str()
        .map(js::trim)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Fault::new("session_command", format!("{name} cannot be empty")))
}

async fn run(req: Request, port: &Port<()>) -> Result<Reply, Fault> {
    let c = &req.command;
    // The caller keeps the original result (a tree can be large). Only a stock streaming probe
    // supplies data this coordinator needs to read.
    let bridge = async |method: &str, params: Option<Value>| -> Result<(), Fault> {
        port.ask("bridge", &json!({ "method": method, "params": params }))
            .await
            .map_err(Into::into)
    };
    let stock = async |command: Value| -> Result<(), Fault> {
        port.ask("stock", &command).await.map_err(Into::into)
    };
    let entry = || field(c, "entryId", "Entry id");
    match c["type"].as_str() {
        Some("get_transcript" | "get_transcript_page") => {
            // An injected bridge without a native lane (the standalone stock-client fixture).
            let result = transcript::read(c, req.cached.as_ref(), |params| async move {
                Ok(port.ask_raw("transcript", &params).await?)
            })
            .await?;
            return Reply::json(&result);
        }
        Some("switch_session") => {
            let path = field(c, "sessionPath", "Session path")?;
            let mut cmd = json!({ "type": "switch_session", "sessionPath": path });
            if c["provider"].is_string() && c["modelId"].is_string() {
                cmd["provider"] = c["provider"].clone();
                cmd["modelId"] = c["modelId"].clone();
            }
            stock(cmd).await?
        }
        Some("set_session_name") => {
            let name = field(c, "name", "Session name")?;
            let paths = if let Some(path) = c["sessionPath"].as_str() {
                if reference::parse_ref(path).is_some() {
                    return Err(Fault::new(
                        "session_command",
                        "[wsl_session_unavailable] WSL session is not a stock session file",
                    ));
                }
                // Node owns the cwd (including the drive cwd on Windows) for relative paths.
                Some(
                    port.ask::<(String, Option<String>), _>("paths", &path)
                        .await?,
                )
            } else {
                None
            };
            match paths {
                Some((target, live)) if Some(&target) != live.as_ref() => {
                    port.ask_raw("rename", &json!({ "target": target, "name": name }))
                        .await?;
                }
                _ => {
                    stock(json!({ "type": "set_session_name", "name": name })).await?;
                }
            }
            return Reply::json(&json!({}));
        }
        Some("set_session_pinned") => {
            let session = field(c, "sessionId", "Session id")?;
            let params = json!({ "sessionId": session, "pinned": c["pinned"] == true });
            bridge("sessions.set_pinned", Some(params)).await?
        }
        Some("set_entry_label") => {
            let mut params = json!({ "entryId": entry()? });
            if let Some(label) = c.get("label") {
                params["label"] = label.clone();
            }
            bridge("sessions.set_entry_label", Some(params)).await?;
            return Reply::json(&json!({}));
        }
        Some("get_session_tree") => bridge("sessions.tree", None).await?,
        Some("switch_leaf") => {
            let entry = entry()?;
            if port.ask::<bool, _>("streaming", &()).await? {
                return Err(Fault::new("busy", "Session is busy (streaming)"));
            }
            let mut params = json!({ "entryId": entry, "summarize": c["summarize"] == true });
            if let Some(instructions) = c.get("customInstructions") {
                params["customInstructions"] = instructions.clone();
            }
            bridge("sessions.switch_leaf", Some(params)).await?
        }
        Some("fork_from") => {
            bridge("sessions.fork_from", Some(json!({ "entryId": entry()? }))).await?
        }
        _ => return Err(Fault::invalid_params("Unknown session command")),
    };
    Reply::json(&json!({ "hostResult": true }))
}
