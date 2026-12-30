//! One host-level request on a known host, asked by a window here (was `RemoteDevices.request` in
//! `src/main/remote/devices.ts`, reached through main's former `remote.ipcPort`): `remote:list-dirs` (`fs.listDirs`) and
//! `remote:accounts` (`host.accounts`, also `momo_app`'s `orchestration.*` with `device`). The request goes on the
//! host's reconnecting client in its devices instance; its failures read as main's did: `remote_unknown_device` for a
//! host this device does not know, `remote_offline` while the link is down, `remote_timeout` when the host did not
//! answer in time (it may still have done it), a known bare code as itself, and anything else as its message alone.
//!
//! Main's own reads on a host's client (`remote.client.keptTabs`, `remote.client.sharedArtifact`; were
//! `RemoteDevices.keptTabs` and `readSharedArtifact`) fail the same way and are checked here: the tabs the host keeps for
//! this computer down to `KeptTab`'s fields, and a shared artifact's bytes against the size and SHA-256 the host recorded.

use std::collections::HashSet;
use std::sync::Arc;

use base64::Engine as _;
use base64::alphabet::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use momo_base::relock::Relock;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::client::{Client, FeedAccess, FeedNotice};
use super::tab::LinkError;
use super::{Devices, INSTANCES, text};
use crate::server::{Call, Fault, Registry, Reply};

/// `remote:accounts`' deadline on the host (`pairedAccounts`: a sign-in or a model probe can take a while).
pub const ACCOUNTS_TIMEOUT_MS: u64 = 120_000;

/// One part of an attachment on a slow link. Packing and unpacking answer sooner and are asked again.
const ATTACHMENT_STEP_MS: u64 = 120_000;

/// The code a port answer without one reads as (`From<PortError> for Fault`): a plain `Error` in main.
const UNCODED: &str = "port_error";

pub const ITEMS_QUERY: &str = "host.bots.itemsV2";

/// Only an authenticated notice and a server-side viewer identity can opt in to an automatic read.
pub type FeedRefresh = (FeedNotice, FeedAccess);

/// The client of host `device` in the devices instance that holds it, with the codes main said it knows.
enum Found {
    Client(Arc<Client>, Arc<HashSet<String>>),
    /// Paired, its client not (yet, or no longer) open: offline, by its name.
    Offline(String),
    Unknown,
}

impl Found {
    fn client(self) -> Result<(Arc<Client>, Arc<HashSet<String>>), Fault> {
        match self {
            Self::Client(client, known) => Ok((client, known)),
            Self::Offline(name) => Err(Fault::new("remote_offline", format!("{name} is offline"))),
            Self::Unknown => Err(Fault::new(
                "remote_unknown_device",
                "The device is not paired",
            )),
        }
    }
}

pub(super) fn paired(device: &str) -> Result<(Arc<Client>, Arc<HashSet<String>>), Fault> {
    find(device).client()
}

pub(super) fn paired_in(
    devices: &Devices,
    device: &str,
) -> Result<(Arc<Client>, Arc<HashSet<String>>), Fault> {
    find_in(devices, device).client()
}

