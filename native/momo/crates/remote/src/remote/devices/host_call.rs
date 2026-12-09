//! One host-level request on a known host, asked by a window here (was `RemoteDevices.request` in
//! `src/main/remote/devices.ts`, reached through main's `remote.ipcPort`): `remote:list-dirs` (`fs.listDirs`) and
//! `remote:accounts` (`host.accounts`, also `momo_app`'s `orchestration.*` with `device`). The request goes on the
//! host's reconnecting client in its devices instance; its failures read as main's did: `remote_unknown_device` for a
//! host this device does not know, `remote_offline` while the link is down, `remote_timeout` when the host did not
//! answer in time (it may still have done it), a known bare code as itself, and anything else as its message alone.

use std::collections::HashSet;
use std::sync::Arc;

use momo_base::relock::Relock;

use serde_json::{Map, Value, json};

use super::client::Client;
use super::tab::LinkError;
use super::{Devices, INSTANCES, text};
use crate::server::Fault;

/// `remote:accounts`' deadline on the host (`pairedAccounts`: a sign-in or a model probe can take a while).
pub const ACCOUNTS_TIMEOUT_MS: u64 = 120_000;

/// The code a port answer without one reads as (`From<PortError> for Fault`): a plain `Error` in main.
const UNCODED: &str = "port_error";

/// The client of host `device` in the devices instance that holds it, with the codes main said it knows.
enum Found {
    Client(Arc<Client>, Arc<HashSet<String>>),
    /// Paired, its client not (yet, or no longer) open: offline, by its name.
    Offline(String),
    Unknown,
}

fn find(device: &str) -> Found {
    let instances: Vec<_> = INSTANCES.relock().values().cloned().collect();
    for devices in &instances {
        let client = devices.inner().clients.get(device).cloned();
        if let Some(client) = client {
            return Found::Client(client, Arc::clone(&devices.known_codes));
        }
    }
    for devices in &instances {
        if let Found::Offline(name) = find_in(devices, device) {
            return Found::Offline(name);
        }
    }
    Found::Unknown
}

/// Host `device` as instance `devices` knows it.
fn find_in(devices: &Devices, device: &str) -> Found {
    let client = devices.inner().clients.get(device).cloned();
    if let Some(client) = client {
        return Found::Client(client, Arc::clone(&devices.known_codes));
    }
    match devices.hosts.relock().get(device) {
        Some(record) => Found::Offline(text(&record, "name").unwrap_or_default()),
        None => Found::Unknown,
    }
}

/// `method` on host `device` of whichever instance holds it; `timeout_ms` None: the client's default deadline.
pub async fn request(
    device: &str,
    method: &str,
    params: Value,
    timeout_ms: Option<u64>,
) -> Result<Value, Fault> {
    on(find(device), method, params, timeout_ms).await
}

/// `method` on host `device` of instance `devices`.
pub async fn request_in(
    devices: &Devices,
    device: &str,
    method: &str,
    params: Value,
    timeout_ms: Option<u64>,
) -> Result<Value, Fault> {
    on(find_in(devices, device), method, params, timeout_ms).await
}

async fn on(
    found: Found,
    method: &str,
    params: Value,
    timeout_ms: Option<u64>,
) -> Result<Value, Fault> {
    let (client, known) = match found {
        Found::Client(client, known) => (client, known),
        Found::Offline(name) => {
            return Err(Fault::new("remote_offline", format!("{name} is offline")));
        }
        Found::Unknown => {
            return Err(Fault::new(
                "remote_unknown_device",
                "The device is not paired",
            ));
        }
    };
    client
        .request(method, params, timeout_ms)
        .await
        .map_err(|error| fault_of(error, &known))
}

/// A host's `[code] message` already carries its code (`/\[[a-z_]+\] /`).
fn marked(message: &str) -> bool {
    message.match_indices('[').any(|(at, _)| {
        let rest = &message[at + 1..];
        let name = rest
            .bytes()
            .take_while(|byte| byte.is_ascii_lowercase() || *byte == b'_')
            .count();
        name > 0 && rest[name..].starts_with("] ")
    })
}

