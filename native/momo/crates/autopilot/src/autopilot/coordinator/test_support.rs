//! Port-backed callbacks for tests that drive coordinator replies directly.

use std::sync::Arc;

use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

use super::{Coordinator, Host, INSTANCES, instance, locked, start};
use crate::ports::Port;

// The hosted parity harness (including AgentBackend's integration tests) drives
// port answers directly. The native tests provide their callbacks at open.
impl std::ops::Deref for Host {
    type Target = Arc<Port<()>>;

    fn deref(&self) -> &Self::Target {
        let Self::Hosted(port) = self else {
            panic!("Only a hosted test has a port to drive")
        };
        port
    }
}

pub(super) fn open(
    id: u64,
    frames: &mpsc::UnboundedSender<crate::wire::Frame>,
    params: serde_json::Value,
) {
    let port = Port::open(&crate::server::test_events(frames), id, ()).unwrap();
    let mut params = params;
    start(
        id,
        Host::Hosted(port.clone()),
        serde_json::from_value(params["contracts"].take()).unwrap(),
        serde_json::from_value(params["tuning"].take()).unwrap(),
    );
    tokio::spawn(async move {
        port.until_closed().await;
        if !port.is_superseded() {
            locked(&INSTANCES).remove(&id);
        }
    });
}

pub async fn open_test_coordinator(
    id: u64,
) -> (
    Arc<Coordinator>,
    tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
    mpsc::UnboundedSender<crate::wire::Frame>,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let (writer, reader) = tokio::io::duplex(262_144);
    let (frames, written) = crate::wire::spawn_writer(writer);
    let lines = BufReader::new(reader).lines();
    let params = json!({
        "tuning": { "stepMaxMs": 5_000, "repoRecheckMs": 10 },
        "contracts": {
            "bridge": {
                "arm": "modes.autopilot_arm",
                "status": "modes.autopilot_status",
                "configure": "modes.autopilot_configure",
                "note": "modes.autopilot_note",
                "dismiss": "modes.autopilot_dismiss",
                "setState": "modes.autopilot_set_state",
                "shipAction": "modes.autopilot_ship_action",
                "markReverted": "modes.autopilot_mark_reverted",
                "takeShipRequests": "modes.autopilot_take_ship_requests",
                "cycleAmend": "modes.autopilot_cycle_amend",
                "disarm": "modes.autopilot_disarm",
                "guide": "modes.autopilot_guide"
            },
            "objective": "Autopilot: run one cycle per turn.",
            "guideFile": "AUTOPILOT.md",
            "quotaFallbackMs": 900_000, "guideCommitMaxBytes": 262_144,
            "childTag": "autopilot-child",
            "defaultShipPolicy": {
                "autoPush": false,
                "autoRelease": { "on": false, "cadence": { "kind": "agent" } },
                "remote": "origin"
            },
            "noLimits": { "tokens": null, "minutes": null, "cycles": null, "usd": null },
            "presets": {
                "local": {
                    "autoPush": false,
                    "autoRelease": { "on": false, "cadence": { "kind": "agent" } },
                    "remote": "origin"
                },
                "push": {
                    "autoPush": true,
                    "autoRelease": { "on": false, "cadence": { "kind": "agent" } },
                    "remote": "origin"
                },
                "release": {
                    "autoPush": true,
                    "autoRelease": { "on": true, "cadence": { "kind": "agent" } },
                    "remote": "origin"
                }
            }
        }
    });
    open(id, &frames, params);
    (instance(id).unwrap(), lines, frames, written)
}

pub fn test_git_runner_json() -> String {
    let runner = crate::git::run::test_support::runner();
    json!({
        "bin": runner.bin,
        "args": runner.args,
        "env": runner.env,
        "timeoutMs": runner.timeout_ms,
        "maxBytes": runner.max_bytes
    })
    .to_string()
}
