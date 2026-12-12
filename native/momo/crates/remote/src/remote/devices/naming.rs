//! This computer's one device name and the hosts the migration forgot (was `RemoteDevices`' `deviceName`,
//! `setDeviceName`, `renameHost`, `renamePeer` and `dismissForgotten` in `src/main/remote/devices.ts`, reached through
//! main's former `remote.ipcPort`). The instance keeps prefs `remote.deviceName`, `remote.forgottenHosts`,
//! `remote.tailnetMigratedAt` and `remote.hostEnabled` (main's
//! `prefs.json`, through `hooks`) and tells both in its state; main shows what it is told.
//!
//! - The name is the stored one, else the computer's tailnet name, else its host name. A new one is stored, carried
//!   by each known host's next hello, announced to every device connected here (`host.name`) and to every host this
//!   computer is connected to (`peer.name`); offline ones learn it from the next hello.
//! - A known host is renamed by asking it to rename itself (`host.rename`); a device that uses this computer is asked
//!   to rename itself (`device.rename`), so it must be connected.
//! - On this computer's host, a device's `peer.name` renames its record and `host.rename` renames this computer as
//!   [`Devices::set_name`] does; the link's router answers both and main never reads them (`routes.rs`).
//!
//! Methods (each `{devices, arg}`, `arg` the window's payload): `remote.devices.setName`, `remote.devices.renameHost`,
//! `remote.devices.renamePeer`, `remote.devices.dismissForgotten`. The window channels (`remote:set-device-name`,
//! `remote:rename-host`, `remote:rename-peer`, `remote:dismiss-forgotten`) run them on this core's one instance and
//! answer with the state main builds.

use std::sync::Arc;

use momo_base::relock::Relock;
use serde::Deserialize;
use serde_json::{Value, json};

use super::client::{Client, LinkState};
use super::routes::{HOST_RENAME, PEER_NAME};
use super::{Devices, INSTANCES, host_call, instance_or_fault};
use crate::server::{Call, Fault, Registry, Reply};

/// Pref: the name the person gave this computer.
const NAME_KEY: &str = "remote.deviceName";
/// Pref: names of code-paired hosts that were not found on the tailnet and were forgotten.
const FORGOTTEN_KEY: &str = "remote.forgottenHosts";
/// Pref: when code-paired hosts were matched to tailnet nodes (epoch ms); unset = not yet.
const MIGRATED_KEY: &str = "remote.tailnetMigratedAt";
/// Pref: sharing is on (`remote.devices.setHost`, mod.rs).
pub(super) const HOST_ENABLED_KEY: &str = "remote.hostEnabled";
/// `MAX_DEVICE_NAME` (app-protocol.ts), in UTF-16 units.
pub const MAX_DEVICE_NAME: usize = 64;
/// Events on a link (`HOST_NAME_EVENT`, `DEVICE_RENAME_EVENT`); its name methods are `routes.rs`'.
pub(super) const HOST_NAME_EVENT: &str = "host.name";
pub(super) const DEVICE_RENAME_EVENT: &str = "device.rename";

/// `DeviceNameSchema`: a string, trimmed, of 1 to 64 UTF-16 units.
pub fn device_name(raw: &Value) -> Option<String> {
    let name = crate::fs::order::js_trim(raw.as_str()?);
    let units = name.encode_utf16().count();
    (1..=MAX_DEVICE_NAME)
        .contains(&units)
        .then(|| name.to_owned())
}

fn invalid_name() -> Fault {
    Fault::new("invalid_name", "Invalid device name")
}

/// A device's `{name}` on its link (`NameParams`, app-protocol.ts).
fn link_name(params: &Value) -> Result<String, Fault> {
    params
        .get("name")
        .and_then(device_name)
        .ok_or_else(invalid_name)
}

/// `parseRename`: `{deviceId, name}`, the name a valid device name.
fn parse_rename(payload: &Value) -> Result<(String, String), Fault> {
    let invalid = || Fault::new("remote_unknown_device", "Invalid rename");
    let device = payload
        .get("deviceId")
        .and_then(Value::as_str)
        .filter(|device| !device.is_empty())
        .ok_or_else(invalid)?;
    let name = payload
        .get("name")
        .filter(|name| name.is_string())
        .ok_or_else(invalid)?;
    Ok((
        device.to_owned(),
        device_name(name).ok_or_else(invalid_name)?,
    ))
}