/// A link's failure as the window reads it (`RemoteDevices.request`'s catch).
fn fault_of(error: LinkError, known: &HashSet<String>) -> Fault {
    let LinkError { code, message, .. } = error;
    if code == "remote_offline" {
        return Fault::new("remote_offline", message);
    }
    let marked = marked(&message);
    if code == "timeout" && !marked {
        return Fault::new("remote_timeout", message);
    }
    if !marked && known.contains(&code) {
        return Fault::new(code, message);
    }
    Fault::new(UNCODED, message)
}

/// `remote:list-dirs`' payload (`{deviceId, path?, query?}`): the host's folders under `path` matching `query`.
pub async fn list_dirs(payload: &Value) -> Result<Value, Fault> {
    let Some(device) = payload.get("deviceId").and_then(Value::as_str) else {
        return Err(Fault::new("remote_unknown_device", "Unknown device"));
    };
    let mut params = Map::new();
    if let Some(path) = payload.get("path").and_then(Value::as_str)
        && !path.is_empty()
    {
        params.insert("path".into(), path.into());
    }
    if let Some(query) = payload.get("query").and_then(Value::as_str)
        && !query.trim().is_empty()
    {
        params.insert("query".into(), query.into());
    }
    request(device, "fs.listDirs", Value::Object(params), None).await
}

/// The account channels a paired computer may be asked for (`pairedAccountRequest`, account-channels.ts: the
/// usage reads and `ACCOUNT_IPC_CHANNELS` but `tabs:set-selection`). The host checks them again.
pub const PAIRED_ACCOUNT_CHANNELS: &[&str] = &[
    "usage:overview",
    "usage:history",
    "usage:refresh",
    "accounts:list",
    "accounts:probe-host",
    "accounts:add-cli-start",
    "accounts:add-cli-cancel",
    "accounts:cli-login-status",
    "accounts:add-api",
    "accounts:add-omp",
    "accounts:update",
    "accounts:verify",
    "accounts:remove",
    "orchestration:get",
    "orchestration:update",
];

/// `pairedAccountRequest`: a peer cannot invoke tab operations, resolve secrets, or redirect an existing key to a
/// new endpoint.
fn account_request(raw: &Map<String, Value>) -> Option<Value> {
    let channel = raw.get("channel")?.as_str()?;
    let args = raw.get("args")?.as_array()?;
    if !PAIRED_ACCOUNT_CHANNELS.contains(&channel) || args.len() > 1 {
        return None;
    }
    if channel == "accounts:update"
        && args
            .first()
            .and_then(Value::as_object)
            .is_some_and(|first| first.contains_key("customBaseUrl"))
    {
        return None;
    }
    Some(json!({"channel": channel, "args": args}))
}

