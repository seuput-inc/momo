//! What a host announces to its devices, checked by the link's client before main acts on it (was `RemoteDevices`'
//! event branches and `#readSummaries` in `src/main/remote/devices.ts`, with `ModelWaitCountsSchema`,
//! `VersionedSummariesSchema`, `SummaryDeltaSchema`, `SharedBotsDeltaSchema`,
//! `ItemsV2Changed`, `PreviewRelayEvent` and `PortTunnelEvent`): the sessions waiting on each of its providers
//! (`host.modelWait.changed`), a change of its sessions' links (`host.sessionLinks.changed`),
//! its sidebar projects (`host.projects.changed`), the sessions it deleted
//! (`host.sessionsDeleted`), a change of its bots on the version a
//! legacy reader holds (`host.bots.changed`) and of its item feed (`host.bots.itemsV2Changed`), a managed item's check
//! (`host.item.check`, was `ItemChallenge`), its bot's post in this computer's group (`host.bots.roomPost`, was
//! `BotsRoomPostSchema`), what the members of its own group do right now (`host.bots.roomLive`), its omp updater state (`host.ompUpdate.changed`, matching `OmpUpdateStateSchema`), its
//! scheduled runs (`host.schedules.changed`), its session list change (`sessions.changed`), a tab's browser relay
//! frame (`host.previewRelay`), a tab's dev-server port tunnel frame (`host.portTunnel`), and its sessions' summaries
//! (`host.summaries`, read whole as `sessions.summaries` as the link comes up and whenever a change was made on a
//! version this computer does not hold). The sessions it deleted while the link was down are asked as the link comes up
//! (`sessions.deleted`, the answer checked by `deleted_answer`) and told as a `host.sessionsDeleted` push is.
//! Main hears each as `remote.client.notice {client, kind, data}`, a summary change only when it applies on the copy
//! held by the link. Page reads use this copy even if main has not yet received the notice.
//! The project list is checked by main with its `host.projects.command` schema. Schedules use the same decoder
//! as the command reply here. `sessions.changed` is passed on as sent (including null from an older host) for
//! `HostSessionList.hostChanged`. The bots' version is the core's bots mirror's (`bots_share.rs`), not the link's.

use serde_json::{Map, Value, json};

/// The sessions waiting on each provider on the host changed (`MODEL_WAIT_EVENT`, app-protocol.ts): `{ counts }`.
pub const MODEL_WAIT_EVENT: &str = "host.modelWait.changed";
/// A session's links on the host changed (`SESSION_LINKS_EVENT`; no data).
pub const SESSION_LINKS_EVENT: &str = "host.sessionLinks.changed";
/// The host's session summaries changed (`SUMMARIES_EVENT`: a `SummaryDelta`); `sessions.summaries {}` answers the
/// whole set (`VersionedSummaries`).
pub const SUMMARIES_EVENT: &str = "host.summaries";
pub const SUMMARIES_METHOD: &str = "sessions.summaries";

/// No account data travels in this notice. The receiver identifies the host by its link.
pub const ACCOUNTS_EVENT: &str = "host.accounts.changed";
/// Sent only to a link subscribed to this binding and still allowed to read it.
pub const HOME_REPO_EVENT: &str = "host.homeRepo.changed";
/// Wakes the native binding exchange. Repository metadata never travels as an event.
pub(super) const HOME_BINDING_CHANGED: &str = "homeRepo.binding.changed";
/// The host's sidebar project list changed (`PROJECTS_EVENT`: a `SidebarProjectsState`, checked by main).
pub const PROJECTS_EVENT: &str = "host.projects.changed";
/// Sessions the host deleted (`SESSIONS_DELETED_EVENT`: `{ paths, backend? }`).
pub const SESSIONS_DELETED_EVENT: &str = "host.sessionsDeleted";
/// What a legacy reader lists of the host's bots changed (`BOTS_EVENT`: a `SharedBotsDelta`).
pub const BOTS_EVENT: &str = "host.bots.changed";
/// The host's item feed changed (`ITEMS_V2_CHANGED`: `{ protocol: 2 }`).
pub const ITEMS_V2_CHANGED: &str = "host.bots.itemsV2Changed";

/// The host asks whether this computer, an item's owner, grants its managed worker (`host.item.check`: `{ request,
/// tab, check }`); main answers `host.item.verdict`.
pub const ITEM_CHECK_EVENT: &str = "host.item.check";
/// The host's bot posted in this computer's group (`{ room, bot, text, id, mailId?, said?, uiMessages?, uiOffsets? }`).
pub const BOTS_ROOM_EVENT: &str = "host.bots.roomPost";
/// The same byte limit as one momo_ui call. The receiving service checks the catalog and references.
pub const ROOM_UI_MAX_BYTES: usize = 256 * 1024;
/// What the members of a group on the host do right now, for a computer that asked for that room (`ROOM_LIVE_EVENT`:
/// `{ room, reset?, live?: [{ bot, tabId, phase, tool?, at, text }], ended?: [bot] }`).
pub const ROOM_LIVE_EVENT: &str = "host.bots.roomLive";
/// The host's session list changed (`SESSIONS_CHANGED_EVENT`: a `DeltaEvent` or null from an older host).
pub const SESSIONS_CHANGED_EVENT: &str = "sessions.changed";
/// The host's omp updater state changed (`OMP_UPDATE_EVENT`: `OmpUpdateState`).
pub const OMP_UPDATE_EVENT: &str = "host.ompUpdate.changed";
/// The host's scheduled runs changed (`SCHEDULES_EVENT`: `SchedulesState`).
pub const SCHEDULES_EVENT: &str = "host.schedules.changed";
/// A frame or close from a host tab's browser relay (`PREVIEW_RELAY_EVENT`: `PreviewRelayEvent`).
pub const PREVIEW_RELAY_EVENT: &str = "host.previewRelay";
/// Bytes or close from a host tab's dev-server port tunnel (`PORT_TUNNEL_EVENT`: `PortTunnelEvent`).
pub const PORT_TUNNEL_EVENT: &str = "host.portTunnel";
/// Which of the given session paths the host deleted (`SESSIONS_DELETED_METHOD`: `{ paths }` → `{ paths }`), at most
/// `SESSIONS_DELETED_MAX_PATHS` a read.
pub const SESSIONS_DELETED_METHOD: &str = "sessions.deleted";
pub const SESSIONS_DELETED_MAX_PATHS: usize = 2000;