/// An in-band error from a newer host can name a code this page does not understand.
pub fn known_code(device: &str, code: &str) -> bool {
    matches!(find(device), Found::Client(_, known) if known.contains(code))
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

/// One step of an attachment on the link `device` has now. Every reconnect negotiates again, so
/// the contract is checked for the very link that carries the step. A lost or late answer reads as
/// Disconnected: the sender then asks what arrived instead of assuming.
pub async fn attachment_step(
    device: &str,
    method: &str,
    params: Value,
) -> Result<Value, crate::remote::attachments::Refusal> {
    use crate::remote::attachments::{Refusal, require_contract};
    let client = match find(device) {
        Found::Client(client, _) => client,
        Found::Offline(_) => return Err(Refusal::Disconnected),
        Found::Unknown => return Err(Refusal::AccessDenied),
    };
    let link = client.current_link().ok_or(Refusal::Disconnected)?;
    require_contract(link)?;
    client
        .request_on(Some(link), method, params, Some(ATTACHMENT_STEP_MS))
        .await
        .map_err(|error| Refusal::from_peer_code(&error.code))
}

/// The exception a page used to receive from RemoteDevices.request, including its typed error marker.
pub async fn page_request(
    device: &str,
    method: &str,
    params: Value,
    timeout_ms: Option<u64>,
) -> Result<Value, Fault> {
    request(device, method, params, timeout_ms)
        .await
        .map_err(page_fault)
}

fn page_fault(fault: Fault) -> Fault {
    if fault.code == UNCODED {
        fault
    } else {
        fault.marked()
    }
}

/// A page operation that resolves a link failure as data. Keep the same marked message and
/// optional, known code as main's ipcErrorCode, including a marker supplied by an older host.
pub async fn page_result(
    device: &str,
    method: &str,
    params: Value,
    timeout_ms: Option<u64>,
) -> Result<Value, Value> {
    let found = find(device);
    let known = match &found {
        Found::Client(_, known) => Some(Arc::clone(known)),
        _ => None,
    };
    on(found, method, params, timeout_ms)
        .await
        .map_err(|fault| {
            let fault = page_fault(fault);
            let mut failure = json!({"error":fault.message});
            if let Some(code) = marker(&fault.message).filter(|code| {
                *code == fault.code || known.as_ref().is_some_and(|codes| codes.contains(*code))
            }) {
                failure["code"] = json!(code);
            }
            failure
        })
}

/// Stats resolves a failed request as data, including the same known IPC code RemoteMachine reported.
pub async fn fetch_stats(device: &str, params: Value) -> Value {
    page_result(device, "host.stats.fetch", params, Some(20_000))
        .await
        .unwrap_or_else(|mut failure| {
            failure["unavailable"] = false.into();
            failure
        })
}

/// A page's feed is scoped to its own profile even if another devices instance knows this host.
pub async fn page_items(
    profile: &std::path::Path,
    device: &str,
    params: Value,
    refresh: Option<FeedRefresh>,
) -> Result<Value, Fault> {
    let devices = INSTANCES
        .relock()
        .values()
        .filter(|instance| instance.user_data == profile)
        .max_by_key(|instance| instance.id)
        .cloned()
        .ok_or_else(Fault::cancelled)?;
    items_in(&devices, device, params, None, refresh)
        .await
        .map_err(page_fault)
}

/// Share only the raw response. Each mirror or page checks its owner again after the await
/// and applies its own version, room localization and page filters.
pub async fn items_in(
    devices: &Devices,
    device: &str,
    params: Value,
    expected_link: Option<u64>,
    refresh: Option<FeedRefresh>,
) -> Result<Value, Fault> {
    let (client, known) = find_in(devices, device).client()?;
    let offline = || {
        Fault::new(
            "remote_offline",
            format!("{} is offline", client.host_name()),
        )
    };
    let link = client
        .current_link()
        .filter(|id| expected_link.is_none_or(|expected| expected == *id))
        .ok_or_else(offline)?;
    if !client.item_owner_on(devices, link) {
        return Err(offline());
    }
    let reply = if let Some((notice, access)) = refresh
        && params["protocol"] == 2
        && params["action"] == "itemsFeed"
        && let Some(since) = params["since"].as_str()
        && notice.client == client.id
        && notice.link == link
    {
        client
            .refresh_items(&devices.user_data, notice, access, since, None)
            .await
    } else if params["action"] == "botRates" {
        client.bot_rates(link, params).await
    } else {
        client
            .request_on(Some(link), ITEMS_QUERY, params, None)
            .await
    }
    .map_err(|error| fault_of(error, &known))?;
    if !client.item_owner_on(devices, link) {
        return Err(offline());
    }
    Ok(reply)
}

/// `method` on host `device` of instance `devices`.
pub async fn request_in(
    devices: &Devices,
    device: &str,
    method: &str,
    params: Value,
    timeout_ms: Option<u64>,
) -> Result<Value, Fault> {
    if method.starts_with("host.homeRepo.") {
        // The operation belongs to this pairing and connection. In particular
        // a save must not move to a replacement socket while being queued.
        let offline = || Fault::new("remote_offline", "offline");
        let link = devices.home_repo_link(device).ok_or_else(offline)?;
        let (client, _) = find_in(devices, device).client().map_err(|_| offline())?;
        let answer = client
            .request_on(Some(link), method, params, timeout_ms)
            .await;
        if devices.home_repo_link(device) != Some(link) {
            return Err(offline());
        }
        // Preserve the failure class even when the host marked the message
        // for IPC. No path, account or diagnostic from the peer is forwarded.
        return answer.map_err(|error| match error.code.as_str() {
            "timeout" | "remote_timeout" | "remote_offline" => offline(),
            code if super::notices::home_repo_error(code) => Fault::new(code.to_owned(), code),
            _ => Fault::new("remote_rejected", "remote_rejected"),
        });
    }
    on(find_in(devices, device), method, params, timeout_ms).await
}

async fn on(
    found: Found,
    method: &str,
    params: Value,
    timeout_ms: Option<u64>,
) -> Result<Value, Fault> {
    let (client, known) = found.client()?;
    client
        .request(method, params, timeout_ms)
        .await
        .map_err(|error| fault_of(error, &known))
}

/// A host's `[code] message` already carries its code (`/\[[a-z_]+\] /`).
fn marked(message: &str) -> bool {
    marker(message).is_some()
}

/// A link's failure as the window reads it (`RemoteDevices.request`'s catch).
pub(super) fn fault_of(error: LinkError, known: &HashSet<String>) -> Fault {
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

/// The first `[code] ` marker of `message` (`ipcErrorCode`'s `CODED_MESSAGE`).
fn marker(message: &str) -> Option<&str> {
    message.match_indices('[').find_map(|(at, _)| {
        let rest = &message[at + 1..];
        let name = rest
            .bytes()
            .take_while(|byte| byte.is_ascii_lowercase() || *byte == b'_')
            .count();
        (name > 0 && rest[name..].starts_with("] ")).then(|| &rest[..name])
    })
}

/// Client `id` (main's `RemoteClient.coreId()`) with the codes its devices instance said main knows (none outside one).
fn by_client(id: u64) -> Result<(Arc<Client>, Arc<HashSet<String>>), Fault> {
    let Some(client) = super::client_of(id) else {
        return Err(Fault::new("remote_offline", "The device is offline"));
    };
    let known = INSTANCES
        .relock()
        .values()
        .find(|devices| {
            devices
                .inner()
                .clients
                .get(&client.device_id)
                .is_some_and(|held| held.id == id)
        })
        .map(|devices| Arc::clone(&devices.known_codes))
        .unwrap_or_default();
    Ok((client, known))
}

#[derive(Deserialize)]
struct ClientRead {
    client: u64,
    #[serde(default)]
    id: Option<String>,
}

/// The tabs a host keeps for the asking device that no live connection holds (`KEPT_TABS_METHOD`, app-protocol.ts).
pub const KEPT_TABS_METHOD: &str = "tabs.kept";

/// `remote.client.keptTabs {client}` → `{tabs}`: what the host answered to `tabs.kept`, an entry this side cannot read
/// left out; `tabs` null from a host that does not know the method (an older Momo) or an answer without a list.
async fn kept_tabs(call: Call) -> Result<Reply, Fault> {
    let params: ClientRead = call.params()?;
    let (client, known) = by_client(params.client)?;
    match client.request(KEPT_TABS_METHOD, json!({}), None).await {
        Ok(reply) => Reply::json(&json!({"tabs": kept_of(&reply)})),
        Err(error) => {
            let fault = fault_of(error, &known);
            let unsupported = if fault.code == UNCODED {
                marker(&fault.message) == Some("unsupported")
            } else {
                fault.code == "unsupported"
            };
            if unsupported {
                return Reply::json(&json!({"tabs": null}));
            }
            Err(fault)
        }
    }
}

/// `{tabs: [...]}` down to the entries that read as a `KeptTab`; null for any other answer.
fn kept_of(reply: &Value) -> Value {
    match reply.get("tabs").and_then(Value::as_array) {
        Some(tabs) => Value::Array(tabs.iter().filter_map(kept_tab).collect()),
        None => Value::Null,
    }
}

/// One `KeptTab` (app-protocol.ts), its fields only: an rtab of 1 to 128 UTF-16 units and the former ones, a session
/// path, the folder, the kind, the state and an optional title.
fn kept_tab(entry: &Value) -> Option<Value> {
    let entry = entry.as_object()?;
    let rtab = |value: &Value| {
        value
            .as_str()
            .filter(|rtab| (1..=128).contains(&rtab.encode_utf16().count()))
            .map(|rtab| Value::String(rtab.to_owned()))
    };
    let one_of = |key: &str, allowed: &[&str]| {
        entry
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| allowed.contains(value))
            .map(|value| Value::String(value.to_owned()))
    };
    let mut tab = Map::new();
    tab.insert("rtab".into(), rtab(entry.get("rtab")?)?);
    let former = entry.get("formerRtabs")?.as_array()?;
    tab.insert(
        "formerRtabs".into(),
        Value::Array(former.iter().map(rtab).collect::<Option<_>>()?),
    );
    let session = entry
        .get("sessionPath")?
        .as_str()
        .filter(|path| !path.is_empty())?;
    tab.insert("sessionPath".into(), session.into());
    tab.insert("cwd".into(), entry.get("cwd")?.as_str()?.into());
    tab.insert("kind".into(), one_of("kind", &["agent", "chat"])?);
    tab.insert(
        "state".into(),
        one_of("state", &["running", "settling", "asking", "waiting"])?,
    );
    match entry.get("title") {
        None => {}
        Some(Value::String(title)) => {
            tab.insert("title".into(), title.as_str().into());
        }
        Some(_) => return None,
    }
    Some(Value::Object(tab))
}

/// A paired device reads an artifact the host shared with it (`SharedArtifactRead`, item-work.ts).
pub const ARTIFACT_READ_METHOD: &str = "host.artifacts.read";

/// Base64 as `Buffer.from(_, "base64")` reads it: padded or not.
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// An artifact's id: `art-` and 32 lowercase hex digits.
fn artifact_id(id: &str) -> bool {
    id.strip_prefix("art-").is_some_and(|hex| {
        hex.len() == 32
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

/// `remote.client.sharedArtifact {client, id}` → `{artifact, dataBase64}`: an artifact the host shared with this
/// computer (the host's core refuses one it revoked or did not share with it). The bytes must be the size and hash to
/// the SHA-256 the host recorded (`artifact_corrupt` otherwise), so both computers hold the same artifact or this one
/// holds none.
async fn shared_artifact(call: Call) -> Result<Reply, Fault> {
    let params: ClientRead = call.params()?;
    let id = params.id.filter(|id| artifact_id(id)).ok_or_else(|| {
        Fault::new(
            UNCODED,
            "An artifact id is art- and 32 lowercase hex digits",
        )
    })?;
    let (client, known) = by_client(params.client)?;
    let answer = client
        .request(ARTIFACT_READ_METHOD, json!({"id": id}), None)
        .await
        .map_err(|error| fault_of(error, &known))?;
    Reply::json(&checked_artifact(&id, &answer)?)
}

/// `SharedArtifactAnswer` (item-work.ts) for artifact `id`, its record's fields only, with bytes that match it.
fn checked_artifact(id: &str, answer: &Value) -> Result<Value, Fault> {
    let malformed = || Fault::new(UNCODED, "The host answered no readable artifact");
    let record = answer
        .get("artifact")
        .and_then(Value::as_object)
        .ok_or_else(malformed)?;
    let string = |key: &str| {
        record
            .get(key)
            .and_then(Value::as_str)
            .ok_or_else(malformed)
    };
    let safe = |key: &str, least: u64| {
        record
            .get(key)
            .and_then(Value::as_u64)
            .filter(|value| (least..=(1 << 53) - 1).contains(value))
            .ok_or_else(malformed)
    };
    let sha256 = string("sha256")?;
    if sha256.len() != 64
        || !sha256
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(malformed());
    }
    let artifact = json!({
        "id": string("id")?,
        "name": string("name")?,
        "sha256": sha256,
        "size": safe("size", 0)?,
        "device": string("device")?,
        "item": string("item")?,
        "generation": safe("generation", 1)?,
    });
    let data = answer
        .get("dataBase64")
        .and_then(Value::as_str)
        .ok_or_else(malformed)?;
    let corrupt = || Fault::new("artifact_corrupt", "The shared artifact arrived damaged");
    let bytes = BASE64.decode(data).map_err(|_| corrupt())?;
    let digest = crate::sha256_hex(&bytes);
    if artifact["id"] != id || artifact["size"] != bytes.len() as u64 || digest != sha256 {
        return Err(corrupt());
    }
    Ok(json!({"artifact": artifact, "dataBase64": data}))
}

pub fn register(registry: &mut Registry) {
    registry.add("remote.client.keptTabs", |call| Box::pin(kept_tabs(call)));
    registry.add("remote.client.sharedArtifact", |call| {
        Box::pin(shared_artifact(call))
    });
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
    "bot-connectors:command",
    "mail-accounts:command",
    "trackers:command",
];

/// The accounts a host's bots and schedules use (Slack apps, Google sign-ins, mailboxes, Linear) are listed for a paired
/// computer here. A bot's credential chosen there comes over `host.botConnectors.import`; a mailbox's enters in the
/// host's own window.
fn listing(channel: &str) -> Option<&'static str> {
    match channel {
        "bot-connectors:command" | "mail-accounts:command" => Some("list"),
        "trackers:command" => Some("state"),
        _ => None,
    }
}

/// The subset used by a paired page's model picker (including usage for automatic
/// routing), orchestration editor and a bot's connectors (which accounts are kept
/// there). Even an accounts-admin page cannot manage a second computer's logins
/// through the desktop relay.
pub fn web_account_channel(args: &[Value]) -> Option<&str> {
    let [request] = args else { return None };
    let device = request.get("device")?.as_str()?;
    if device.trim().is_empty() {
        return None;
    }
    let channel = request.get("channel")?.as_str()?;
    let args = request.get("args")?.as_array()?.as_slice();
    match (channel, args) {
        ("accounts:list", [] | [Value::Bool(_)])
        | ("orchestration:get", [])
        | ("orchestration:update", [Value::Object(_)])
        | ("usage:overview" | "usage:refresh" | "usage:history", [] | [Value::Object(_)]) => {
            Some(channel)
        }
        (_, [request])
            if listing(channel).is_some_and(|action| *request == json!({"action": action})) =>
        {
            Some(channel)
        }
        _ => None,
    }
}

/// `pairedAccountRequest`: a peer cannot invoke tab operations, resolve secrets, or redirect an existing key to a
/// new endpoint.
pub fn account_request(raw: &Map<String, Value>) -> Option<Value> {
    let channel = raw.get("channel")?.as_str()?;
    let args = raw.get("args")?.as_array()?;
    if !PAIRED_ACCOUNT_CHANNELS.contains(&channel) || args.len() > 1 {
        return None;
    }
    if let Some(action) = listing(channel)
        && args.first() != Some(&json!({"action": action}))
    {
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
    fn a_marker_names_its_first_code() {
        assert_eq!(marker("[unsupported] Unknown method"), Some("unsupported"));
        assert_eq!(marker("x [] y [a_b] z [c] w"), Some("a_b"));
        assert_eq!(marker("[Bad] no"), None);
    }

    /// `KeptTab`'s Zod schema as it read the host's answer, entry by entry.
    #[test]
    fn kept_tabs_keep_the_entries_that_read_as_a_kept_tab() {
        let kept = json!({"rtab": "lost", "formerRtabs": ["older"], "sessionPath": "/s/lost.jsonl", "cwd": "/w",
            "kind": "agent", "state": "running"});
        let with = |key: &str, value: Value| {
            let mut entry = kept.clone();
            entry[key] = value;
            entry
        };
        let mut titled = with("title", json!("Fix it"));
        titled["extra"] = json!(1);
        let read = kept_of(&json!({"tabs": [
            kept,
            titled,
            {"rtab": "no-session"},
            with("rtab", json!("")),
            with("rtab", json!("x".repeat(129))),
            with("formerRtabs", json!([""])),
            with("formerRtabs", json!("older")),
            with("sessionPath", json!("")),
            with("cwd", json!(null)),
            with("kind", json!("shell")),
            with("state", json!("done")),
            with("title", json!(null)),
            "not a tab",
        ]}));
        let mut titled_read = kept.clone();
        titled_read["title"] = json!("Fix it");
        assert_eq!(read, json!([kept, titled_read]));
        assert_eq!(
            kept_tab(&with("rtab", json!("가".repeat(128)))).map(|tab| tab["rtab"].clone()),
            Some(json!("가".repeat(128)))
        );
        assert_eq!(kept_of(&json!({"tabs": {}})), Value::Null);
        assert_eq!(kept_of(&Value::Null), Value::Null);
        assert_eq!(kept_of(&json!({"tabs": []})), json!([]));
    }

    fn artifact_answer(data: &[u8]) -> (String, Value) {
        let id = format!("art-{}", "c".repeat(32));
        let sha256 = crate::sha256_hex(data);
        let answer = json!({
            "artifact": {"id": id, "name": "out/r.md", "sha256": sha256, "size": data.len(), "device": "w",
                "item": "i", "generation": 1, "extra": true},
            "dataBase64": BASE64.encode(data),
        });
        (id, answer)
    }

    #[test]
    fn a_shared_artifact_reads_only_when_its_bytes_match_the_hosts_record() {
        let code = |result: Result<Value, Fault>| result.unwrap_err().code.into_owned();
        let (id, answer) = artifact_answer(b"worker result");
        let read = checked_artifact(&id, &answer).unwrap();
        assert_eq!(read["dataBase64"], answer["dataBase64"]);
        assert!(read["artifact"].get("extra").is_none());
        assert_eq!(read["artifact"]["size"], 13);

        let mut tampered = answer.clone();
        tampered["dataBase64"] = json!(BASE64.encode(b"tampered bits"));
        assert_eq!(code(checked_artifact(&id, &tampered)), "artifact_corrupt");
        let mut unpadded = answer.clone();
        unpadded["dataBase64"] =
            json!(answer["dataBase64"].as_str().unwrap().trim_end_matches('='));
        assert!(checked_artifact(&id, &unpadded).is_ok());
        let mut garbled = answer.clone();
        garbled["dataBase64"] = json!("@@@");
        assert_eq!(code(checked_artifact(&id, &garbled)), "artifact_corrupt");
        let other = format!("art-{}", "d".repeat(32));
        assert_eq!(code(checked_artifact(&other, &answer)), "artifact_corrupt");
        let mut sized = answer.clone();
        sized["artifact"]["size"] = json!(12);
        assert_eq!(code(checked_artifact(&id, &sized)), "artifact_corrupt");

        for (key, value) in [
            ("sha256", json!("ABC")),
            ("size", json!(-1)),
            ("generation", json!(0)),
            ("generation", json!(1u64 << 53)),
            ("name", json!(null)),
        ] {
            let mut bad = answer.clone();
            bad["artifact"][key] = value;
            assert_eq!(code(checked_artifact(&id, &bad)), UNCODED, "{key}");
        }
        assert_eq!(
            code(checked_artifact(
                &id,
                &json!({"artifact": answer["artifact"]})
            )),
            UNCODED
        );
        assert!(artifact_id(&id));
        for bad in [
            "../etc",
            "art-",
            &format!("art-{}", "C".repeat(32)),
            &format!("art-{}", "c".repeat(33)),
        ] {
            assert!(!artifact_id(bad), "{bad}");
        }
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
            json!({"channel": "bot-connectors:command", "args": []}),
            json!({"channel": "bot-connectors:command", "args": [{"action": "importLinear"}]}),
            json!({"channel": "mail-accounts:command", "args": [{"action": "save", "draft": {}}]}),
            json!({"channel": "trackers:command", "args": [{"action": "state", "id": "a"}]}),
        ] {
            assert_eq!(ok(raw.clone()), None, "{raw}");
        }
        for (channel, action) in [
            ("bot-connectors:command", "list"),
            ("mail-accounts:command", "list"),
            ("trackers:command", "state"),
        ] {
            assert!(ok(json!({"channel": channel, "args": [{"action": action}]})).is_some());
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