impl Devices {
    /// Reads the stored name and the forgotten hosts at open.
    pub(super) fn read_prefs(&self) {
        let (stored, forgotten, migrated_at, host_enabled) = match &self.prefs_file {
            Some(file) => (
                crate::hooks::pref(file, NAME_KEY),
                crate::hooks::pref(file, FORGOTTEN_KEY),
                crate::hooks::pref(file, MIGRATED_KEY),
                crate::hooks::pref(file, HOST_ENABLED_KEY),
            ),
            None => (None, None, None, None),
        };
        {
            let mut inner = self.inner();
            inner.host_enabled = host_enabled == Some(Value::Bool(true));
            inner.migrated_at = migrated_at.as_ref().and_then(Value::as_f64);
            inner.stored_name = stored.and_then(|stored| stored.as_str().map(str::to_owned));
            inner.forgotten = match forgotten {
                Some(Value::Array(names)) => names
                    .into_iter()
                    .filter_map(|name| name.as_str().map(str::to_owned))
                    .collect(),
                _ => Vec::new(),
            };
        }
        self.renamed();
    }

    pub(super) fn set_pref(&self, key: &str, value: Value) -> Result<(), Fault> {
        match &self.prefs_file {
            Some(file) => crate::hooks::set_pref(file, key, value),
            None => Ok(()),
        }
    }

    /// The name is worked out again (the stored one, the tailnet's, the host's); a new one goes in every known host's
    /// next hello. True when it changed.
    pub(super) fn renamed(&self) -> bool {
        let (name, clients) = {
            let mut inner = self.inner();
            let name = inner
                .stored_name
                .clone()
                .filter(|stored| !crate::fs::order::js_trim(stored).is_empty())
                .or_else(|| inner.tailnet_name.clone())
                .unwrap_or_else(|| self.host_name.clone());
            if name == inner.name {
                return false;
            }
            inner.name.clone_from(&name);
            let clients: Vec<Arc<Client>> = inner.clients.values().cloned().collect();
            (name, clients)
        };
        for client in clients {
            client.set_name(&name);
        }
        true
    }

    /// Code-paired hosts were matched to nodes at `at` (once: a core that opens the instance again reads it), and the
    /// migration forgot `names`: named once, until the person read it.
    pub(super) fn migrated(&self, at: u64, names: Vec<String>) {
        let _ = self.set_pref(MIGRATED_KEY, json!(at));
        self.inner().migrated_at = Some(at as f64);
        if !names.is_empty() {
            let _ = self.set_pref(FORGOTTEN_KEY, json!(names));
            self.inner().forgotten = names;
        }
    }

    /// Sends event `event` on every link of a device that uses this computer and that `to` takes. How many links it
    /// went on.
    pub fn announce(&self, to: impl Fn(&str) -> bool, event: &str, data: Value) -> usize {
        self.announce_links(|device, _| to(device), event, data)
    }

    /// Feed subscriptions belong to the link that requested them, even if
    /// two links to the same paired computer overlap during a reconnect.
    pub fn announce_links(
        &self,
        to: impl Fn(&str, u64) -> bool,
        event: &str,
        data: Value,
    ) -> usize {
        let links: Vec<_> = self
            .inner()
            .host
            .links
            .iter()
            .filter(|peer| to(&peer.device, peer.id))
            .map(|peer| (peer.id, peer.session_lists))
            .collect();
        let Ok(frame) = serde_json::to_vec(&json!({"t": "evt", "event": event, "data": data}))
        else {
            return 0;
        };
        // An older link has no numbered catalog and only knows how to
        // invalidate its copy. Never send it a body it cannot apply.
        let bare = (event == super::notices::SESSIONS_CHANGED_EVENT
            && links.iter().any(|(_, slim)| !*slim))
        .then(|| {
            json!({"t":"evt","event":event,"data":null})
                .to_string()
                .into_bytes()
        });
        let state = super::super::state();
        links
            .iter()
            .filter_map(|(link, slim)| state.links.get(link).map(|handle| (handle, *slim)))
            .map(|(handle, slim)| {
                let payload = if slim {
                    &frame
                } else {
                    bare.as_ref().unwrap_or(&frame)
                };
                handle.command(super::super::link::Command::Send(payload.clone()))
            })
            .count()
    }