/// The host's plain notices, which the client takes off the link whether or not they read well.
pub const NOTICES: [&str; 17] = [
    ACCOUNTS_EVENT,
    HOME_REPO_EVENT,
    HOME_BINDING_CHANGED,
    super::home_binding::ROLE_CHANGED,
    MODEL_WAIT_EVENT,
    SESSION_LINKS_EVENT,
    PROJECTS_EVENT,
    SESSIONS_DELETED_EVENT,
    BOTS_EVENT,
    ITEMS_V2_CHANGED,
    ITEM_CHECK_EVENT,
    BOTS_ROOM_EVENT,
    ROOM_LIVE_EVENT,
    SESSIONS_CHANGED_EVENT,
    OMP_UPDATE_EVENT,
    PREVIEW_RELAY_EVENT,
    PORT_TUNNEL_EVENT,
];

/// Decode only the schedule data carried in this frame, as for the same host's command reply.
pub(super) fn schedules(frame: &[u8]) -> Option<Value> {
    super::schedules::Method::Command.wire_reply(frame, "data")
}

/// What main is told of one of the host's plain notices: `(kind, data)`. None: not one of them, or malformed, so main
/// hears nothing of it.
pub fn notice(event: &str, data: &Value) -> Option<(&'static str, Value)> {
    match event {
        MODEL_WAIT_EVENT => model_wait(data).map(|counts| ("modelWait", json!({"counts": counts}))),
        ACCOUNTS_EVENT if data.is_null() => Some(("accounts", Value::Null)),
        HOME_REPO_EVENT if home_repo_change(data) => Some(("homeRepo", data.clone())),
        super::home_binding::ROLE_CHANGED if data.is_null() => Some(("roles", Value::Null)),
        HOME_BINDING_CHANGED if data.is_null() => Some(("homeBinding", Value::Null)),
        SESSION_LINKS_EVENT => Some(("sessionLinks", Value::Null)),
        PROJECTS_EVENT => data.is_object().then(|| ("projects", data.clone())),
        SESSIONS_DELETED_EVENT => sessions_deleted(data).map(|data| ("sessionsDeleted", data)),
        BOTS_EVENT => bots_delta(data).then(|| ("bots", data.clone())),
        ITEMS_V2_CHANGED => items_changed(data).then_some(("itemsV2", Value::Null)),
        ITEM_CHECK_EVENT => item_check(data).map(|data| ("itemCheck", data)),
        BOTS_ROOM_EVENT => room_post(data).map(|data| ("botsRoom", data)),
        ROOM_LIVE_EVENT => room_live(data).map(|data| ("roomLive", data)),
        SESSIONS_CHANGED_EVENT => Some(("sessionsChanged", data.clone())),
        OMP_UPDATE_EVENT => omp_update(data).map(|data| ("ompUpdate", data)),
        PREVIEW_RELAY_EVENT => preview_relay(data).map(|data| ("previewRelay", data)),
        PORT_TUNNEL_EVENT => port_tunnel(data).map(|data| ("portTunnel", data)),
        _ => None,
    }
}

/// Metadata shared with the paired web connection. Neither the host identity,
/// document text nor a Git error message is accepted from the wire.
pub(crate) fn home_repo_change(event: &Value) -> bool {
    let Some(data) = event.as_object() else {
        return false;
    };
    let digest = |field: &str, len: usize| {
        data.get(field)
            .and_then(Value::as_str)
            .is_some_and(|s| hex(s, len))
    };
    let error = data.get("error");
    data.len() == 6 + usize::from(error.is_some())
        && digest("binding", 64)
        && data
            .get("generation")
            .and_then(Value::as_u64)
            .is_some_and(|n| n > 0)
        && (data.get("head") == Some(&Value::Null) || digest("head", 40))
        && matches!(
            data.get("sync").and_then(Value::as_str),
            Some("clean" | "pending" | "offline" | "conflict" | "blocked")
        )
        && data.get("pendingProposals").is_some_and(Value::is_u64)
        && data.get("indexReady").is_some_and(Value::is_boolean)
        && error.is_none_or(|e| e.as_str().is_some_and(home_repo_error))
}

pub(super) fn home_repo_error(code: &str) -> bool {
    matches!(
        code,
        "not_connected"
            | "auth_required"
            | "forbidden"
            | "offline"
            | "index_rebuilding"
            | "revision_conflict"
            | "invalid_path"
            | "secret_detected"
            | "too_large"
            | "remote_rejected"
            | "disk_full"
            | "curator_busy"
    )
}

/// `{ paths, backend? }` (`SessionsDeletedReply`): the paths that name a session; None when none does. `backend` as
/// sent, which main reads as a backend id (an unreadable one records the path's tombstone, as an older host's push).
fn sessions_deleted(data: &Value) -> Option<Value> {
    let paths: Vec<&Value> = data
        .get("paths")?
        .as_array()?
        .iter()
        .filter(|path| path.as_str().is_some_and(|path| !path.is_empty()))
        .collect();
    if paths.is_empty() {
        return None;
    }
    let mut told = json!({"paths": paths});
    if let Some(backend) = data.get("backend").filter(|backend| !backend.is_null()) {
        told["backend"] = backend.clone();
    }
    Some(told)
}

