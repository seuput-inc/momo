//! The state and history the composer hydrates before the first message.
//! One spawn answers the stock reads and its bridge supplies optional extras.
use crate::server::Fault;
use crate::sidecar::{LocalCommand, LocalLane, bridge::Bridge};
use serde_json::{Value, json};
use std::time::Duration;

pub(super) fn state_read(command: &Value) -> bool {
    command["type"] == "get_state"
        && command.as_object().is_some_and(|fields| {
            fields
                .keys()
                .all(|k| matches!(k.as_str(), "id" | "type" | "brief"))
        })
}

async fn extra(bridge: Option<&Bridge>, method: &str) -> Value {
    let Some(bridge) = bridge.filter(|b| b.connected()) else {
        return Value::Null;
    };
    bridge
        .request(method, None, Some(Duration::from_secs(2)))
        .await
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(raw.get()).ok())
        .unwrap_or_default()
}

pub(super) async fn read(
    win: i64,
    tab: String,
    lane: LocalLane,
    command: &Value,
    timeout: Duration,
) -> Result<Option<Value>, Fault> {
    let spawn = lane.local_spawn().await;
    let read = lane.command_for_spawn(LocalCommand::stock_state(), timeout, spawn);
    let mut response = if spawn.is_some() {
        let target = lane.turn_target().await?;
        let bridge = target.bridge.as_ref();
        let (state, levels, extras, choice, drift) = tokio::join!(
            read,
            lane.command_for_spawn(LocalCommand::thinking_levels(), timeout, spawn),
            extra(bridge, "composer.state"),
            extra(bridge, "model_choice"),
            extra(bridge, "todoDrift.state")
        );
        let Some(mut state) = state? else {
            return Ok(None);
        };
        if state["success"] == true {
            let levels = levels.ok().flatten().unwrap_or_default();
            enrich(
                &mut state["data"],
                &levels["data"]["levels"],
                extras,
                choice,
                drift,
            );
        }
        state
    } else {
        // Adapter backends return their own assembled state, including model
        // capabilities. A guest with no native state reader declines the read.
        let Some(state) = read.await? else {
            return Ok(None);
        };
        state
    };
    if response["success"] == true && response["data"].is_object() {
        let state = &mut response["data"];
        if command["brief"] == true
            && let Some(fields) = state.as_object_mut()
        {
            fields.remove("systemPrompt");
            fields.remove("dumpTools");
        }
        let cwd = state["cwd"].as_str().map(canonical);
        let file = state["sessionFile"].as_str().map(str::to_owned);
        let (cwd, chat) = crate::pool::page_state(win, tab, lane, cwd, file).await?;
        if let Some(cwd) = cwd {
            state["cwd"] = json!(cwd);
        }
        if chat {
            state["kind"] = json!("chat");
        }
    }
    if let Some(id) = command.get("id") {
        response["id"] = id.clone();
    } else if let Some(fields) = response.as_object_mut() {
        fields.remove("id");
    }
    Ok(Some(response))
}

fn canonical(cwd: &str) -> String {
    if !cfg!(windows)
        && let Ok(path) = std::fs::canonicalize(cwd)
    {
        return path.to_string_lossy().into_owned();
    }
    cwd.to_owned()
}

fn enrich(state: &mut Value, levels: &Value, mut extras: Value, mut choice: Value, drift: Value) {
    if !state.is_object() {
        return;
    }
    // Stock's cwd may use a different spelling from the tab's resolved path.
    if let Some(fields) = state.as_object_mut() {
        fields.remove("cwd");
    }
    for key in ["cwd", "claudeApiRoute", "agentsPausedAt"] {
        if let Some(value) = extras.get_mut(key) {
            state[key] = value.take();
        }
    }
    for key in [
        "autoRetryEnabled",
        "prewalkArmed",
        "agentsPaused",
        "fastModeSupported",
        "ultrafastSupported",
        "ultrafastEnabled",
    ] {
        state[key] = json!(extras[key].as_bool().unwrap_or(key == "autoRetryEnabled"));
    }
    let configured = [
        &extras["thinkingConfigured"],
        &state["configuredThinkingLevel"],
        &state["thinkingLevel"],
    ]
    .into_iter()
    .find(|level| !level.is_null())
    .cloned();
    if let Some(level) = configured {
        state["thinkingConfigured"] = level;
    }
    state["availableThinkingLevels"] = Value::Array(
        levels
            .as_array()
            .into_iter()
            .flatten()
            .filter(|l| l.as_str().is_some_and(|s| s != "off"))
            .cloned()
            .collect(),
    );
    if choice["chosen"].is_object() {
        state["chosenModel"] = choice["chosen"].take();
    }
    if drift.is_object() {
        state["todoDrift"] = drift;
    }
}

pub(super) fn localize(response: &mut Value, own: &str) {
    let Some(messages) = response
        .get_mut("data")
        .and_then(|data| data.get_mut("messages"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    let host = std::cell::OnceCell::new();
    for message in messages.iter_mut().filter_map(Value::as_object_mut) {
        let Some(Value::String(from)) = message.remove("promptFromId") else {
            continue;
        };
        if from == own {
            message.remove("promptFrom");
        } else if from == "host" {
            let name = host.get_or_init(|| {
                crate::remote::devices::naming::sole()
                    .map(|d| d.name())
                    .unwrap_or_else(|_| "Host".to_owned())
            });
            message.insert("promptFrom".into(), json!(name));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn composer_extras_and_thinking_efforts_are_optional() {
        let mut state = json!({"thinkingLevel":"high","configuredThinkingLevel":"auto"});
        enrich(
            &mut state,
            &json!(["off", "low", "high"]),
            json!({"agentsPaused":true}),
            json!({"chosen":{"id":"chosen"}}),
            Value::Null,
        );
        assert_eq!(
            state,
            json!({"thinkingLevel":"high","configuredThinkingLevel":"auto","thinkingConfigured":"auto","availableThinkingLevels":["low","high"],"agentsPaused":true,"autoRetryEnabled":true,"prewalkArmed":false,"fastModeSupported":false,"ultrafastSupported":false,"ultrafastEnabled":false,"chosenModel":{"id":"chosen"}})
        );
    }

    #[test]
    fn transcript_origin_is_relative_to_the_viewer() {
        let mut page = json!({"data":{"messages":[{"promptFromId":"one","promptFrom":"This phone"},{"promptFromId":"two","promptFrom":"Other phone"},{"role":"assistant"}]}});
        localize(&mut page, "one");
        assert_eq!(
            page["data"]["messages"],
            json!([{},{"promptFrom":"Other phone"},{"role":"assistant"}])
        );
    }
}