    /// `remote:set-device-name`: this computer's one name, stored and announced.
    pub async fn set_name(&self, raw: &Value) -> Result<(), Fault> {
        let next = device_name(raw).ok_or_else(invalid_name)?;
        if next != self.name() {
            self.set_pref(NAME_KEY, Value::from(next.as_str()))?;
            self.inner().stored_name = Some(next.clone());
            self.renamed();
            self.announce(|_| true, HOST_NAME_EVENT, json!({"name": next}));
            let online: Vec<Arc<Client>> = self
                .inner()
                .clients
                .values()
                .filter(|client| client.state() == LinkState::Online)
                .cloned()
                .collect();
            for client in online {
                let asked = client.request(PEER_NAME, json!({"name": next}), None);
                tokio::spawn(async move {
                    let _ = asked.await;
                });
            }
        }
        self.tell();
        Ok(())
    }

    /// `remote:rename-host`: a known host sets its own name (`host.rename`) and announces it back.
    pub async fn rename_host(&self, payload: &Value) -> Result<(), Fault> {
        let (device, name) = parse_rename(payload)?;
        host_call::request_in(self, &device, HOST_RENAME, json!({"name": name}), None).await?;
        let client = self.inner().clients.get(&device).cloned();
        if let Some(client) = client {
            client.host_renamed(&name);
        }
        self.tell();
        Ok(())
    }

    /// `remote:rename-peer`: a device that uses this computer is asked to rename itself.
    pub fn rename_peer(&self, payload: &Value) -> Result<(), Fault> {
        let (device, name) = parse_rename(payload)?;
        if self.peers.relock().get(&device).is_none() {
            return Err(Fault::new("remote_unknown_device", "Unknown device"));
        }
        if self.announce(
            |linked| linked == device,
            DEVICE_RENAME_EVENT,
            json!({"name": name}),
        ) == 0
        {
            return Err(Fault::new(
                "remote_offline",
                "The device must be connected to rename it",
            ));
        }
        Ok(())
    }

    /// The device on host link `link` named itself (`peer.name`): its record takes the name, and the state tells it.
    /// A device whose record is gone changes nothing.
    pub(super) fn serve_peer_name(&self, link: u64, params: &Value) -> Result<(), Fault> {
        let name = link_name(params)?;
        let Some(device) = self.inner().host.peer(link) else {
            return Ok(());
        };
        let renamed = self
            .peers
            .relock()
            .update(&device, vec![("name".into(), Some(Value::from(name)))])
            .map_err(Fault::io)?;
        if renamed.is_some() {
            self.tell();
        }
        Ok(())
    }

    /// The device on host link `link` renamed this computer (`host.rename`): stored and announced as Settings does.
    pub(super) async fn serve_host_rename(&self, link: u64, params: &Value) -> Result<(), Fault> {
        let name = link_name(params)?;
        let device = self.inner().host.peer(link);
        let by = device
            .as_deref()
            .and_then(|device| self.peers.relock().get(device))
            .and_then(|peer| super::text(&peer, "name"));
        eprintln!(
            "momo-core: [remote] {} ({}) renamed this computer to {name:?}",
            by.as_deref().unwrap_or("a device"),
            device.as_deref().unwrap_or("?"),
        );
        self.set_name(&Value::from(name)).await
    }

    /// Host `client` said a name on its link (was `RemoteDevices`' handler of both in `devices.ts`): `host.name` is its
    /// new name, shown and stored in its record; `device.rename` renames this computer as Settings does, logged.
    /// A name that is not a device name changes nothing.
    pub(super) fn host_named(self: &Arc<Self>, client: &Client, event: &str, data: &Value) {
        let Ok(name) = link_name(data) else {
            return;
        };
        if event == HOST_NAME_EVENT {
            client.host_renamed(&name);
            self.tell();
            return;
        }
        eprintln!(
            "momo-core: [remote] {} renamed this computer to {name:?}",
            client.host_name()
        );
        let devices = Arc::clone(self);
        tokio::spawn(async move {
            if let Err(fault) = devices.set_name(&Value::from(name)).await {
                eprintln!(
                    "momo-core: [remote] could not rename this computer: {}",
                    fault.message
                );
            }
        });
    }

    /// `remote:dismiss-forgotten`: the person read which hosts were forgotten.
    pub fn dismiss_forgotten(&self) -> Result<(), Fault> {
        self.set_pref(FORGOTTEN_KEY, json!([]))?;
        self.inner().forgotten.clear();
        self.tell();
        Ok(())
    }
}

