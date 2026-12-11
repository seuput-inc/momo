//! `logs.turnStop {file, context, stop}`: one runtime-log line (source `turn-stop`) for every Stop that reaches an
//! omp: the tab, the session file's name and who asked. A stopped turn is never continued (turn-resume.ts), so when a
//! turn ended by a Stop nobody remembers, this line names the window and control, the paired device, the agent tool or
//! the part of Momo that sent it. No message text.
//!
//! Main (`src/main/turn-stop-log.ts`) sends either a Stop it issued itself, `by` named, or a dispatcher's view of one
//! (`by` left out): where the command came in (`window`, `webDevice`, `peer`, `host`, `channel`) and the command's
//! `origin`. For the latter this module decides who asked.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::runtime::{self, Context};
use crate::server::{Call, Fault, Registry, Reply};

#[derive(Deserialize)]
struct Params {
    file: PathBuf,
    context: Context,
    stop: Stop,
}

/// `StopOrigin` (`src/shared/rpc-types.ts`).
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Origin {
    surface: Option<String>,
    agent_control: Option<String>,
    schedule: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stop {
    command: String,
    tab: String,
    /// The session file; only its name is logged.
    session: Option<String>,
    /// Named by a part of main that stopped the turn itself; left out by a dispatcher.
    by: Option<String>,
    surface: Option<String>,
    window: Option<i64>,
    device: Option<String>,
    caller: Option<String>,
    host: Option<String>,
    channel: Option<String>,
    /// A dispatcher's site: the paired web device whose window asked.
    web_device: Option<String>,
    /// A dispatcher's site on a host: the paired desktop device that sent the command.
    peer: Option<String>,
    origin: Option<Origin>,
}

pub fn register(registry: &mut Registry) {
    registry.add("logs.turnStop", |call| {
        let written = write(&call);
        Box::pin(async move {
            written?;
            Reply::json(&())
        })
    });
}

fn write(call: &Call) -> Result<(), Fault> {
    let Params {
        file,
        context,
        stop,
    } = call.params()?;
    log(&file, &context, stop)
}

/// The runtime log identity supplied once when main opens the desktop pool.
#[derive(Clone, Deserialize)]
pub struct StopLog {
    file: PathBuf,
    context: Context,
}

impl StopLog {
    pub fn record(&self, stop: Value) -> Result<(), Fault> {
        log(
            &self.file,
            &self.context,
            serde_json::from_value(stop).map_err(Fault::invalid_params)?,
        )
    }
}

fn log(file: &Path, context: &Context, stop: Stop) -> Result<(), Fault> {
    runtime::checked(file)?;
    let (by, details) = line(stop);
    let report = json!({"source": "turn-stop", "message": by, "details": details});
    runtime::append(file, &report, context);
    Ok(())
}

/// A string that says something; an empty one is as good as none (main's truthiness).
fn some(text: Option<String>) -> Option<String> {
    text.filter(|text| !text.is_empty())
}

/// Who asked and the line's details.
fn line(stop: Stop) -> (String, Map<String, Value>) {
    let Stop {
        command,
        tab,
        session,
        by,
        surface,
        window,
        device,
        caller,
        host,
        channel,
        web_device,
        peer,
        origin,
    } = stop;
    let (by, surface, window, device, caller, channel) = match some(by) {
        Some(by) => (by, surface, window, device, caller, channel),
        None => {
            let origin = origin.unwrap_or_default();
            let (peer, web_device) = (some(peer), some(web_device));
            let (agent_control, schedule) = (some(origin.agent_control), some(origin.schedule));
            let origin_surface = some(origin.surface);
            // Only host-issued Stops (no IPC channel, no remote peer) may carry a schedule origin.
            let scheduled = peer.is_none() && some(channel.clone()).is_none() && schedule.is_some();
            let by = if peer.is_some() {
                "desktop-device"
            } else if scheduled {
                "schedule"
            } else if agent_control.is_some() {
                "agent-control"
            } else if web_device.is_some() {
                "web-device"
            } else {
                "window"
            };
            let named = origin_surface.is_some() || agent_control.is_some() || scheduled;
            (
                by.to_owned(),
                if scheduled { schedule } else { origin_surface },
                window.filter(|_| peer.is_none() && !scheduled),
                peer.or(web_device).filter(|_| !scheduled),
                agent_control,
                channel.filter(|_| !named),
            )
        }
    };
    let mut details = Map::new();
    details.insert("command".into(), json!(command));
    details.insert("tab".into(), json!(tab));
    details.insert("by".into(), json!(by));
    for (key, value) in [
        ("surface", surface),
        ("device", device),
        ("caller", caller),
        ("host", host),
        ("channel", channel),
    ] {
        if let Some(value) = value {
            details.insert(key.into(), json!(value));
        }
    }
    if let Some(window) = window {
        details.insert("window".into(), json!(window));
    }
    if let Some(session) = some(session) {
        let name = session.rsplit(['/', '\\']).next().unwrap_or(&session);
        details.insert("session".into(), json!(name));
    }
    (by, details)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn logged(stop: Value) -> Value {
        let (by, details) = line(serde_json::from_value(stop).unwrap());
        assert_eq!(details["by"], json!(by));
        Value::Object(details)
    }

    const SESSION: &str = "/Users/me/.omp/agent/sessions/-p/2026_one.jsonl";

    #[test]
    fn a_windows_stop_names_its_control_and_window() {
        assert_eq!(
            logged(json!({
                "command": "abort_and_restore_queue", "tab": "t1", "session": SESSION, "window": 3,
                "channel": "rpc:command-for-tab", "origin": {"surface": "esc"},
            })),
            json!({
                "command": "abort_and_restore_queue", "tab": "t1", "by": "window", "surface": "esc", "window": 3,
                "session": "2026_one.jsonl",
            })
        );
    }

    #[test]
    fn a_web_device_an_agent_tool_and_a_bare_channel() {
        assert_eq!(
            logged(json!({
                "command": "abort", "tab": "t1", "session": SESSION, "window": -2, "webDevice": "phone-1",
                "origin": {"surface": "stop-button"},
            })),
            json!({
                "command": "abort", "tab": "t1", "by": "web-device", "surface": "stop-button", "window": -2,
                "device": "phone-1", "session": "2026_one.jsonl",
            })
        );
        assert_eq!(
            logged(
                json!({"command": "abort", "tab": "t1", "window": 1, "origin": {"agentControl": "boss"}})
            ),
            json!({"command": "abort", "tab": "t1", "by": "agent-control", "window": 1, "caller": "boss"})
        );
        assert_eq!(
            logged(json!({"command": "abort", "tab": "t2", "window": 1, "channel": "rpc:command"})),
            json!({"command": "abort", "tab": "t2", "by": "window", "window": 1, "channel": "rpc:command"})
        );
    }

    #[test]
    fn a_paired_desktop_device_and_a_host_bound_stop() {
        assert_eq!(
            logged(json!({
                "command": "abort_and_restore_queue", "tab": "peer:device-x:t1", "session": "/s/one.jsonl",
                "peer": "device-x", "origin": {"surface": "esc"},
            })),
            json!({
                "command": "abort_and_restore_queue", "tab": "peer:device-x:t1", "by": "desktop-device",
                "surface": "esc", "device": "device-x", "session": "one.jsonl",
            })
        );
        assert_eq!(
            logged(json!({
                "command": "abort", "tab": "t1", "window": 4, "host": "mac-mini", "origin": {"surface": "send-menu"},
            })),
            json!({
                "command": "abort", "tab": "t1", "by": "window", "surface": "send-menu", "window": 4,
                "host": "mac-mini",
            })
        );
    }

    #[test]
    fn a_routine_stop_is_schedule_only_when_no_channel_or_peer_carried_it() {
        let routine = json!({"schedule": "routine-stop"});
        assert_eq!(
            logged(json!({
                "command": "abort", "tab": "t1", "session": SESSION, "window": -2, "webDevice": "phone-1",
                "origin": routine,
            })),
            json!({
                "command": "abort", "tab": "t1", "by": "schedule", "surface": "routine-stop",
                "session": "2026_one.jsonl",
            })
        );
        assert_eq!(
            logged(json!({
                "command": "abort", "tab": "t1", "window": -2, "webDevice": "phone-1",
                "channel": "rpc:command-for-tab", "origin": routine,
            })),
            json!({
                "command": "abort", "tab": "t1", "by": "web-device", "window": -2, "device": "phone-1",
                "channel": "rpc:command-for-tab",
            })
        );
    }

    #[test]
    fn a_stop_main_sends_itself_keeps_what_it_named() {
        assert_eq!(
            logged(json!({
                "command": "abort", "tab": "t1", "session": "C:\\s\\one.jsonl", "by": "session-delete",
                "device": "phone-1",
            })),
            json!({
                "command": "abort", "tab": "t1", "by": "session-delete", "device": "phone-1",
                "session": "one.jsonl",
            })
        );
    }

    #[test]
    fn it_writes_one_turn_stop_line_to_the_runtime_log_only() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("gui-runtime.jsonl");
        let context: Context =
            serde_json::from_value(json!({"appVersion": "1.2.3", "platform": "darwin", "pid": 7}))
                .unwrap();
        let stop = || {
            serde_json::from_value(json!({"command": "abort", "tab": "t1", "by": "quit", "surface": "worktree-finalize"}))
                .unwrap()
        };
        log(&file, &context, stop()).unwrap();
        assert!(log(&dir.path().join("other.jsonl"), &context, stop()).is_err());
        let text = std::fs::read_to_string(&file).unwrap();
        let entry: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(entry["source"], "turn-stop");
        assert_eq!(entry["message"], "quit");
        assert_eq!(entry["details"]["surface"], "worktree-finalize");
    }
}