/// A `sessions.deleted` answer (`SessionsDeletedReply`): the paths it names, the ones that are not a path left out.
/// None: not an answer, so nothing it read is told.
pub fn deleted_answer(data: &Value) -> Option<Vec<String>> {
    let paths = data.get("paths")?.as_array()?;
    Some(
        paths
            .iter()
            .filter_map(Value::as_str)
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

/// `{ request, tab, check: { item, generation, session, mail? } }` (`ItemChallenge`, item-work.ts), only those fields:
/// `request` a UUID, `tab` `item-` and 32 hex digits, `item` 1 to 200 units, `generation` a positive safe integer,
/// `session` 1 to 32768 units, `mail` absent, null or `{ key: 1 to 2048 units, fingerprint: 64 hex digits }`.
fn item_check(data: &Value) -> Option<Value> {
    let request = data.get("request")?.as_str().filter(|id| is_uuid(id))?;
    let tab = data
        .get("tab")?
        .as_str()
        .filter(|tab| tab.strip_prefix("item-").is_some_and(|key| hex(key, 32)))?;
    let check = data.get("check")?;
    let item = check.get("item").filter(|item| filled(Some(item), 200))?;
    let generation = check
        .get("generation")
        .filter(|n| n.as_f64().is_some_and(|n| n > 0.0 && is_int(n)))?;
    let session = check
        .get("session")
        .filter(|session| filled(Some(session), 32_768))?;
    let mut checked = json!({"item": item, "generation": generation, "session": session});
    match check.get("mail") {
        None => {}
        Some(Value::Null) => checked["mail"] = Value::Null,
        Some(mail) => {
            let key = mail.get("key").filter(|key| filled(Some(key), 2048))?;
            let fingerprint = mail
                .get("fingerprint")
                .filter(|print| print.as_str().is_some_and(|print| hex(print, 64)))?;
            checked["mail"] = json!({"key": key, "fingerprint": fingerprint});
        }
    }
    Some(json!({"request": request, "tab": tab, "check": checked}))
}

/// Validate optional card positions for a notice, a collected post or a group snapshot.
/// Each envelope has one position in the original text. Never split a surrogate pair.
pub fn room_ui_offsets(post: &Value) -> Option<Vec<usize>> {
    let offsets = post["uiOffsets"].as_array()?;
    if offsets.is_empty() || offsets.len() != post["uiMessages"].as_array()?.len() {
        return None;
    }
    let mut chars = post["text"].as_str()?.chars();
    let mut at = 0;
    offsets
        .iter()
        .map(|value| {
            let offset = usize::try_from(value.as_u64()?).ok()?;
            while at < offset {
                at += chars.next()?.len_utf16();
            }
            (at == offset).then_some(offset)
        })
        .collect()
}

/// `mailId` is the question it answers, `said` `elsewhere` or `unasked` that it answers none.
/// Only a question's answer can carry cards. A bad card does not cost the post its text.
fn room_post(data: &Value) -> Option<Value> {
    let field = |key: &str, max: usize| data.get(key).filter(|value| filled(Some(value), max));
    let ui = data.get("uiMessages").filter(|messages| {
        data.get("mailId").is_some()
            && messages
                .as_array()
                .is_some_and(|list| !list.is_empty() && list.iter().all(Value::is_object))
            && messages.to_string().len() <= ROOM_UI_MAX_BYTES
    });
    let text = data.get("text")?.as_str()?;
    if units(text) > 20_000 || (text.is_empty() && ui.is_none()) {
        return None;
    }
    let mut post = json!({
        "room": field("room", 200)?,
        "bot": field("bot", 200)?,
        "text": text,
        "id": field("id", 200)?,
    });
    if data.get("mailId").is_some() {
        post["mailId"] = field("mailId", 200)?.clone();
    }
    if let Some(messages) = ui {
        post["uiMessages"] = messages.clone();
        if let Some(offsets) = room_ui_offsets(data) {
            post["uiOffsets"] = json!(offsets);
        }
    }
    if let Some(said) = data.get("said") {
        post["said"] = (said == "elsewhere" || said == "unasked").then(|| said.clone())?;
    }
    Some(post)
}

/// `RoomLiveChange` (bots.ts), only those fields: a member's text is a part of one post.
fn room_live(data: &Value) -> Option<Value> {
    let named = |value: &Value, max: usize| filled(Some(value), max).then(|| value.clone());
    let mut told = json!({"room": named(&data["room"], 200)?});
    if let Some(reset) = data.get("reset") {
        told["reset"] = json!(reset.as_bool()?);
    }
    if let Some(suggestion) = data.get("suggestion") {
        told["suggestion"] = if suggestion.is_null() {
            Value::Null
        } else {
            let seq = suggestion["seq"].as_u64()?;
            let rows = suggestion["candidates"]
                .as_array()
                .filter(|rows| rows.len() <= 3)?;
            // Up to 60 characters, including supplementary Unicode scalars.
            let candidates: Option<Vec<_>> = rows.iter().map(|row| named(row, 120)).collect();
            json!({"seq": seq, "candidates": candidates?})
        };
    }
    if let Some(live) = data.get("live") {
        let row = |row: &Value| {
            let text = row["text"].as_str().filter(|text| units(text) <= 100_000)?;
            let phase = row["phase"]
                .as_str()
                .filter(|phase| matches!(*phase, "thinking" | "tool" | "writing"))?;
            let mut shown = json!({
                "bot": named(&row["bot"], 200)?, "tabId": named(&row["tabId"], 1024)?, "phase": phase,
                "at": row["at"].as_u64()?, "text": text,
            });
            if let Some(tool) = row.get("tool") {
                shown["tool"] = named(tool, 200)?;
            }
            Some(shown)
        };
        let rows: Option<Vec<Value>> = live.as_array()?.iter().map(row).collect();
        told["live"] = Value::Array(rows?);
    }
    if let Some(ended) = data.get("ended") {
        let bots: Option<Vec<Value>> = ended.as_array()?.iter().map(|b| named(b, 200)).collect();
        told["ended"] = Value::Array(bots?);
    }
    Some(told)
}

/// `OmpUpdateState` (`OmpUpdateStateSchema`), only those fields.
pub(super) fn omp_update(data: &Value) -> Option<Value> {
    let obj = data.as_object()?;
    let nullable_str = |key: &str| {
        obj.get(key)
            .filter(|value| value.is_null() || value.is_string())
    };
    let enabled = obj.get("enabled")?.as_bool()?;
    let scheduled = obj.get("scheduled")?.as_bool()?;
    let phase = obj
        .get("phase")?
        .as_str()
        .filter(|phase| matches!(*phase, "idle" | "checking" | "updating"))?;
    let installed = nullable_str("installed")?;
    let latest = nullable_str("latest")?;
    let checked_at = obj
        .get("checkedAt")
        .filter(|value| value.is_null() || value.is_number())?;
    let updated_to = nullable_str("updatedTo")?;
    let failure = match obj.get("failure")? {
        Value::Null => Value::Null,
        failure => {
            let reason = failure.get("reason")?.as_str().filter(|reason| {
                matches!(
                    *reason,
                    "check" | "install" | "not-updated" | "unusable" | "cancelled"
                )
            })?;
            let mut out = json!({"reason": reason});
            if let Some(detail) = failure.get("detail") {
                out["detail"] = json!(detail.as_str()?);
            }
            out
        }
    };
    let mut told = json!({
        "enabled": enabled,
        "scheduled": scheduled,
        "phase": phase,
        "installed": installed,
        "latest": latest,
        "checkedAt": checked_at,
        "updatedTo": updated_to,
        "failure": failure,
    });
    if let Some(tested) = obj.get("tested") {
        told["tested"] = json!(tested.as_str()?);
    }
    if let Some(verified) = obj.get("verified") {
        let items = verified.as_array()?;
        if !items.iter().all(Value::is_string) {
            return None;
        }
        told["verified"] = verified.clone();
    }
    match obj.get("held") {
        None => {}
        Some(Value::Null) => told["held"] = Value::Null,
        Some(held) => {
            let version = held.get("version")?.as_str()?;
            let reason = held.get("reason")?.as_str().filter(|reason| {
                matches!(
                    *reason,
                    "verifying" | "failed" | "untested" | "untested-major"
                )
            })?;
            let mut out = json!({"version": version, "reason": reason});
            if let Some(since) = held.get("since") {
                out["since"] = json!(since.as_str()?);
            }
            told["held"] = out;
        }
    }
    if let Some(taken) = obj.get("stockAutoTaken") {
        told["stockAutoTaken"] = json!(taken.as_bool()?);
    }
    Some(told)
}

/// `{ kind: "message", rtab, data }` or `{ kind: "close", rtab }` (`PreviewRelayEvent`): `rtab` 1 to 128 UTF-16 units;
/// only those fields.
fn preview_relay(data: &Value) -> Option<Value> {
    let kind = data.get("kind")?.as_str()?;
    let rtab = data.get("rtab").filter(|tab| filled(Some(tab), 128))?;
    match kind {
        "message" => {
            let text = data.get("data")?.as_str()?;
            Some(json!({"kind": "message", "rtab": rtab, "data": text}))
        }
        "close" => Some(json!({"kind": "close", "rtab": rtab})),
        _ => None,
    }
}

/// `{ kind: "data", conn, data }` or `{ kind: "close", conn }` (`PortTunnelEvent`): `conn` a positive safe integer;
/// only those fields.
fn port_tunnel(data: &Value) -> Option<Value> {
    let kind = data.get("kind")?.as_str()?;
    let conn = data
        .get("conn")
        .filter(|n| n.as_f64().is_some_and(|n| n > 0.0 && is_int(n)))?;
    match kind {
        "data" => {
            let text = data.get("data")?.as_str()?;
            Some(json!({"kind": "data", "conn": conn, "data": text}))
        }
        "close" => Some(json!({"kind": "close", "conn": conn})),
        _ => None,
    }
}

/// `len` lowercase hex digits.
fn hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// An RFC 9562 UUID as zod's `uuid()` takes one: 8-4-4-4-12 hex digits of version 1 to 8 and variant 10, or the nil or
/// max UUID.
pub(super) fn is_uuid(id: &str) -> bool {
    if id == "00000000-0000-0000-0000-000000000000" || id == "ffffffff-ffff-ffff-ffff-ffffffffffff"
    {
        return true;
    }
    let parts: Vec<&str> = id.split('-').collect();
    parts.len() == 5
        && parts
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(part, len)| part.len() == len && part.bytes().all(|b| b.is_ascii_hexdigit()))
        && matches!(parts[2].as_bytes()[0], b'1'..=b'8')
        && matches!(
            parts[3].as_bytes()[0],
            b'8' | b'9' | b'a' | b'b' | b'A' | b'B'
        )
}

/// `{ base, version, set: { bots, items }, remove: { bots, items } }` (`SharedBotsDeltaSchema`): every row set has a
/// string id and every one removed is an id; other fields are kept as sent, and the core's mirror checks every row.
fn bots_delta(data: &Value) -> bool {
    let rows = |part: &str, check: &dyn Fn(&Value) -> bool| {
        data.get(part).is_some_and(|part| {
            ["bots", "items"].iter().all(|list| {
                part.get(list)
                    .and_then(Value::as_array)
                    .is_some_and(|rows| rows.iter().all(check))
            })
        })
    };
    data.is_object()
        && filled(data.get("base"), usize::MAX)
        && filled(data.get("version"), usize::MAX)
        && rows("set", &|row| {
            row.is_object() && row.get("id").is_some_and(Value::is_string)
        })
        && rows("remove", &Value::is_string)
}

/// The link identifies the host. Only the protocol matters for invalidation.
fn items_changed(data: &Value) -> bool {
    data.get("protocol").and_then(Value::as_f64) == Some(2.0)
}

/// `{ counts: { [provider]: non-negative integer } }` (`ModelWaitCountsSchema`): the counts as sent.
fn model_wait(data: &Value) -> Option<Map<String, Value>> {
    let counts = data.get("counts")?.as_object()?;
    counts
        .values()
        .all(|count| count.as_f64().is_some_and(|n| n >= 0.0 && is_int(n)))
        .then(|| counts.clone())
}

/// The version of the host's summaries this computer holds, as the link's client keeps it; empty while it is down.
#[derive(Default, PartialEq, Debug)]
pub struct Summaries {
    version: Option<String>,
    by_path: Map<String, Value>,
}

/// What a summary change from the host does to the copy held here.
#[derive(Debug, PartialEq)]
pub enum Change {
    /// Main applies it: the change as checked (a delta on the held version, or the whole set).
    Tell(Value),
    /// A delta on a version not held: this computer missed one, so it reads the whole set.
    ReadWhole,
    /// Malformed, or a whole set older than the one held.
    Nothing,
}

impl Summaries {
    pub(super) fn snapshot(&self) -> Value {
        match &self.version {
            Some(version) => {
                json!({"version":version,"sessions":self.by_path.values().collect::<Vec<_>>()})
            }
            None => Value::Null,
        }
    }

    // Match applySummaryChange in the renderer. Replacing a path keeps its
    // position, while removing it and setting it again appends it.
    fn set(&mut self, rows: &Value) {
        for row in rows.as_array().into_iter().flatten() {
            if let Some(path) = row["sessionPath"].as_str() {
                self.by_path.insert(path.into(), row.clone());
            }
        }
    }

    /// A `host.summaries` push (`SummaryDeltaSchema`).
    pub fn delta(&mut self, data: &Value) -> Change {
        let Some(delta) = delta(data) else {
            return Change::Nothing;
        };
        if self.version.as_deref() != delta["base"].as_str() {
            return Change::ReadWhole;
        }
        for path in delta["remove"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            self.by_path.shift_remove(path);
        }
        self.set(&delta["set"]);
        self.version = delta["version"].as_str().map(str::to_owned);
        Change::Tell(delta)
    }

    /// A `sessions.summaries` answer (`VersionedSummariesSchema`): kept unless it is older than the set held (a read
    /// that crossed a newer push).
    pub fn whole(&mut self, data: &Value) -> Change {
        let Some(whole) = whole(data) else {
            return Change::Nothing;
        };
        let version = whole["version"].as_str().unwrap_or_default();
        if self
            .version
            .as_deref()
            .is_some_and(|held| older_version(version, held))
        {
            return Change::Nothing;
        }
        self.by_path.clear();
        self.set(&whole["sessions"]);
        self.version = Some(version.to_owned());
        Change::Tell(whole)
    }
}

/// Session list and summary versions (`epoch.n`) are ordered only within the same run.
pub fn older_version(a: &str, b: &str) -> bool {
    let (epoch_a, n_a) = split(a);
    let (epoch_b, n_b) = split(b);
    epoch_a == epoch_b && matches!((n_a, n_b), (Some(x), Some(y)) if x < y)
}

/// A version's epoch and number as `Number(...)` reads it (blank: 0; absent or not a number: none).
fn split(version: &str) -> (&str, Option<f64>) {
    let mut parts = version.split('.');
    let epoch = parts.next().unwrap_or_default();
    let n = parts.next().and_then(|n| {
        let n = n.trim();
        if n.is_empty() {
            Some(0.0)
        } else {
            n.parse().ok()
        }
    });
    (epoch, n)
}

/// `{ version, sessions }`, every session a summary; None otherwise.
fn whole(data: &Value) -> Option<Value> {
    let version = data.get("version")?.as_str()?;
    let sessions = summaries(data.get("sessions")?)?;
    Some(json!({"version": version, "sessions": sessions}))
}

/// `{ base, version, set, remove }`, every one set a summary and every one removed a path; None otherwise.
fn delta(data: &Value) -> Option<Value> {
    let base = data.get("base")?.as_str()?;
    let version = data.get("version")?.as_str()?;
    let set = summaries(data.get("set")?)?;
    let remove = data.get("remove")?.as_array()?;
    if !remove.iter().all(Value::is_string) {
        return None;
    }
    Some(json!({"base": base, "version": version, "set": set, "remove": remove}))
}

fn summaries(list: &Value) -> Option<&Vec<Value>> {
    let list = list.as_array()?;
    list.iter().all(is_summary).then_some(list)
}

/// One `SessionSummary` as it crosses the link (`SessionSummarySchema`; fields it does not name kept as sent).
fn is_summary(summary: &Value) -> bool {
    let Some(summary) = summary.as_object() else {
        return false;
    };
    let field = |key: &str| summary.get(key);
    let optional = |key: &str, check: &dyn Fn(&Value) -> bool| field(key).is_none_or(check);
    filled(field("sessionPath"), usize::MAX)
        && filled(field("tabId"), usize::MAX)
        && field("cwd").is_some_and(Value::is_string)
        && one_of(field("kind"), &["agent", "chat"])
        && one_of(
            field("status"),
            &[
                "asleep",
                "starting",
                "ready",
                "running",
                "exited",
                "error",
                "restarting",
                "waiting",
            ],
        )
        && optional("title", &Value::is_string)
        && optional("autoTitle", &Value::is_string)
        && optional("ask", &|ask| one_of(Some(ask), &["input", "approval"]))
        && optional("requests", &|requests| {
            requests
                .as_array()
                .is_some_and(|requests| requests.iter().all(is_request))
        })
        && field("agents")
            .and_then(Value::as_array)
            .is_some_and(|agents| agents.iter().all(is_agent))
}

fn is_request(request: &Value) -> bool {
    filled(request.get("id"), 512)
        && one_of(request.get("kind"), &["input", "approval"])
        && request
            .get("label")
            .and_then(Value::as_str)
            .is_some_and(|label| units(label) <= 240)
        && request
            .get("askedAt")
            .and_then(Value::as_f64)
            .is_some_and(|at| at >= 0.0 && is_int(at))
}

fn is_agent(agent: &Value) -> bool {
    filled(agent.get("id"), usize::MAX)
        && agent.get("index").is_some_and(Value::is_number)
        && agent.get("agent").is_some_and(Value::is_string)
        && agent.get("status").is_some_and(Value::is_string)
        && agent.get("startedAt").is_some_and(Value::is_number)
}

/// A string of 1 to `max` UTF-16 units, as zod's `min(1).max(max)` counts them.
fn filled(value: Option<&Value>, max: usize) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| !text.is_empty() && units(text) <= max)
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

