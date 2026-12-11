//! The Settings › Devices commands this instance decides on its own (B3-35; were `RemoteDevices`' `blockPeer`,
//! `connect`, `removeHost`, `watchTailnet` and `tailscaleAction` in `src/main/remote/devices.ts`, reached through
//! main's remote IPC port). The instance owns host clients and their Settings views.

use momo_base::relock::Relock;
use serde_json::{Map, Number, Value, json};
use std::sync::Arc;
use std::time::Duration;

use super::{Devices, TAILNET_SCAN_MS, text};
use crate::clock;
use crate::remote::handshake::Failure;
use crate::server::Fault;
use crate::web::devices::BlockScope;
use crate::web::store::FileBlocks;

/// What this device can read beyond whole frames, sent in its hello: every capability this build has
/// (`HELLO_CAPABILITIES`, `src/main/remote/client.ts`, which main's reconnecting links send). An older host ignores
/// the ones it does not know.
pub const HELLO_CAPABILITIES: [&str; 18] = [
    "slimEvents",
    "slimProgress",
    "slimAutopilot",
    "slimEnds",
    "slimReadGroups",
    "slimToolResults",
    "slimEndFields",
    "slimAutopilotReads",
    "slimListReads",
    "slimShiftedReads",
    "slimSettingsReads",
    "slimRosterReads",
    "slimJobsReads",
    "slimToolOutputs",
    "slimToolArgs",
    "deflate",
    "deflateContext",
    "slimSessionLists",
];

/// [`HELLO_CAPABILITIES`] as the hello's `capabilities` object.
pub fn hello_capabilities() -> Map<String, Value> {
    HELLO_CAPABILITIES
        .iter()
        .map(|name| ((*name).to_owned(), Value::Bool(true)))
        .collect()
}

/// A host's refusal codes (`REFUSAL_CODES`, `src/main/remote/protocol.ts`); each has its `remote_<code>` window code.
const REFUSAL_CODES: [&str; 7] = [
    "not_tailnet",
    "no_identity",
    "not_allowed",
    "blocked",
    "declined",
    "key_mismatch",
    "protocol",
];

/// A failed connect as the window reads it: `remote_tailscale_off`, `remote_<refusal>`, `remote_unreachable`, else
/// `remote_protocol`.
pub(super) fn connect_fault(failure: Failure) -> Fault {
    let code = match failure.code.as_str() {
        "tailscale_off" => "remote_tailscale_off".to_owned(),
        "unreachable" => "remote_unreachable".to_owned(),
        refusal if REFUSAL_CODES.contains(&refusal) => format!("remote_{refusal}"),
        _ => "remote_protocol".to_owned(),
    };
    Fault::new(code, failure.message)
}

fn unknown_device() -> Fault {
    Fault::new("remote_unknown_device", "Unknown device")
}

impl Devices {
    /// Keep a device out: block its node (its login when it never bound one) in Mobile web's book, then forget it
    /// ([`Devices::revoke`]). Main then ends what it ran for it (`peerRevoked`).
    pub fn block(&self, device: &str) -> Result<(), Fault> {
        let peer = self.peers.relock().get(device).ok_or_else(unknown_device)?;
        let name = text(&peer, "name").unwrap_or_default();
        let login = text(&peer, "login").filter(|login| !login.is_empty());
        let scope = match (
            text(&peer, "nodeId").filter(|node| !node.is_empty()),
            &login,
        ) {
            (Some(node), _) => Some((BlockScope::Node, node)),
            (None, Some(login)) => Some((BlockScope::Login, login.clone())),
            (None, None) => None,
        };
        if let Some((scope, key)) = scope {
            FileBlocks::open(&self.user_data).add_block(
                scope,
                &key,
                &name,
                login,
                Number::from(clock::now_ms()),
            );
        }
        self.revoke(device)?;
        Ok(())
    }

    /// Connect to a computer of the tailnet by its node with this build's capabilities: the host's new record, or the
    /// failure with the window's code ([`connect_fault`]).
    pub async fn connect_host(&self, node_id: &str) -> Result<Map<String, Value>, Fault> {
        if node_id.is_empty() {
            return Err(Fault::new("remote_unreachable", "Missing computer"));
        }
        self.connect(node_id, &hello_capabilities())
            .await
            .map_err(connect_fault)
    }