/// `remote:accounts`' payload (`{device, channel, args}`): one account or orchestration channel on that computer.
pub async fn accounts(raw: &Value) -> Result<Value, Fault> {
    let raw = raw.as_object();
    let Some(device) = raw
        .and_then(|raw| raw.get("device"))
        .and_then(Value::as_str)
        .filter(|device| !device.is_empty())
    else {
        return Err(Fault::new(UNCODED, "Missing target device"));
    };
    let Some(params) = raw.and_then(account_request) else {
        return Err(Fault::new(UNCODED, "Invalid paired account operation"));
    };
    request(device, "host.accounts", params, Some(ACCOUNTS_TIMEOUT_MS)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known() -> HashSet<String> {
        ["remote_offline", "session_open_in_tab", "not_found"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    fn fault(code: &str, message: &str) -> (String, String) {
        let fault = fault_of(LinkError::new(code, message), &known());
        (fault.code.into_owned(), fault.message)
    }

    #[test]
    fn a_marker_is_a_bracketed_lower_snake_code_and_a_space() {
        assert!(marked("[not_found] gone"));
        assert!(marked("host said [remote_offline] down"));
        assert!(!marked("[] gone"));
        assert!(!marked("[Not_found] gone"));
        assert!(!marked("[not_found]gone"));
        assert!(!marked("[not-found] gone"));
        assert!(!marked("no marker"));
        assert!(marked("[[a] b"));
    }

    /// `RemoteDevices.request`'s catch, case by case.
    #[test]
    fn link_failures_read_as_main_read_them() {
        assert_eq!(
            fault("remote_offline", "[x] Studio is offline"),
            ("remote_offline".into(), "[x] Studio is offline".into())
        );
        assert_eq!(
            fault("timeout", "fs.listDirs timed out after 30000 ms"),
            (
                "remote_timeout".into(),
                "fs.listDirs timed out after 30000 ms".into()
            )
        );
        assert_eq!(
            fault("timeout", "[slow_host] took too long"),
            ("port_error".into(), "[slow_host] took too long".into())
        );
        assert_eq!(
            fault("not_found", "No such folder"),
            ("not_found".into(), "No such folder".into())
        );
        assert_eq!(
            fault("not_found", "[not_found] No such folder"),
            ("port_error".into(), "[not_found] No such folder".into())
        );
        assert_eq!(
            fault("host_own_code", "It failed"),
            ("port_error".into(), "It failed".into())
        );
    }

    #[test]
    fn account_requests_keep_to_the_paired_channels() {
        let ok = |raw: Value| account_request(raw.as_object().unwrap());
        assert_eq!(
            ok(json!({"device": "d", "channel": "accounts:list", "args": []})),
            Some(json!({"channel": "accounts:list", "args": []}))
        );
        assert_eq!(
            ok(json!({"channel": "usage:history", "args": [{"key": "a", "sinceMs": 1}]})),
            Some(json!({"channel": "usage:history", "args": [{"key": "a", "sinceMs": 1}]}))
        );
        for raw in [
            json!({"channel": "tabs:set-selection", "args": []}),
            json!({"channel": "accounts:list"}),
            json!({"args": []}),
            json!({"channel": "accounts:list", "args": {}}),
            json!({"channel": "accounts:list", "args": [1, 2]}),
            json!({"channel": "secrets:read", "args": []}),
            json!({"channel": "accounts:update", "args": [{"id": "a", "customBaseUrl": "http://x"}]}),
        ] {
            assert_eq!(ok(raw.clone()), None, "{raw}");
        }
        assert!(
            ok(json!({"channel": "accounts:update", "args": [{"id": "a", "apiKey": "k"}]}))
                .is_some()
        );
        assert!(
            ok(json!({"channel": "accounts:add-api", "args": [{"customBaseUrl": "http://x"}]}))
                .is_some()
        );
    }

    #[tokio::test]
    async fn bad_payloads_and_unknown_hosts_fail_before_any_link() {
        let code = |result: Result<Value, Fault>| {
            let fault = result.unwrap_err();
            (fault.code.into_owned(), fault.message)
        };
        assert_eq!(
            code(accounts(&json!({"channel": "accounts:list", "args": []})).await),
            ("port_error".into(), "Missing target device".into())
        );
        assert_eq!(
            code(accounts(&json!({"device": "", "channel": "accounts:list", "args": []})).await),
            ("port_error".into(), "Missing target device".into())
        );
        assert_eq!(
            code(
                accounts(
                    &json!({"device": "nobody-here", "channel": "tabs:set-selection", "args": []})
                )
                .await
            ),
            (
                "port_error".into(),
                "Invalid paired account operation".into()
            )
        );
        assert_eq!(
            code(
                accounts(&json!({"device": "nobody-here", "channel": "accounts:list", "args": []}))
                    .await
            ),
            (
                "remote_unknown_device".into(),
                "The device is not paired".into()
            )
        );
        assert_eq!(
            code(list_dirs(&json!({"path": "/"})).await),
            ("remote_unknown_device".into(), "Unknown device".into())
        );
        assert_eq!(
            code(list_dirs(&Value::Null).await),
            ("remote_unknown_device".into(), "Unknown device".into())
        );
        assert_eq!(
            code(list_dirs(&json!({"deviceId": "nobody-here"})).await),
            (
                "remote_unknown_device".into(),
                "The device is not paired".into()
            )
        );
    }
}