/// The one devices instance this core runs for its main, which a window's channel reaches.
pub fn sole() -> Result<Arc<Devices>, Fault> {
    let instances = INSTANCES.relock();
    let mut open = instances.values();
    match (open.next(), open.next()) {
        (Some(devices), None) => Ok(Arc::clone(devices)),
        _ => Err(Fault::new(
            "remote_unavailable",
            "Remote devices service is not connected",
        )),
    }
}

/// What a window asked of the instance.
#[derive(Clone, Copy)]
pub enum Op {
    SetName,
    RenameHost,
    RenamePeer,
    DismissForgotten,
}

/// Runs `op` with the window's payload `arg` on `devices`.
pub async fn run(devices: &Devices, op: Op, arg: &Value) -> Result<(), Fault> {
    match op {
        Op::SetName => devices.set_name(arg).await,
        Op::RenameHost => devices.rename_host(arg).await,
        Op::RenamePeer => devices.rename_peer(arg),
        Op::DismissForgotten => devices.dismiss_forgotten(),
    }
}

#[derive(Deserialize)]
struct OpParams {
    devices: u64,
    #[serde(default)]
    arg: Value,
}

async fn method(call: Call, op: Op) -> Result<Reply, Fault> {
    let params: OpParams = call.params()?;
    let devices = instance_or_fault(params.devices)?;
    run(&devices, op, &params.arg).await?;
    Reply::json(&Value::Null)
}

pub fn register(registry: &mut Registry) {
    registry.add("remote.devices.setName", |call| {
        Box::pin(method(call, Op::SetName))
    });
    registry.add("remote.devices.renameHost", |call| {
        Box::pin(method(call, Op::RenameHost))
    });
    registry.add("remote.devices.renamePeer", |call| {
        Box::pin(method(call, Op::RenamePeer))
    });
    registry.add("remote.devices.dismissForgotten", |call| {
        Box::pin(method(call, Op::DismissForgotten))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_name_is_trimmed_and_holds_one_to_sixty_four_utf16_units() {
        assert_eq!(device_name(&json!("  Big desk  ")), Some("Big desk".into()));
        assert_eq!(
            device_name(&json!("\u{a0}Desk\u{feff}")),
            Some("Desk".into())
        );
        assert_eq!(device_name(&json!("   ")), None);
        assert_eq!(device_name(&json!("")), None);
        assert_eq!(device_name(&json!(42)), None);
        assert_eq!(device_name(&Value::Null), None);
        assert!(device_name(&json!("a".repeat(64))).is_some());
        assert_eq!(device_name(&json!("a".repeat(65))), None);
        // An emoji is two UTF-16 units, as zod counts it.
        assert!(device_name(&json!("😀".repeat(32))).is_some());
        assert_eq!(device_name(&json!("😀".repeat(33))), None);
    }

    #[test]
    fn a_link_name_is_a_device_name() {
        assert_eq!(
            link_name(&json!({"name": " Den "})).ok(),
            Some("Den".into())
        );
        for params in [
            json!({"name": "  "}),
            json!({"name": 1}),
            json!({}),
            Value::Null,
        ] {
            assert_eq!(
                link_name(&params).map_err(|fault| fault.code.into_owned()),
                Err("invalid_name".into())
            );
        }
    }

    #[test]
    fn a_rename_names_a_device_and_a_valid_name() {
        let parse = |payload: Value| {
            parse_rename(&payload).map_err(|fault| (fault.code.into_owned(), fault.message))
        };
        assert_eq!(
            parse(json!({"deviceId": "d", "name": " Den "})),
            Ok(("d".into(), "Den".into()))
        );
        let invalid = Err(("remote_unknown_device".into(), "Invalid rename".into()));
        assert_eq!(parse(json!({"deviceId": "", "name": "Den"})), invalid);
        assert_eq!(parse(json!({"name": "Den"})), invalid);
        assert_eq!(parse(json!({"deviceId": "d"})), invalid);
        assert_eq!(parse(json!({"deviceId": "d", "name": 1})), invalid);
        assert_eq!(parse(Value::Null), invalid);
        assert_eq!(
            parse(json!({"deviceId": "d", "name": "  "})),
            Err(("invalid_name".into(), "Invalid device name".into()))
        );
    }
}