    /// A known host removed here: its link ends and its record goes.
    pub async fn remove_host(&self, device: &str) -> Result<(), Fault> {
        let _changes = self.paired_hosts_change.lock().await;
        // Let earlier feed writes settle before the forget. Failure leaves the paired record and client available.
        super::super::ask_ipc("forgetHostBots", device).await?;
        self.unlink(device);
        self.hosts.relock().remove(device).map_err(Fault::io)?;
        self.mark_computers();
        self.tell();
        self.events.send(
            "remote.devices.hostRemoved",
            &serde_json::json!({"devices":self.id, "device":device}),
        );
        Ok(())
    }

    /// One Tailscale poll now (a Tailscale step finished).
    pub async fn poll_now(&self) {
        self.poll().await;
    }

    /// A view shows (`on`) or stops showing the tailnet's computers; what is known now. The scan runs every
    /// `TAILNET_SCAN_MS` while a view watches.
    pub async fn watch(&self, watcher: i64, on: bool) -> Vec<Map<String, Value>> {
        {
            let mut inner = self.inner();
            let changed = if on {
                inner.watchers.insert(watcher)
            } else {
                inner.watchers.remove(&watcher)
            };
            if changed {
                // Main watches the window's lifetime and replays active watches after a core exit. Publish under
                // the lock so a slow scan or a concurrent close cannot reverse the transitions it observes.
                self.events.send(
                    "remote.devices.watchChanged",
                    &json!({"devices": self.id, "watcher": watcher, "on": on}),
                );
            }
            if !on {
                if inner.watchers.is_empty()
                    && let Some(timer) = inner.scan_timer.take()
                {
                    timer.abort();
                }
                return inner.computers.clone();
            }
            if inner.scan_timer.is_none()
                && let Some(devices) = self.me.upgrade()
            {
                let weak = Arc::downgrade(&devices);
                let timer = tokio::spawn(async move {
                    loop {
                        clock::sleep(Duration::from_millis(TAILNET_SCAN_MS)).await;
                        let Some(devices) = weak.upgrade() else {
                            return;
                        };
                        devices.scan().await;
                    }
                });
                inner.scan_timer = Some(timer.abort_handle());
            }
        }
        self.scan().await
    }
}

/// A `remote:tailscale-action` the window may ask for.
pub fn tailscale_action(arg: &Value) -> Result<&'static str, Fault> {
    match arg.as_str() {
        Some("install") => Ok("install"),
        Some("start-app") => Ok("start-app"),
        _ => Err(Fault::new("invalid_params", "Unknown Tailscale action")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hello's capabilities here are main's (`HELLO_CAPABILITIES`, client.ts), which its reconnecting links send.
    #[test]
    fn capabilities_match_main() {
        let ts = include_str!("../../../../../../../src/main/remote/client.ts");
        let start = ts
            .find("export const HELLO_CAPABILITIES = {")
            .expect("HELLO_CAPABILITIES in client.ts");
        let body = &ts[start..];
        let body = &body[body.find('{').unwrap() + 1..body.find("};").unwrap()];
        let names: Vec<&str> = body
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| line.trim_end_matches(',').trim_end_matches(": true"))
            .collect();
        assert_eq!(names, HELLO_CAPABILITIES);
    }

    /// The refusal codes here are protocol.ts' `REFUSAL_CODES`.
    #[test]
    fn refusal_codes_match_main() {
        let ts = include_str!("../../../../../../../src/main/remote/protocol.ts");
        let start = ts
            .find("export const REFUSAL_CODES = [")
            .expect("REFUSAL_CODES in protocol.ts");
        let body = &ts[start..];
        let body = &body[body.find('[').unwrap() + 1..body.find("] as const").unwrap()];
        let codes: Vec<&str> = body
            .split(',')
            .map(|code| code.trim().trim_matches('"'))
            .filter(|code| !code.is_empty())
            .collect();
        assert_eq!(codes, REFUSAL_CODES);
    }

    #[test]
    fn connect_failures_carry_the_window_code() {
        let code = |raw: &str| connect_fault(Failure::new(raw, "m")).code.into_owned();
        assert_eq!(code("tailscale_off"), "remote_tailscale_off");
        assert_eq!(code("unreachable"), "remote_unreachable");
        assert_eq!(code("declined"), "remote_declined");
        assert_eq!(code("not_allowed"), "remote_not_allowed");
        assert_eq!(code("key_mismatch"), "remote_key_mismatch");
        assert_eq!(code("weird"), "remote_protocol");
    }

    #[test]
    fn only_the_two_tailscale_actions() {
        assert_eq!(
            tailscale_action(&Value::from("install")).unwrap(),
            "install"
        );
        assert_eq!(
            tailscale_action(&Value::from("start-app")).unwrap(),
            "start-app"
        );
        assert!(tailscale_action(&Value::from("login")).is_err());
        assert!(tailscale_action(&Value::Null).is_err());
    }
}
