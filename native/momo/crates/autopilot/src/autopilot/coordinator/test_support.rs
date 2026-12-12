//! A coordinator opened as main opens one, for this crate's tests and `momo-core`'s (`test-support`).

use std::sync::Arc;

use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

use super::{Coordinator, Host, instance, open};
use crate::autopilot::MainPort;
use crate::server::Call;

// The hosted parity harness (including AgentBackend's integration tests) drives
// port answers directly. The native tests provide their callbacks at open.
impl std::ops::Deref for Host {
    type Target = MainPort;

    fn deref(&self) -> &Self::Target {
        let Self::Hosted(port) = self else {
            panic!("Only a hosted test has a port to drive")
        };
        port
    }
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
        "port": id,
        "state": null,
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
    open(Call {
        params: serde_json::value::to_raw_value(&params).unwrap(),
        events: crate::server::test_events(&frames),
        scope: crate::server::Scope::detached(),
        bin: None,
    })
    .await
    .unwrap();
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