fn one_of(value: Option<&Value>, names: &[&str]) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|name| names.contains(&name))
}

/// A safe integer, as zod's `int()` takes one.
fn is_int(n: f64) -> bool {
    n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(path: &str) -> Value {
        json!({
            "sessionPath": path, "tabId": "t1", "cwd": "/w", "kind": "agent", "status": "running",
            "requests": [{"id": "r1", "kind": "input", "label": "Pick", "askedAt": 5}],
            "agents": [{"id": "a1", "index": 0, "agent": "task", "status": "running", "startedAt": 1.5, "kept": 1}],
            "extra": "kept",
        })
    }

    #[test]
    fn passes_on_a_hosts_plain_notices_and_drops_malformed_counts() {
        assert!(NOTICES.contains(&ACCOUNTS_EVENT));
        assert_eq!(
            notice(ACCOUNTS_EVENT, &Value::Null),
            Some(("accounts", Value::Null))
        );
        assert_eq!(notice(ACCOUNTS_EVENT, &json!({"device":"other"})), None);
        assert_eq!(
            notice(
                MODEL_WAIT_EVENT,
                &json!({"counts": {"anthropic": 2, "openai": 0}})
            ),
            Some((
                "modelWait",
                json!({"counts": {"anthropic": 2, "openai": 0}})
            ))
        );
        for counts in [
            json!({"anthropic": -1}),
            json!({"anthropic": 1.5}),
            json!({"anthropic": "2"}),
        ] {
            assert_eq!(notice(MODEL_WAIT_EVENT, &json!({"counts": counts})), None);
        }
        assert_eq!(notice(MODEL_WAIT_EVENT, &json!({})), None);
        assert_eq!(
            notice(SESSION_LINKS_EVENT, &json!({})),
            Some(("sessionLinks", Value::Null))
        );
        assert!(!NOTICES.contains(&"host.unknown.event"));
    }

    #[test]
    fn checks_sessions_omp_update_schedules_relay_and_port_tunnel_notices() {
        let delta = json!({"base": "1", "version": "2", "set": [], "remove": []});
        assert_eq!(
            notice(SESSIONS_CHANGED_EVENT, &delta),
            Some(("sessionsChanged", delta))
        );
        assert_eq!(
            notice(SESSIONS_CHANGED_EVENT, &Value::Null),
            Some(("sessionsChanged", Value::Null))
        );

        let update = json!({
            "enabled": true,
            "scheduled": false,
            "phase": "idle",
            "installed": "19.2.0",
            "latest": "19.3.0",
            "checkedAt": 1700000000000i64,
            "updatedTo": null,
            "failure": {"reason": "check", "detail": "offline", "extra": 1},
            "tested": "19.2.0",
            "verified": ["19.2.0"],
            "held": {"version": "19.3.0", "reason": "verifying", "since": "2026-12-10T00:00:00Z", "x": 2},
            "stockAutoTaken": true,
            "unknown": "dropped",
        });
        assert_eq!(
            notice(OMP_UPDATE_EVENT, &update),
            Some((
                "ompUpdate",
                json!({
                    "enabled": true,
                    "scheduled": false,
                    "phase": "idle",
                    "installed": "19.2.0",
                    "latest": "19.3.0",
                    "checkedAt": 1700000000000i64,
                    "updatedTo": null,
                    "failure": {"reason": "check", "detail": "offline"},
                    "tested": "19.2.0",
                    "verified": ["19.2.0"],
                    "held": {"version": "19.3.0", "reason": "verifying", "since": "2026-12-10T00:00:00Z"},
                    "stockAutoTaken": true,
                })
            ))
        );
        let mut minimal = json!({
            "enabled": false,
            "scheduled": false,
            "phase": "checking",
            "installed": null,
            "latest": null,
            "checkedAt": null,
            "updatedTo": null,
            "failure": null,
            "held": null,
        });
        assert_eq!(
            notice(OMP_UPDATE_EVENT, &minimal),
            Some(("ompUpdate", minimal.clone()))
        );
        minimal.as_object_mut().unwrap().remove("held");
        assert!(
            notice(OMP_UPDATE_EVENT, &minimal)
                .unwrap()
                .1
                .get("held")
                .is_none()
        );
        for (key, value) in [
            ("enabled", json!("yes")),
            ("phase", json!("downloading")),
            ("installed", json!(1)),
            ("checkedAt", json!("now")),
            ("failure", json!({"reason": "boom"})),
            ("failure", json!({"reason": "check", "detail": null})),
            ("tested", json!(null)),
            ("verified", json!([1])),
            ("held", json!({"version": "19.3.0", "reason": "unknown"})),
            (
                "held",
                json!({"version": "19.3.0", "reason": "failed", "since": 1}),
            ),
            ("stockAutoTaken", json!(null)),
        ] {
            let mut bad = update.clone();
            bad[key] = value;
            assert_eq!(notice(OMP_UPDATE_EVENT, &bad), None, "{bad}");
        }

        assert_eq!(
            notice(
                PREVIEW_RELAY_EVENT,
                &json!({"kind": "message", "rtab": "t1", "data": "{}", "extra": 1})
            ),
            Some((
                "previewRelay",
                json!({"kind": "message", "rtab": "t1", "data": "{}"})
            ))
        );
        assert_eq!(
            notice(
                PREVIEW_RELAY_EVENT,
                &json!({"kind": "close", "rtab": "t1", "extra": 1})
            ),
            Some(("previewRelay", json!({"kind": "close", "rtab": "t1"})))
        );
        for bad in [
            json!({"kind": "message", "rtab": "", "data": "x"}),
            json!({"kind": "message", "rtab": "x".repeat(129), "data": "x"}),
            json!({"kind": "message", "rtab": "t1"}),
            json!({"kind": "open", "rtab": "t1"}),
        ] {
            assert_eq!(notice(PREVIEW_RELAY_EVENT, &bad), None, "{bad}");
        }

        assert_eq!(
            notice(
                PORT_TUNNEL_EVENT,
                &json!({"kind": "data", "conn": 7, "data": "YWJj", "extra": 1})
            ),
            Some((
                "portTunnel",
                json!({"kind": "data", "conn": 7, "data": "YWJj"})
            ))
        );
        assert_eq!(
            notice(
                PORT_TUNNEL_EVENT,
                &json!({"kind": "close", "conn": 7, "extra": 1})
            ),
            Some(("portTunnel", json!({"kind": "close", "conn": 7})))
        );
        for bad in [
            json!({"kind": "data", "conn": 0, "data": "x"}),
            json!({"kind": "data", "conn": 1.5, "data": "x"}),
            json!({"kind": "data", "conn": 1}),
            json!({"kind": "open", "conn": 1}),
        ] {
            assert_eq!(notice(PORT_TUNNEL_EVENT, &bad), None, "{bad}");
        }
    }

    #[test]
    fn checks_projects_deletes_and_bots_notices() {
        let projects = json!({"projects": [], "removed": []});
        assert_eq!(
            notice(PROJECTS_EVENT, &projects),
            Some(("projects", projects))
        );
        assert_eq!(notice(PROJECTS_EVENT, &json!([])), None);

        assert_eq!(
            notice(
                SESSIONS_DELETED_EVENT,
                &json!({"paths": ["/s/a", "", 3], "backend": {"kind": "codex"}})
            ),
            Some((
                "sessionsDeleted",
                json!({"paths": ["/s/a"], "backend": {"kind": "codex"}})
            ))
        );
        assert_eq!(
            notice(SESSIONS_DELETED_EVENT, &json!({"paths": ["", 1]})),
            None
        );
        assert_eq!(
            notice(SESSIONS_DELETED_EVENT, &json!({"paths": "/s"})),
            None
        );

        let delta = json!({
            "base": "v1", "version": "v2", "legacyOnly": true,
            "set": {"bots": [{"id": "b", "name": "x"}], "items": []},
            "remove": {"bots": [], "items": ["i"]},
        });
        assert_eq!(notice(BOTS_EVENT, &delta), Some(("bots", delta.clone())));
        for (key, value) in [
            ("base", json!("")),
            ("set", json!({"bots": [{"id": 1}], "items": []})),
            ("remove", json!({"bots": [], "items": [2]})),
            ("remove", json!({"bots": []})),
        ] {
            let mut bad = delta.clone();
            bad[key] = value;
            assert_eq!(notice(BOTS_EVENT, &bad), None, "{bad}");
        }

        assert_eq!(
            notice(ITEMS_V2_CHANGED, &json!({"protocol": 2})),
            Some(("itemsV2", Value::Null))
        );
        assert_eq!(
            notice(
                ITEMS_V2_CHANGED,
                &json!({"protocol": 2, "device": "other", "revision": 9})
            ),
            Some(("itemsV2", Value::Null))
        );
        for bad in [
            json!({"protocol": 1}),
            json!({"protocol": "2"}),
            json!(null),
        ] {
            assert_eq!(notice(ITEMS_V2_CHANGED, &bad), None);
        }
    }

    #[test]
    fn checks_what_a_groups_members_do_down_to_its_fields() {
        let row =
            json!({"bot": "b", "tabId": "t", "phase": "tool", "tool": "read", "at": 3, "text": ""});
        let mut extra = json!({"room": "r", "reset": true, "live": [row], "device": "other"});
        extra["live"][0]["cwd"] = json!("/private");
        assert_eq!(
            notice(ROOM_LIVE_EVENT, &extra),
            Some((
                "roomLive",
                json!({"room": "r", "reset": true, "live": [row]})
            ))
        );
        for suggestion in [
            json!({"seq":3,"candidates":["Review the result"]}),
            Value::Null,
        ] {
            let data = json!({"room":"r","suggestion":suggestion});
            assert_eq!(notice(ROOM_LIVE_EVENT, &data), Some(("roomLive", data)));
        }
        let ended = json!({"room": "r", "ended": ["b"]});
        assert_eq!(
            notice(ROOM_LIVE_EVENT, &ended),
            Some(("roomLive", ended.clone()))
        );
        for (key, value) in [
            ("room", json!("")),
            ("reset", json!(1)),
            ("live", json!([{"bot": "b"}])),
            ("live", json!("x")),
            ("ended", json!([1])),
            (
                "suggestion",
                json!({"seq":1,"candidates":["a","b","c","d"]}),
            ),
            ("suggestion", json!({"seq":1,"candidates":[{}]})),
        ] {
            let mut bad = extra.clone();
            bad[key] = value;
            assert_eq!(notice(ROOM_LIVE_EVENT, &bad), None, "{bad}");
        }
    }

    #[test]
    fn checks_an_item_check_and_a_room_post_down_to_their_fields() {
        let challenge = json!({
            "request": "123e4567-e89b-42d3-a456-426614174000",
            "tab": format!("item-{}", "a".repeat(32)),
            "check": {
                "item": "i1", "generation": 3, "session": "/s/a.jsonl", "x": 1,
                "mail": {"key": "k", "fingerprint": "f".repeat(64), "y": 2},
            },
            "z": 3,
        });
        let Some(("itemCheck", told)) = notice(ITEM_CHECK_EVENT, &challenge) else {
            panic!("a well-formed check is told")
        };
        assert_eq!(
            told,
            json!({
                "request": "123e4567-e89b-42d3-a456-426614174000",
                "tab": format!("item-{}", "a".repeat(32)),
                "check": {"item": "i1", "generation": 3, "session": "/s/a.jsonl",
                    "mail": {"key": "k", "fingerprint": "f".repeat(64)}},
            })
        );
        let mut no_mail = challenge.clone();
        no_mail["check"]["mail"] = Value::Null;
        assert_eq!(
            notice(ITEM_CHECK_EVENT, &no_mail).unwrap().1["check"]["mail"],
            Value::Null
        );
        no_mail["check"].as_object_mut().unwrap().remove("mail");
        assert!(
            notice(ITEM_CHECK_EVENT, &no_mail).unwrap().1["check"]
                .get("mail")
                .is_none()
        );
        for (path, value) in [
            ("request", json!("123e4567-e89b-92d3-a456-426614174000")),
            ("request", json!("not-a-uuid")),
            ("tab", json!(format!("item-{}", "A".repeat(32)))),
            ("tab", json!("item-1")),
            ("item", json!("")),
            ("item", json!("x".repeat(201))),
            ("generation", json!(0)),
            ("generation", json!(1.5)),
            ("session", json!("")),
            ("mail", json!({"key": "", "fingerprint": "f".repeat(64)})),
            ("mail", json!({"key": "k", "fingerprint": "F".repeat(64)})),
        ] {
            let mut bad = challenge.clone();
            if matches!(path, "request" | "tab") {
                bad[path] = value;
            } else {
                bad["check"][path] = value;
            }
            assert_eq!(notice(ITEM_CHECK_EVENT, &bad), None, "{bad}");
        }
        assert!(is_uuid("00000000-0000-0000-0000-000000000000"));

        let post = json!({"room": "r", "bot": "b", "text": "hi", "id": "p1", "extra": 1});
        assert_eq!(
            notice(BOTS_ROOM_EVENT, &post),
            Some((
                "botsRoom",
                json!({"room": "r", "bot": "b", "text": "hi", "id": "p1"})
            ))
        );
        // Which question it answers, or that it answers none, crosses with it.
        for (key, value) in [("mailId", "room-r-1-b"), ("said", "elsewhere")] {
            let mut told = post.clone();
            told[key] = json!(value);
            assert_eq!(notice(BOTS_ROOM_EVENT, &told).unwrap().1[key], value);
        }
        for (key, value) in [
            ("room", json!("")),
            ("bot", json!(1)),
            ("text", json!("x".repeat(20_001))),
            ("id", json!("x".repeat(201))),
            ("mailId", json!("")),
            ("said", json!("anything")),
        ] {
            let mut bad = post.clone();
            bad[key] = value;
            assert_eq!(notice(BOTS_ROOM_EVENT, &bad), None, "{bad}");
        }
    }

    #[test]
    fn room_positions_require_one_ordered_character_boundary_per_envelope() {
        let mut post = json!({"room":"r","bot":"b","id":"p","mailId":"ask","text":"한🍑B",
            "uiMessages":[{"x":1},{"x":2}], "uiOffsets":[1,3]});
        assert_eq!(notice(BOTS_ROOM_EVENT, &post).unwrap().1, post);
        for bad in [
            json!(null),
            json!([1]),
            json!([3, 1]),
            json!([1, 2]),
            json!([0, 5]),
            json!([0, "x"]),
        ] {
            post["uiOffsets"] = bad;
            let kept = notice(BOTS_ROOM_EVENT, &post).unwrap().1;
            assert!(kept.get("uiOffsets").is_none());
            assert_eq!(kept["uiMessages"], post["uiMessages"]);
            assert_eq!(kept["text"], post["text"]);
        }
    }

    #[test]
    fn a_room_post_carries_only_bounded_cards_of_a_question() {
        let mut post = json!({"room":"r","bot":"b","id":"p","mailId":"ask","text":"",
            "uiMessages":[{"version":"1.0","createSurface":{"surfaceId":"visual"}}]});
        assert_eq!(notice(BOTS_ROOM_EVENT, &post).unwrap().1, post);
        let mut unasked = post.clone();
        unasked.as_object_mut().unwrap().remove("mailId");
        assert_eq!(notice(BOTS_ROOM_EVENT, &unasked), None);
        for bad in [
            json!({}),
            json!([]),
            json!([false]),
            json!([{"x":"🍑".repeat(ROOM_UI_MAX_BYTES / 4)}]),
        ] {
            post["uiMessages"] = bad;
            assert_eq!(notice(BOTS_ROOM_EVENT, &post), None);
            post["text"] = json!("Still here");
            let kept = notice(BOTS_ROOM_EVENT, &post).unwrap().1;
            assert!(kept.get("uiMessages").is_none());
            assert_eq!(kept["text"], "Still here");
            post["text"] = json!("");
        }
    }

    #[test]
    fn reads_the_paths_a_deleted_sessions_answer_names() {
        assert_eq!(
            deleted_answer(&json!({"paths": ["/s/a", "", 3, "/s/b"]})),
            Some(vec!["/s/a".to_owned(), "/s/b".to_owned()])
        );
        assert_eq!(deleted_answer(&json!({"paths": []})), Some(vec![]));
        assert_eq!(deleted_answer(&json!({"paths": "/s/a"})), None);
        assert_eq!(deleted_answer(&json!(null)), None);
    }

    #[test]
    fn tells_a_change_only_on_the_version_it_holds() {
        let mut held = Summaries::default();
        let push = |base: &str, version: &str| json!({"base": base, "version": version, "set": [summary("/a")], "remove": []});
        // Nothing held yet: a push is read whole.
        assert_eq!(held.delta(&push("e.1", "e.2")), Change::ReadWhole);
        let whole = json!({"version": "e.2", "sessions": [summary("/a")]});
        assert_eq!(held.whole(&whole), Change::Tell(whole.clone()));
        let Change::Tell(told) = held.delta(&push("e.2", "e.3")) else {
            panic!("applies on e.2")
        };
        assert_eq!(told["set"][0]["extra"], json!("kept"));
        // A push missed: the next is read whole, and a read that crossed a newer push changes nothing.
        assert_eq!(held.delta(&push("e.4", "e.5")), Change::ReadWhole);
        assert_eq!(
            held.whole(&json!({"version": "e.2", "sessions": []})),
            Change::Nothing
        );
        // Another run's set replaces this one's.
        assert!(matches!(
            held.whole(&json!({"version": "f.1", "sessions": []})),
            Change::Tell(_)
        ));
        assert!(matches!(
            held.delta(&json!({"base": "f.1", "version": "f.2", "set": [], "remove": ["/a"]})),
            Change::Tell(_)
        ));
    }

    #[test]
    fn pages_see_only_accepted_changes_in_the_same_order_as_link_notices() {
        let mut held = Summaries::default();
        assert_eq!(held.snapshot(), Value::Null);
        held.whole(&json!({"version":"h.1","sessions":[summary("a"),summary("b"),summary("c")]}));
        held.delta(
            &json!({"base":"h.1","version":"h.2","remove":["a"],"set":[summary("c"),summary("a")]}),
        );
        held.whole(&json!({"version":"h.1","sessions":[]}));
        held.delta(&json!({"base":"h.3","version":"h.4","remove":["b"],"set":[]}));
        assert_eq!(
            held.snapshot(),
            json!({"version":"h.2","sessions":[summary("b"),summary("c"),summary("a")]})
        );
    }

    #[test]
    fn drops_a_change_with_any_malformed_summary() {
        let mut held = Summaries::default();
        let mut bad = vec![];
        for (key, value) in [
            ("sessionPath", json!("")),
            ("kind", json!("shell")),
            ("status", json!("idle")),
            ("title", Value::Null),
            ("ask", json!("maybe")),
            ("agents", json!([{"id": "a1"}])),
            (
                "requests",
                json!([{"id": "r", "kind": "input", "label": "x".repeat(241), "askedAt": 1}]),
            ),
        ] {
            let mut one = summary("/a");
            one[key] = value;
            bad.push(one);
        }
        for one in bad {
            assert_eq!(
                held.whole(&json!({"version": "e.1", "sessions": [summary("/b"), one]})),
                Change::Nothing
            );
        }
        assert_eq!(
            held.whole(&json!({"version": 1, "sessions": []})),
            Change::Nothing
        );
        assert_eq!(
            held.delta(&json!({"base": "e.1", "version": "e.2", "set": [], "remove": [1]})),
            Change::Nothing
        );
        assert_eq!(held.version, None);
    }

    #[test]
    fn compares_versions_of_one_run_only() {
        assert!(older_version("e.2", "e.10"));
        assert!(!older_version("e.10", "e.2"));
        assert!(!older_version("e.1", "f.2"));
        assert!(!older_version("e", "e.2"));
        assert!(older_version("e.", "e.1"));
    }
}
