//! A tab whose omp runs on a paired host, on the device's side (docs/rust-node-removal.md "Design: the remote link
//! moves into the core", step R-D; was `src/main/remote/remote-sidecar.ts`' `RemoteSidecar` and `PendingTabCloses`).
//! The native desktop routes the link's `tab.event` frames and `tab.*` replies here in process,
//! then hands [`Out`] to the pool entry.
//!
//! Commands, side-channel frames and lifecycle calls go to the host as `tab.*` requests over a [`TabLink`]; the host's
//! `tab.event` frames come in through [`RemoteTab::handle_event`], the slim stream rebuilt by R4's [`Decoder`] and the
//! numbered reads by [`ReadDecoder`], and leave as [`Out`] in the order a local lane's would.
//!
//! Link state is tab state, never an error (the owner's rule, 9 Nov 2026): a link down reads `starting` with
//! `reconnecting` and the offline words; an unanswered bring-up reads `slow` and asks again; `error` only comes from
//! the host's own answer. When the link is back the tab re-opens on the host, which re-sends its status, run and open
//! asks; a re-attach keeps the page while the host may still run the same omp and starts it over for another one,
//! and the host's run reaches the pool only after that `starting`.
//!
//! Nothing sent to the host vanishes while the link is down: an answer (`extension_ui_response`) the host did not
//! take is refused `remote_offline` so its card stays; replies to the host's own tool and URI calls wait for the
//! re-attach (at most [`MAX_QUEUED_FRAMES`]) and are dropped when the host started another omp; an explicit close the
//! link could not carry is handed to [`Out::DeferClose`] ([`PendingTabCloses`]); a conditional close
//! (`expectedTurn`) is never queued.
//!
//! What this device keeps of the tab's reads ([`TabBytes`]: the folders of `remotebytes`): a subagent journal and a
//! tail page cross the link once per change (`remotebytes/transcripts.rs`), and each picture of a page or journal
//! once (`remotebytes/blobs.rs`, asked as references with `imageRefs`). While the host runs a browser sign-in, this
//! computer stands in for its loopback callback ([`SignInStandIn`], `remotebytes/signin.rs`) and hands the browser's
//! callback to the host over the link (`host.signIn.callback`).

use momo_base::relock::Relock;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use tokio::sync::watch;

use super::client::LinkState;
use crate::clock;
use crate::remote::address::is_js_space;
use crate::remote::events::decoder::Decoder;
use crate::remote::events::delta::{ReadDecoder, encoded_read_key};

/// RpcClient's default command timeout; the link waits this plus [`LINK_SLACK_MS`] for `tab.command`.
pub const HOST_COMMAND_TIMEOUT_MS: u64 = 8_000;
/// Extra wait on top of a command's own timeout, covering the link round trip.
pub const LINK_SLACK_MS: u64 = 5_000;
/// The longest saved title `tab.open` carries.
pub const MAX_OPEN_TITLE_CHARS: usize = 500;
/// Replies kept for a link that stays down: the host's own tool calls time out long before this many pile up.
pub const MAX_QUEUED_FRAMES: usize = 64;
/// Frames that answer a request the host's omp made: no card waits for them, so while the link is down they wait.
const REPLAYABLE_FRAMES: [&str; 2] = ["host_tool_result", "host_uri_result"];
const OFFLINE_TEXT: &str = "The device running this tab is offline";
/// The extension-UI methods that block the host's omp until answered (`BLOCKING_UI_METHODS`, rpc-types.ts).
const BLOCKING_UI_METHODS: [&str; 7] = [
    "select", "confirm", "ask", "form", "input", "editor", "open_url",
];

/// A failure with a stable code: the host's refusal, the link's (`remote_offline`, `timeout`, `too_large`) or this
/// side's (`sidecar_not_connected`). `holder` is what the host named with `session_open_in_tab`.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkError {
    pub code: String,
    pub message: String,
    pub holder: Option<Value>,
}

impl LinkError {
    pub fn new(code: &str, message: &str) -> LinkError {
        LinkError {
            code: code.into(),
            message: message.into(),
            holder: None,
        }
    }

    fn offline() -> LinkError {
        LinkError::new("remote_offline", OFFLINE_TEXT)
    }

    fn is_offline(&self) -> bool {
        self.code == "remote_offline"
    }
}

/// The holder a refusal names (`tabHolderOf`): `{device, rtab, name}` within their bounds, unknown keys dropped.
pub fn holder_of(error: &Value) -> Option<Value> {
    let holder = error.get("holder")?.as_object()?;
    let field = |key: &str, min: usize| {
        let text = holder.get(key)?.as_str()?;
        let units = text.encode_utf16().count();
        (units >= min && units <= 128).then(|| text.to_owned())
    };
    Some(
        json!({"device": field("device", 1)?, "rtab": field("rtab", 1)?, "name": field("name", 0)?}),
    )
}

/// Where this device keeps what it read of a host's tabs (`remote-transcripts`, `remote-image-blobs`) and their bounds.
#[derive(Clone)]
pub struct TabBytes {
    pub transcripts: PathBuf,
    pub transcripts_limit: u64,
    pub blobs: PathBuf,
    pub blobs_limit: u64,
}

/// This computer's stand-in for a host's sign-in callback: the port a test listens on instead, and the page's words
/// when the host could not take the callback (`{title, message}`).
#[derive(Clone)]
pub struct SignInStandIn {
    pub port: Option<u16>,
    pub failure: Arc<dyn Fn() -> Value + Send + Sync>,
}

/// Stock's callback flows give up after five minutes (`SIGN_IN_RELAY_TIMEOUT_MS`).
pub const SIGN_IN_RELAY_TIMEOUT_MS: u64 = 5 * 60_000;
/// The host's method that replays a device's browser callback to its own tab (`SIGN_IN_CALLBACK_METHOD`).
pub const SIGN_IN_CALLBACK_METHOD: &str = "host.signIn.callback";

/// The slice of a host's link a tab needs (was `RemoteLink`).
pub trait TabLink: Send + Sync {
    fn device(&self) -> String;
    fn state(&self) -> LinkState;
    /// One request; `timeout_ms` None takes the link's own default.
    fn request(
        &self,
        method: &str,
        params: Value,
        timeout_ms: Option<u64>,
    ) -> BoxFuture<'static, Result<Value, LinkError>>;
}

/// The `hostTurn` a status hands the pool: not given, null, or the host's turn.
#[derive(Clone, Debug, PartialEq)]
pub enum Turn {
    Absent,
    Null,
    Some(Value),
}

/// Whether this computer's session list names a session file (`listsRef`).
pub type ListsRef = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// What the tab tells its pool entry, in order (was `RemoteSidecar`'s events and callbacks).
#[derive(Clone, Debug, PartialEq)]
pub enum Out {
    /// `status` with the payload (`statusPayload`) and the turn the pool reads with it; `from_link`: this side derived
    /// it (start, link down, reconnecting), not the host's omp (`statusFromLink`).
    Status {
        payload: Value,
        turn: Turn,
        from_link: bool,
    },
    /// `events`: the stock events (host turns stripped) and the host's, which differ only when one carried a turn.
    Events {
        public: Vec<Value>,
        host: Vec<Value>,
    },
    /// Any other event the pool is told, by its `RemoteSidecar` name, with its argument (Null for none).
    Event { name: String, arg: Value },
    /// A bring-up step for the runtime log (`RemoteTabLogStep`).
    Log {
        step: &'static str,
        details: Map<String, Value>,
    },
    /// A `tab.close` the link could not carry: the owner sends it when the host is reachable again.
    DeferClose(String),
    /// The tab was disposed: the owner drops its routing entry.
    Disposed,
}

/// Where a tab's [`Out`] goes. Called under the tab's lock, in order; it must not call back into the tab.
pub trait Sink: Send + Sync {
    fn emit(&self, out: Out);
}

/// What a tab is created with (was `RemoteSidecarOptions`, less what the cutover wires).
#[derive(Clone)]
pub struct TabOptions {
    pub rtab: String,
    pub cwd: String,
    pub kind: String,
    pub fresh: bool,
    pub agent_opened: bool,
    pub worker_route: Option<Value>,
    pub backend: Option<Value>,
    pub resume_handle: Option<Value>,
    /// The saved title and its source as this computer's layout kept them.
    pub session_title: Option<(String, String)>,
    pub lists_ref: Option<ListsRef>,
    pub offline_message: Arc<dyn Fn() -> String + Send + Sync>,
    pub unanswered_message: Arc<dyn Fn() -> String + Send + Sync>,
    /// Read at dispose: an approved quit leaves interrupted work running on the host.
    pub keep_on_host: Arc<dyn Fn() -> bool + Send + Sync>,
    /// A caller's "no deadline" becomes this (`MAX_RPC_COMMAND_TIMEOUT_MS`, rpc-client.ts).
    pub max_command_timeout_ms: u64,
    /// The codes `isIpcErrorCode` knows (`IPC_ERROR_CODES`, ipc-error-codes.ts), handed in by main.
    pub known_codes: Arc<HashSet<String>>,
    /// Absent: every read asks and the host sends the bytes.
    pub bytes: Option<TabBytes>,
    /// Absent: no stand-in for a host's sign-in callback.
    pub sign_in: Option<SignInStandIn>,
}

/// Tabs closed here while their host was unreachable: the host keeps running them until it is told.
#[derive(Default)]
pub struct PendingTabCloses {
    rtabs: Mutex<Vec<String>>,
}

impl PendingTabCloses {
    pub fn defer(&self, rtab: &str) {
        let mut rtabs = self.rtabs.relock();
        if !rtabs.iter().any(|held| held == rtab) {
            rtabs.push(rtab.into());
        }
    }

    /// A tab opened again under this id supersedes its pending close.
    pub fn cancel(&self, rtab: &str) {
        self.rtabs.relock().retain(|held| held != rtab);
    }

    pub fn pending(&self) -> Vec<String> {
        self.rtabs.relock().clone()
    }

    /// Send every pending close; one the link refuses `remote_offline` again stays pending.
    pub fn flush<F>(self: &Arc<Self>, send: F)
    where
        F: Fn(&str) -> BoxFuture<'static, Result<Value, LinkError>>,
    {
        let rtabs = std::mem::take(&mut *self.rtabs.relock());
        for rtab in rtabs {
            let sent = send(&rtab);
            let this = self.clone();
            tokio::spawn(async move {
                if let Err(error) = sent.await
                    && error.is_offline()
                {
                    this.defer(&rtab);
                }
            });
        }
    }
}

/// A saved title as `tab.open` carries it: trimmed and cut to [`MAX_OPEN_TITLE_CHARS`] UTF-16 units without
/// splitting a character (`openTitleText`).
pub fn open_title_text(text: &str) -> String {
    crate::take_units(js_trim(text), MAX_OPEN_TITLE_CHARS)
        .trim_end_matches(is_js_space)
        .into()
}

fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

pub fn saved_title(text: Option<&Value>, source: Option<&Value>) -> Option<(String, String)> {
    let text = text?.as_str()?;
    let source = source?.as_str()?;
    (!js_trim(text).is_empty() && (source == "user" || source == "auto"))
        .then(|| (open_title_text(text), source.into()))
}

/// The conversation id a non-OMP resume handle names.
fn native_id_of(handle: &Value) -> Option<&str> {
    handle.get("nativeId").and_then(Value::as_str)
}

/// A backend id as `parseIpcAgentBackendId` reads it: `{kind}` or `{kind, provider}` of the known ones.
pub fn parse_backend(value: &Value) -> Option<Value> {
    let kind = value.get("kind")?.as_str()?;
    let provider = value.get("provider").and_then(Value::as_str);
    match (kind, provider) {
        ("omp", _) => Some(json!({"kind": "omp"})),
        ("provider_cli", Some(p @ ("claude_code" | "codex" | "antigravity" | "generic_pty"))) => {
            Some(json!({"kind": kind, "provider": p}))
        }
        (
            "direct_api",
            Some(p @ ("anthropic" | "open_ai" | "google" | "open_router" | "open_ai_compatible")),
        ) => Some(json!({"kind": kind, "provider": p})),
        _ => None,
    }
}

/// Whether a folder is named like a checkout Momo made (`isMomoWorktreeFolder`): `…/momo/workspaces/<repo>/<name>`
/// (any case on Windows) or an older `gui-<name>-<hash7>`.
pub fn is_momo_worktree_folder(folder: &str) -> bool {
    let parts: Vec<&str> = folder
        .split(['/', '\\'])
        .filter(|p| !p.is_empty())
        .collect();
    let name = parts.last().copied().unwrap_or(folder);
    if let Some(rest) = name.strip_prefix("gui-")
        && rest.len() > 8
        && rest.as_bytes()[rest.len() - 8] == b'-'
        && rest[rest.len() - 7..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return true;
    }
    let windows = folder.starts_with("\\\\")
        || (folder.len() >= 2
            && folder.as_bytes()[1] == b':'
            && folder.as_bytes()[0].is_ascii_alphabetic());
    let n = parts.len();
    n >= 4 && {
        let (momo, workspaces) = (parts[n - 4], parts[n - 3]);
        if windows {
            momo.eq_ignore_ascii_case("momo") && workspaces.eq_ignore_ascii_case("workspaces")
        } else {
            momo == "momo" && workspaces == "workspaces"
        }
    }
}

fn is_replayable(frame: &Value) -> bool {
    frame
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| REPLAYABLE_FRAMES.contains(&t))
}

fn opt_str(map: &Map<String, Value>, key: &str) -> Result<Option<String>, ()> {
    match map.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(()),
    }
}

fn opt_true(map: &Map<String, Value>, key: &str, out: &mut Map<String, Value>) -> Result<(), ()> {
    match map.get(key) {
        None => Ok(()),
        Some(Value::Bool(true)) => {
            out.insert(key.into(), Value::Bool(true));
            Ok(())
        }
        Some(_) => Err(()),
    }
}

fn nonneg(value: &Value) -> bool {
    value.as_f64().is_some_and(|n| n >= 0.0)
}

/// `HostCloseTurnSchema`: strict `{omp, turn}`, a non-empty id and a safe non-negative integer.
fn host_turn(value: &Value) -> Result<Value, ()> {
    let map = value.as_object().ok_or(())?;
    if map.len() != 2 {
        return Err(());
    }
    let omp = map
        .get("omp")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(())?;
    let turn = map.get("turn").ok_or(())?;
    let safe = turn.as_u64().is_some_and(|n| n <= 9_007_199_254_740_991)
        || turn
            .as_f64()
            .is_some_and(|n| n >= 0.0 && n.fract() == 0.0 && n <= 9_007_199_254_740_991.0);
    if !safe {
        return Err(());
    }
    Ok(json!({"omp": omp, "turn": turn}))
}

/// A `status` event's argument as `TabStatusArg` parses it (unknown keys dropped).
struct StatusArg {
    status: String,
    payload: Map<String, Value>,
    process_alive: bool,
    cwd: String,
    omp: Option<String>,
    host_turn: Option<Value>,
}

/// Only these start reasons cross a device boundary. Both ends rebuild them so
/// an older host's stderr and a newer host's unknown codes stay out of the UI.
pub fn start_refusal(detail: &Value) -> Value {
    let code = detail["code"]
        .as_str()
        .or_else(|| detail["failure"]["code"].as_str());
    let (code, message) = match code {
        Some("needs_auth") => ("needs_auth", "Sign in to this account again in Settings."),
        Some("needs_account") => (
            "needs_account",
            "Connect an account for this model in Settings.",
        ),
        Some("account_disabled") => ("account_disabled", "Enable this account in Settings."),
        Some("folder_missing" | "folder_not_found" | "ENOENT") => (
            "folder_missing",
            "The session folder or application was not found.",
        ),
        Some("permission_denied" | "EACCES") => (
            "permission_denied",
            "Permission was denied when starting this session.",
        ),
        Some("timeout") => ("timeout", "The session did not respond while starting."),
        Some("session_held") => ("session_held", "This conversation is open elsewhere."),
        None if detail["needsAccount"] == true => (
            "needs_account",
            "Connect an account for this model in Settings.",
        ),
        None if detail["sessionHeld"] == true => {
            ("session_held", "This conversation is open elsewhere.")
        }
        _ => (
            "start_failed",
            "Open the conversation on its computer to check why it did not start.",
        ),
    };
    let mut safe = json!({"code":code,"message":message});
    if code == "needs_account" {
        safe["needsAccount"] = json!(true);
    }
    safe
}

fn status_arg(arg: &Value) -> Option<StatusArg> {
    let map = arg.as_object()?;
    let status = map.get("status")?.as_str()?;
    if ![
        "asleep",
        "starting",
        "ready",
        "exited",
        "error",
        "restarting",
    ]
    .contains(&status)
    {
        return None;
    }
    let raw = map.get("statusPayload")?.as_object()?;
    let mut payload = Map::new();
    let parse = |payload: &mut Map<String, Value>| -> Result<(), ()> {
        for key in ["message", "modelFallback"] {
            if let Some(text) = opt_str(raw, key)? {
                payload.insert(key.into(), Value::String(text));
            }
        }
        if let Some(restart) = raw.get("restart") {
            let r = restart.as_object().ok_or(())?;
            let (a, m) = (r.get("attempt").ok_or(())?, r.get("maxAttempts").ok_or(())?);
            if !a.is_number() || !m.is_number() {
                return Err(());
            }
            payload.insert("restart".into(), json!({"attempt": a, "maxAttempts": m}));
        }
        for key in [
            "sessionHeld",
            "slow",
            "queued",
            "needsAccount",
            "agentControlReview",
        ] {
            opt_true(raw, key, payload)?;
        }
        Ok(())
    };
    parse(&mut payload).ok()?;
    if status == "error" {
        let detail = &arg["statusPayload"];
        // Older hosts have no code. Retain their bare waiting flag and the
        // standard workspace refusal, never arbitrary text from an adapter.
        let legacy = !raw.contains_key("code") && !raw.contains_key("failure");
        payload.remove("modelFallback");
        if !legacy || raw.contains_key("message") && detail["message"] != "No workspace" {
            payload.remove("needsAccount");
            let safe = start_refusal(detail);
            payload.extend(safe.as_object()?.clone());
        }
    }
    let process_alive = map.get("processAlive")?.as_bool()?;
    let cwd = map.get("cwd")?.as_str()?.to_owned();
    let kind = map.get("kind")?.as_str()?;
    if kind != "agent" && kind != "chat" {
        return None;
    }
    let omp = opt_str(map, "omp").ok()?;
    let host_turn = match map.get("hostTurn") {
        None => None,
        Some(turn) => Some(host_turn(turn).ok()?),
    };
    Some(StatusArg {
        status: status.into(),
        payload,
        process_alive,
        cwd,
        omp,
        host_turn,
    })
}

/// A `run` event's argument as `TabRunArg` parses it (unknown keys dropped).
fn run_arg(arg: &Value) -> Option<Value> {
    let map = arg.as_object()?;
    let mut out = Map::new();
    if let Some(turn) = map.get("hostTurn") {
        out.insert("hostTurn".into(), host_turn(turn).ok()?);
    }
    if let Some(last) = map.get("lastRun") {
        let last = last.as_object()?;
        let mut kept = Map::new();
        kept.insert(
            "stopReason".into(),
            Value::String(last.get("stopReason")?.as_str()?.into()),
        );
        for key in ["errorMessage", "reply"] {
            if let Some(text) = opt_str(last, key).ok()? {
                kept.insert(key.into(), Value::String(text));
            }
        }
        out.insert("lastRun".into(), Value::Object(kept));
    }
    out.insert(
        "running".into(),
        Value::Bool(map.get("running")?.as_bool()?),
    );
    out.insert("turn".into(), Value::Bool(map.get("turn")?.as_bool()?));
    if let Some(c) = map.get("compacting") {
        out.insert("compacting".into(), Value::Bool(c.as_bool()?));
    }
    if let Some(e) = map.get("elapsedMs") {
        if !nonneg(e) {
            return None;
        }
        out.insert("elapsedMs".into(), e.clone());
    }
    if let Some(saga) = map.get("saga") {
        let s = saga.as_object()?;
        for key in ["attempt", "maxAttempts", "delayMs"] {
            if !s.get(key)?.is_number() {
                return None;
            }
        }
        if !nonneg(s.get("elapsedMs")?) {
            return None;
        }
        out.insert(
            "saga".into(),
            json!({
                "attempt": s["attempt"],
                "maxAttempts": s["maxAttempts"],
                "delayMs": s["delayMs"],
                "errorMessage": s.get("errorMessage")?.as_str()?,
                "elapsedMs": s["elapsedMs"],
                "ended": s.get("ended")?.as_bool()?,
            }),
        );
    }
    Some(Value::Object(out))
}

fn session_arg(arg: &Value) -> Option<Value> {
    let map = arg.as_object()?;
    let mut out = Map::new();
    for key in ["sessionId", "sessionFile", "sessionName"] {
        if let Some(text) = opt_str(map, key).ok()? {
            out.insert(key.into(), Value::String(text));
        }
    }
    Some(Value::Object(out))
}

fn bridge_arg(arg: &Value) -> Option<Value> {
    let map = arg.as_object()?;
    let version = map.get("ompVersion")?.as_str()?;
    match map.get("connected")?.as_bool()? {
        true => {
            let mut out = json!({"connected": true, "ompVersion": version});
            if let Some(unavailable) = map.get("unavailable") {
                out["unavailable"] = unavailable.clone();
            }
            Some(out)
        }
        false => Some(json!({
            "connected": false,
            "ompVersion": version,
            "error": map.get("error")?.as_str()?,
        })),
    }
}

fn open_asks_arg(arg: &Value) -> Option<Value> {
    let asks = arg.as_array()?;
    asks.iter()
        .all(|ask| {
            ask.get("type").and_then(Value::as_str) == Some("extension_ui_request")
                && ask.get("id").is_some_and(Value::is_string)
                && ask
                    .get("method")
                    .and_then(Value::as_str)
                    .is_some_and(|m| BLOCKING_UI_METHODS.contains(&m))
        })
        .then(|| arg.clone())
}

fn sign_in_arg(arg: &Value) -> Option<(Vec<String>, Value)> {
    let map = arg.as_object()?;
    let active: Vec<String> = map
        .get("active")?
        .as_array()?
        .iter()
        .map(|a| a.as_str().map(str::to_owned))
        .collect::<Option<_>>()?;
    let mut out = json!({"active": active});
    if let Some(ended) = map.get("ended") {
        let e = ended.as_object()?;
        let error = match e.get("error")? {
            Value::Null => Value::Null,
            Value::String(s) => Value::String(s.clone()),
            _ => return None,
        };
        out["ended"] = json!({"providerId": e.get("providerId")?.as_str()?, "error": error});
    }
    Some((active, out))
}

fn worktree_wait_arg(arg: &Value) -> Option<Value> {
    let map = arg.as_object()?;
    let id = map.get("requestId")?.as_str()?;
    if id.is_empty() || id.encode_utf16().count() > 100 {
        return None;
    }
    let step = map.get("step")?.as_str()?;
    if step != "create" && step != "prepare" {
        return None;
    }
    let wait = match map.get("wait")? {
        Value::Null => Value::Null,
        Value::Object(w) => {
            let reason = w.get("reason")?.as_str()?;
            match reason {
                "criticalMemory" | "growingSwap" | "hostLoad" | "unknownReservation"
                | "reservedVolume" | "slots" => json!({"reason": reason}),
                "disk" if nonneg(w.get("free")?) && nonneg(w.get("need")?) => {
                    json!({"reason": reason, "free": w["free"], "need": w["need"]})
                }
                "queue" if w.get("ahead")?.as_u64().is_some() => {
                    json!({"reason": reason, "ahead": w["ahead"]})
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(json!({"requestId": id, "step": step, "wait": wait}))
}

/// The host's answer to `tab.open` (`TabOpenResult`).
#[derive(Clone, Debug, PartialEq)]
pub struct OpenResult {
    pub cwd: String,
    pub kind: String,
    pub attached: bool,
    pub viewing: bool,
}

fn open_result(raw: &Value) -> Result<OpenResult, LinkError> {
    let bad = || LinkError::new("protocol", "The host's tab.open answer is malformed");
    let map = raw.as_object().ok_or_else(bad)?;
    let cwd = map.get("cwd").and_then(Value::as_str).ok_or_else(bad)?;
    let kind = map
        .get("kind")
        .and_then(Value::as_str)
        .filter(|k| *k == "agent" || *k == "chat");
    let attached = map
        .get("attached")
        .and_then(Value::as_bool)
        .ok_or_else(bad)?;
    let viewing = match map.get("viewing") {
        None => false,
        Some(v) => v.as_bool().ok_or_else(bad)?,
    };
    Ok(OpenResult {
        cwd: cwd.into(),
        kind: kind.ok_or_else(bad)?.into(),
        attached,
        viewing,
    })
}

type Opened = watch::Receiver<Option<Result<OpenResult, LinkError>>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    Link,
    Open,
    Start,
    Ready,
}

impl Step {
    fn as_str(self) -> &'static str {
        match self {
            Step::Link => "link",
            Step::Open => "open",
            Step::Start => "start",
            Step::Ready => "ready",
        }
    }
}

#[derive(Clone)]
struct AcceptedClose {
    omp: Option<String>,
    turn: Option<Value>,
    current: bool,
}

struct State {
    link: Arc<dyn TabLink>,
    decoder: Decoder,
    reads: HashMap<String, ReadDecoder>,
    pinned: Option<Value>,
    native: Option<(Value, Value)>,
    backend: Option<Value>,
    session_title: Option<(String, String)>,
    cwd: String,
    status: String,
    detail: Map<String, Value>,
    status_from_link: bool,
    process_alive: bool,
    viewing: bool,
    omp: Option<String>,
    reattaching: bool,
    shown: bool,
    group_worker: bool,
    reattach_run: Option<Value>,
    wanted: bool,
    resume: Option<String>,
    /// The host's answer to `tab.open` for this link session, with its number; None until opened or after a drop.
    opened: Option<(u64, Opened)>,
    opens: u64,
    offline_shown: bool,
    disposed: bool,
    opened_once: bool,
    closing_host: Option<u64>,
    closes: u64,
    accepted_close: Option<AcceptedClose>,
    queued_replies: Vec<Value>,
    host_sign_ins: Vec<String>,
    /// This computer's stand-in for the running sign-in's callback (its relay number), if one is up.
    sign_in_relay: Option<u64>,
    pending: Option<(Step, u64)>,
}

/// One remote tab (was `RemoteSidecar`).
pub struct RemoteTab {
    rtab: String,
    tab_prefix: &'static str,
    kind: String,
    fresh: bool,
    agent_opened: bool,
    worker_route: Option<Value>,
    lists_ref: Option<ListsRef>,
    offline_message: Arc<dyn Fn() -> String + Send + Sync>,
    unanswered_message: Arc<dyn Fn() -> String + Send + Sync>,
    keep_on_host: Arc<dyn Fn() -> bool + Send + Sync>,
    max_command_timeout_ms: u64,
    known_codes: Arc<HashSet<String>>,
    bytes: Option<TabBytes>,
    sign_in: Option<SignInStandIn>,
    sink: Arc<dyn Sink>,
    state: Mutex<State>,
    me: std::sync::Weak<RemoteTab>,
}

/// What `send_side_channel` did with a frame.
pub enum SideChannel {
    /// The tab is disposed: nothing was sent.
    Dropped,
    /// A reply kept for the next link.
    Queued,
    /// Sent: settles once the host took it, or with the reason it did not.
    Sending(BoxFuture<'static, Result<(), LinkError>>),
}

pub fn is_item_tab(rtab: &str) -> bool {
    rtab.strip_prefix("item-").is_some_and(|hex| {
        hex.len() == 32
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

impl RemoteTab {
    pub fn new(options: TabOptions, link: Arc<dyn TabLink>, sink: Arc<dyn Sink>) -> Arc<RemoteTab> {
        let pinned = if options.fresh && options.resume_handle.is_none() {
            options.backend.clone()
        } else {
            None
        };
        let native = match (&options.backend, &options.resume_handle) {
            (Some(backend), Some(handle)) => Some((backend.clone(), handle.clone())),
            _ => None,
        };
        let session_title = options.session_title.as_ref().and_then(|(text, source)| {
            saved_title(
                Some(&Value::String(text.clone())),
                Some(&Value::String(source.clone())),
            )
        });
        Arc::new_cyclic(|me| RemoteTab {
            me: me.clone(),
            bytes: options.bytes,
            sign_in: options.sign_in,
            tab_prefix: if is_item_tab(&options.rtab) {
                "host.item"
            } else {
                "tab"
            },
            rtab: options.rtab,
            kind: options.kind,
            fresh: options.fresh,
            agent_opened: options.agent_opened,
            worker_route: options.worker_route,
            lists_ref: options.lists_ref,
            offline_message: options.offline_message,
            unanswered_message: options.unanswered_message,
            keep_on_host: options.keep_on_host,
            max_command_timeout_ms: options.max_command_timeout_ms,
            known_codes: options.known_codes,
            sink,
            state: Mutex::new(State {
                link,
                decoder: Decoder::new(),
                reads: HashMap::new(),
                pinned,
                native,
                backend: options.backend,
                session_title,
                cwd: options.cwd,
                status: "asleep".into(),
                detail: Map::new(),
                status_from_link: true,
                process_alive: false,
                viewing: false,
                omp: None,
                reattaching: false,
                shown: false,
                group_worker: false,
                reattach_run: None,
                wanted: false,
                resume: None,
                opened: None,
                opens: 0,
                offline_shown: false,
                disposed: false,
                opened_once: false,
                closing_host: None,
                closes: 0,
                accepted_close: None,
                queued_replies: Vec::new(),
                host_sign_ins: Vec::new(),
                sign_in_relay: None,
                pending: None,
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.relock()
    }

    fn emit(&self, name: &str, arg: Value) {
        self.sink.emit(Out::Event {
            name: name.into(),
            arg,
        });
    }

    /// `ipcErrorCode` of a link error: the `[code] ` its message starts a coded part with, when the code is known.
    fn ipc_code(&self, error: &LinkError) -> Option<String> {
        let message = &error.message;
        let mut rest = message.as_str();
        while let Some(open) = rest.find('[') {
            let after = &rest[open + 1..];
            let end = after.find(|c: char| !(c.is_ascii_lowercase() || c == '_'));
            if let Some(end) = end
                && end > 0
                && after[end..].starts_with("] ")
            {
                let code = &after[..end];
                return self.known_codes.contains(code).then(|| code.to_owned());
            }
            rest = after;
        }
        None
    }

    pub fn rtab(&self) -> &str {
        &self.rtab
    }

    pub fn device(&self) -> String {
        self.lock().link.device()
    }

    pub fn backend(&self) -> Option<Value> {
        self.lock().backend.clone()
    }

    pub fn offline(&self) -> bool {
        self.lock().link.state() != LinkState::Online
    }

    pub fn status(&self) -> String {
        self.lock().status.clone()
    }

    /// The current status was derived here (start, link down, reconnecting), not reported by the host's omp.
    pub fn status_from_link(&self) -> bool {
        self.lock().status_from_link
    }

    pub fn status_payload(&self) -> Value {
        payload_of(&self.lock())
    }

    /// The host can answer child-session reads independently of the session's backend.
    pub fn supports_review(&self) -> bool {
        self.lock().detail.get("agentControlReview") == Some(&Value::Bool(true))
    }

    pub fn resume_path(&self) -> Option<String> {
        self.lock().resume.clone()
    }

    pub fn cwd(&self) -> String {
        self.lock().cwd.clone()
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// A closed host tab takes no commands while a local guard still keeps its row (`rpcClient` null).
    pub fn takes_commands(&self) -> bool {
        Self::accepts(&self.lock())
    }

    fn accepts(st: &State) -> bool {
        !(st.status == "asleep" || (st.accepted_close.is_some() && !st.wanted))
    }

    /// Preflight only. Once a request has left this computer a lost reply is ambiguous.
    pub fn command_refusal(&self, pool_status: &str) -> Option<LinkError> {
        let st = self.lock();
        let link = st.link.state();
        if link == LinkState::Offline {
            return Some(LinkError::offline());
        }
        let ended = |status: &str| matches!(status, "error" | "exited" | "asleep");
        if st.disposed || !Self::accepts(&st) || ended(&st.status) || ended(pool_status) {
            return Some(LinkError::new(
                "sidecar_not_connected",
                "The remote session is not connected",
            ));
        }
        if link != LinkState::Online || pool_status != "ready" || st.status != "ready" {
            return Some(LinkError::new(
                "sidecar_not_ready",
                "The remote session is not ready",
            ));
        }
        None
    }

    pub fn process_alive(&self) -> bool {
        self.lock().process_alive
    }

    /// The host gave this tab a view of a tab one of its windows owns: one omp, shared.
    pub fn shared(&self) -> bool {
        self.lock().viewing
    }

    pub fn start(self: &Arc<Self>) {
        let mut st = self.lock();
        if st.disposed {
            return;
        }
        st.wanted = true;
        self.set_status(&mut st, "starting", Map::new(), true, Turn::Absent);
        drop(st);
        self.spawn_bring_up(None);
    }

    pub fn restart(self: &Arc<Self>, cwd: Option<String>, resume_session_path: Option<String>) {
        let mut st = self.lock();
        if st.disposed {
            return;
        }
        // A viewer can refresh its own attachment, never restart or retarget
        // the owner's process. Reopen the same rtab to replay the host status.
        let first_start = st.status == "asleep";
        let restart = if st.viewing {
            let opening = match &st.opened {
                None => st.status == "starting",
                Some((_, rx)) => rx.borrow().is_none(),
            };
            if !st.wanted || opening {
                return;
            }
            st.opened = None;
            None
        } else {
            if let Some(cwd) = &cwd {
                st.cwd = cwd.clone();
            }
            st.resume = resume_session_path.clone();
            // A restored tab starts on that session without restarting its owner.
            (!first_start).then_some((cwd, resume_session_path))
        };
        st.wanted = true;
        self.set_status(&mut st, "starting", Map::new(), true, Turn::Absent);
        drop(st);
        self.spawn_bring_up(restart);
    }

    pub fn adopt_cwd(self: &Arc<Self>, cwd: &str) -> bool {
        let mut st = self.lock();
        if cwd == st.cwd {
            return false;
        }
        st.cwd = cwd.into();
        self.notify(&st, "tab.adoptCwd", json!({"rtab": self.rtab, "cwd": cwd}));
        true
    }

    pub fn sync_image_generation(&self) {
        let st = self.lock();
        self.notify(&st, "tab.syncImageGeneration", json!({"rtab": self.rtab}));
    }

    pub fn set_group_worker(&self, grouped: bool) {
        let mut st = self.lock();
        if st.group_worker != grouped {
            st.group_worker = grouped;
            self.notify(
                &st,
                "tab.shown",
                json!({"rtab":self.rtab,"shown":st.shown,"groupWorker":grouped}),
            );
        }
    }

    pub fn set_shown(&self, shown: bool) {
        let mut st = self.lock();
        if shown == st.shown {
            return;
        }
        st.shown = shown;
        self.notify(&st, "tab.shown", json!({"rtab": self.rtab, "shown": shown}));
    }

    /// A user's answer settles once the host took it and fails `remote_offline` (or the host's refusal) when it
    /// cannot, so its card stays; replies to the host's own calls wait for the next link instead.
    pub fn send_side_channel(self: &Arc<Self>, frame: Value) -> Result<SideChannel, LinkError> {
        let mut st = self.lock();
        if st.disposed {
            return Ok(SideChannel::Dropped);
        }
        if st.link.state() == LinkState::Online && st.opened.is_some() {
            drop(st);
            return Ok(SideChannel::Sending(Box::pin(self.clone().deliver(frame))));
        }
        if !is_replayable(&frame) {
            return Err(LinkError::offline());
        }
        queue_reply(&mut st, frame);
        Ok(SideChannel::Queued)
    }

    /// The host holds this tab's connection wait and its scheduled retry: the user's Cancel goes there.
    pub async fn cancel_host_wait(self: &Arc<Self>) -> Result<(), LinkError> {
        self.host_step("tab.cancelWait").await
    }

    pub async fn continue_host_cut(self: &Arc<Self>) -> Result<(), LinkError> {
        self.host_step("tab.continueCut").await
    }

    pub async fn dismiss_host_cut(self: &Arc<Self>) -> Result<(), LinkError> {
        self.host_step("tab.dismissCut").await
    }

    async fn host_step(self: &Arc<Self>, method: &str) -> Result<(), LinkError> {
        if self.offline() {
            return Err(LinkError::offline());
        }
        let result = async {
            self.open().await?;
            let link = self.lock().link.clone();
            link.request(method, json!({"rtab": self.rtab}), None).await
        }
        .await;
        match result {
            Ok(_) => Ok(()),
            Err(error) if error.is_offline() => Err(LinkError::offline()),
            Err(error) => Err(error),
        }
    }

    /// Close the host's tab only when its turn is the one the closer saw (`expectedTurn`); never queued.
    /// Submit synchronously so the caller can guard the send under its Files-report lock, then await outside it.
    pub fn close_host_turn(
        self: &Arc<Self>,
        expected_turn: Option<Value>,
    ) -> BoxFuture<'static, bool> {
        let omp = expected_turn
            .as_ref()
            .and_then(|t| t.get("omp"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let turn = expected_turn.as_ref().and_then(|t| t.get("turn")).cloned();
        let (attempt, opened, link) = {
            let mut st = self.lock();
            if st.disposed
                || st.link.state() != LinkState::Online
                || st.viewing
                || st.closing_host.is_some()
            {
                return Box::pin(std::future::ready(false));
            }
            if let Some(accepted) = &st.accepted_close
                && accepted.current
            {
                return Box::pin(std::future::ready(
                    omp == accepted.omp && turn == accepted.turn,
                ));
            }
            st.closes += 1;
            let attempt = st.closes;
            st.closing_host = Some(attempt);
            (attempt, opened_id(&st), st.link.clone())
        };
        let reply = link.request(
            "tab.close",
            json!({"rtab": self.rtab, "expectedTurn": expected_turn.unwrap_or(Value::Null)}),
            None,
        );
        let tab = self.clone();
        Box::pin(async move {
            tab.finish_close(
                attempt,
                opened,
                reply.await,
                AcceptedClose {
                    omp,
                    turn,
                    current: true,
                },
                true,
            )
        })
    }

    pub async fn close_host_if_idle(self: &Arc<Self>) -> bool {
        let (attempt, opened, link) = {
            let mut st = self.lock();
            if st.disposed || st.link.state() != LinkState::Online || st.closing_host.is_some() {
                return false;
            }
            if st.accepted_close.as_ref().is_some_and(|a| a.current) {
                return true;
            }
            st.closes += 1;
            let attempt = st.closes;
            st.closing_host = Some(attempt);
            (attempt, opened_id(&st), st.link.clone())
        };
        // A dedicated request, so an older host without the busy guard refuses `unsupported` instead of closing.
        let reply = link
            .request("tab.closeIfIdle", json!({"rtab": self.rtab}), None)
            .await;
        let accepted = AcceptedClose {
            omp: None,
            turn: None,
            current: true,
        };
        self.finish_close(attempt, opened, reply, accepted, false)
    }

    fn finish_close(
        &self,
        attempt: u64,
        opened: Option<u64>,
        reply: Result<Value, LinkError>,
        accepted: AcceptedClose,
        null_closes: bool,
    ) -> bool {
        let mut st = self.lock();
        let ours = st.closing_host == Some(attempt);
        let closed = match &reply {
            Ok(Value::Bool(true)) => true,
            // A legacy host answers null after closing.
            Ok(Value::Null) => null_closes,
            _ => false,
        };
        let done = closed
            && ours
            && !st.disposed
            && st.link.state() == LinkState::Online
            && opened_id(&st) == opened;
        if done {
            st.accepted_close = Some(accepted);
            st.opened = None;
            st.wanted = false;
        }
        if ours {
            st.closing_host = None;
        }
        done
    }

    pub fn dispose(self: &Arc<Self>) {
        let mut st = self.lock();
        if st.disposed {
            return;
        }
        if st.opened_once && st.accepted_close.is_none() && !(self.keep_on_host)() {
            self.close_on_host(&st);
        }
        self.end_sign_in_relay(&mut st);
        st.disposed = true;
        self.settle(&mut st, None);
        st.queued_replies.clear();
        st.wanted = false;
        st.opened = None;
        self.sink.emit(Out::Disposed);
    }

    /// A `tab.event` from the host for this tab: `name` and `arg` as the link's `TabEventMessage` carried them.
    pub fn handle_event(self: &Arc<Self>, name: &str, arg: Option<&Value>) {
        let mut st = self.lock();
        if st.disposed {
            return;
        }
        let arg = arg.unwrap_or(&Value::Null);
        match name {
            "status" => {
                let Some(parsed) = status_arg(arg) else {
                    return;
                };
                st.offline_shown = false;
                st.process_alive = parsed.process_alive;
                if !parsed.cwd.is_empty() {
                    st.cwd = parsed.cwd.clone();
                }
                let changed = parsed.omp != st.omp;
                let replaced = changed && st.omp.is_some();
                // A re-attach can jump straight to the replacement's ready: reset the old run before the new one.
                if (st.reattaching && (changed || parsed.omp.is_none()))
                    || (replaced && (parsed.status == "ready" || parsed.status == "asleep"))
                {
                    let turn = if replaced { Turn::Null } else { Turn::Absent };
                    self.set_status(&mut st, "starting", Map::new(), true, turn);
                }
                if changed {
                    invalidate_host_close(&mut st);
                }
                st.omp = parsed.omp.clone();
                if let Some(run) = st.reattach_run.take() {
                    let run_omp = run
                        .get("hostTurn")
                        .and_then(|t| t.get("omp"))
                        .and_then(Value::as_str);
                    if run.get("hostTurn").is_none() || run_omp == st.omp.as_deref() {
                        self.emit("hostRun", run);
                    }
                }
                fn turn_of(t: &Value) -> (Option<&str>, Option<f64>) {
                    (
                        t.get("omp").and_then(Value::as_str),
                        t.get("turn").and_then(Value::as_f64),
                    )
                }
                let (turn_omp, turn_n) = parsed
                    .host_turn
                    .as_ref()
                    .map(turn_of)
                    .unwrap_or((None, None));
                let same_omp = parsed.host_turn.is_some() && turn_omp == st.omp.as_deref();
                let initial = (parsed.status == "ready" || parsed.status == "asleep")
                    && turn_n == Some(0.0)
                    && same_omp;
                // The host's tab held for an account comes as `error` with `needsAccount`.
                let held = parsed.status == "error"
                    && parsed.payload.get("needsAccount") == Some(&Value::Bool(true));
                let terminal = (parsed.status == "exited" || parsed.status == "error")
                    && !parsed.process_alive
                    && turn_n.is_some_and(|n| n > 0.0)
                    && same_omp
                    && !held
                    && parsed.payload.get("sessionHeld").is_none();
                let turn = match (&parsed.host_turn, initial || terminal) {
                    (Some(t), true) => Turn::Some(t.clone()),
                    _ => Turn::Absent,
                };
                let status = if held {
                    "waiting"
                } else {
                    parsed.status.as_str()
                };
                self.set_status(&mut st, status, parsed.payload, false, turn);
            }
            "resumeHandle" => {
                let handle = match arg {
                    Value::Null => None,
                    Value::Object(map) => {
                        let ok = map
                            .get("backend")
                            .and_then(|b| b.get("kind"))
                            .is_some_and(Value::is_string)
                            && map.get("backend").is_some_and(Value::is_object)
                            && map
                                .get("nativeId")
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.is_empty());
                        if !ok {
                            return;
                        }
                        Some(arg.clone())
                    }
                    _ => return,
                };
                let backend = handle.as_ref().and_then(|h| parse_backend(&h["backend"]));
                st.native = match (&handle, &backend) {
                    (Some(h), Some(b)) if b["kind"] != "omp" => Some((b.clone(), h.clone())),
                    _ => None,
                };
                if let Some(backend) = backend
                    && st.backend.as_ref().and_then(parse_backend).as_ref() != Some(&backend)
                {
                    st.backend = Some(backend.clone());
                    self.emit("backendResolved", backend);
                }
                self.emit("resumeHandle", handle.unwrap_or(Value::Null));
            }
            "session" => {
                let Some(parsed) = session_arg(arg) else {
                    return;
                };
                st.resume = parsed
                    .get("sessionFile")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                self.emit("session", parsed);
            }
            "bridge" => {
                if let Some(parsed) = bridge_arg(arg) {
                    self.emit("bridge", parsed);
                }
            }
            "awaitingConnection" => {
                if arg.is_boolean() {
                    self.emit(name, arg.clone());
                }
            }
            // The host's retry of this tab's failed turn: put on this computer's clock.
            "scheduledRetry" => {
                let retry = match arg {
                    Value::Null => Value::Null,
                    Value::Object(r) => {
                        let Some(remaining) = r
                            .get("remainingMs")
                            .filter(|v| nonneg(v))
                            .and_then(Value::as_f64)
                        else {
                            return;
                        };
                        let Some(attempt) =
                            r.get("attempt").and_then(Value::as_u64).filter(|n| *n > 0)
                        else {
                            return;
                        };
                        let limit = match r.get("limit") {
                            None => false,
                            Some(Value::Bool(true)) => true,
                            Some(_) => return,
                        };
                        let mut out =
                            json!({"at": clock::now_ms() as f64 + remaining, "attempt": attempt});
                        if limit {
                            out["limit"] = Value::Bool(true);
                        }
                        out
                    }
                    _ => return,
                };
                self.emit("scheduledRetry", retry);
            }
            "cutOff" => {
                let ok = arg.is_null()
                    || arg
                        .as_str()
                        .is_some_and(|s| ["off", "crash-loop", "failed"].contains(&s));
                if ok {
                    self.emit("cutOff", arg.clone());
                }
            }
            "openAsks" => {
                if let Some(asks) = open_asks_arg(arg) {
                    self.emit("openAsks", asks);
                }
            }
            // The host's reading of the turn on a re-attach: held until the status that may start the page over.
            "run" => {
                let Some(parsed) = run_arg(arg) else { return };
                if st.status == "starting" || parsed.get("hostTurn").is_some() {
                    st.reattach_run = Some(parsed);
                } else {
                    self.emit("hostRun", parsed);
                }
            }
            "signIn" => {
                let Some((active, parsed)) = sign_in_arg(arg) else {
                    return;
                };
                st.host_sign_ins = active;
                if st.host_sign_ins.is_empty() {
                    self.end_sign_in_relay(&mut st);
                }
                self.emit("signIn", parsed);
            }
            "worktreeWait" => {
                if let Some(parsed) = worktree_wait_arg(arg) {
                    self.emit(name, parsed);
                }
            }
            // The host's person deleted the session this tab shows.
            "sessionDeleted" => {
                if arg.is_null() || arg.is_string() {
                    self.emit(name, arg.clone());
                }
            }
            // A host that sent them slim: back to what a local sidecar delivers; whole ones pass through.
            "events" => {
                let Some(batch) = arg.as_array() else { return };
                let host = st.decoder.events(batch).into_owned();
                let public = host
                    .iter()
                    .map(|event| match event {
                        Value::Object(map) if map.contains_key("hostTurn") => {
                            let mut stock = map.clone();
                            stock.remove("hostTurn");
                            Value::Object(stock)
                        }
                        other => other.clone(),
                    })
                    .collect();
                self.sink.emit(Out::Events { public, host });
            }
            // One frame, or an array of them (a host that batches).
            "subagentFrame" => {
                let frames: Vec<Value> = match arg {
                    Value::Array(items) => items.clone(),
                    other => vec![other.clone()],
                };
                for frame in frames {
                    if frame.is_null() || frame == Value::Bool(false) {
                        self.emit(name, frame);
                        continue;
                    }
                    if let Some(decoded) = st.decoder.subagent_frame(&frame) {
                        let decoded = decoded.into_owned();
                        self.emit(name, decoded);
                    }
                }
            }
            "sessionInfoUpdate" => {
                // A host lane opened again starts from the newest title.
                if let Some(frame) = arg.as_object()
                    && frame.contains_key("titleSource")
                {
                    st.session_title = saved_title(frame.get("title"), frame.get("titleSource"));
                }
                self.emit(name, arg.clone());
            }
            "extensionUi" => {
                self.relay_sign_in(&mut st, arg);
                self.emit(name, arg.clone());
            }
            _ => self.emit(name, arg.clone()),
        }
    }

    /// The host's link was made again (a new client, the old one closed): the tab goes on over the new one.
    pub fn relink(self: &Arc<Self>, link: Arc<dyn TabLink>) {
        let state = {
            let mut st = self.lock();
            if st.disposed {
                return;
            }
            st.link = link;
            st.opened = None;
            st.reattach_run = None;
            st.link.state()
        };
        self.link_state_changed(state);
    }

    /// The link to the host changed state.
    pub fn link_state_changed(self: &Arc<Self>, state: LinkState) {
        let mut st = self.lock();
        if st.disposed {
            return;
        }
        invalidate_host_close(&mut st);
        if state == LinkState::Online {
            if st.wanted && st.opened.is_none() {
                // The host may still run the omp this tab showed: the page keeps it until the host's status says.
                let detail = if st.omp.is_none() {
                    Map::new()
                } else {
                    one("reconnecting", Value::Bool(true))
                };
                self.set_status(&mut st, "starting", detail, true, Turn::Absent);
                drop(st);
                self.spawn_bring_up(None);
            }
            return;
        }
        // This link session is over: the next one must re-open before anything else reaches the tab on the host.
        st.opened = None;
        st.reattach_run = None;
        if state == LinkState::Offline && st.status != "asleep" {
            self.mark_offline(&mut st);
        }
    }

    /// One side-channel frame over a live link, after the host finished (re-)attaching the tab.
    async fn deliver(self: Arc<Self>, frame: Value) -> Result<(), LinkError> {
        let opened = self.lock().opened.clone();
        let result = async {
            if let Some((_, opened)) = opened {
                wait_opened(opened).await?;
            }
            let link = self.lock().link.clone();
            link.request(
                "tab.sideChannel",
                json!({"rtab": self.rtab, "frame": frame}),
                None,
            )
            .await
        }
        .await;
        match result {
            Ok(_) => {
                // The host took the result: it never re-sends that call.
                if frame.get("type").and_then(Value::as_str) == Some("host_tool_result")
                    && let Some(id) = frame.get("id").and_then(Value::as_str)
                {
                    let st = self.lock();
                    if !st.disposed {
                        self.emit("hostReplyDelivered", Value::String(id.into()));
                    }
                }
                Ok(())
            }
            Err(error) => {
                if !is_replayable(&frame) {
                    return Err(if error.is_offline() {
                        LinkError::offline()
                    } else {
                        error
                    });
                }
                let mut st = self.lock();
                if error.is_offline() && !st.disposed {
                    queue_reply(&mut st, frame);
                }
                Ok(())
            }
        }
    }

    /// The host tab is back: its omp is the one that made these calls, so it gets the replies.
    fn replay_replies(self: &Arc<Self>, st: &mut State) {
        for frame in std::mem::take(&mut st.queued_replies) {
            let this = self.clone();
            tokio::spawn(async move {
                let _ = this.deliver(frame).await;
            });
        }
    }

    fn close_on_host(&self, st: &State) {
        if st.link.state() != LinkState::Online {
            self.sink.emit(Out::DeferClose(self.rtab.clone()));
            return;
        }
        let sent = st
            .link
            .request("tab.close", json!({"rtab": self.rtab}), None);
        let (sink, rtab) = (self.sink.clone(), self.rtab.clone());
        tokio::spawn(async move {
            if let Err(error) = sent.await
                && error.is_offline()
            {
                sink.emit(Out::DeferClose(rtab));
            }
        });
    }

    /// Fire-and-forget request; dropped while the tab is not open on a live link.
    fn notify(&self, st: &State, method: &str, params: Value) {
        if st.disposed || st.link.state() != LinkState::Online || st.opened.is_none() {
            return;
        }
        let sent = st.link.request(method, params, None);
        tokio::spawn(async move {
            let _ = sent.await;
        });
    }

    fn tab_method(&self, operation: &str) -> String {
        format!("{}.{operation}", self.tab_prefix)
    }

    fn spawn_bring_up(self: &Arc<Self>, restart: Option<(Option<String>, Option<String>)>) {
        let this = self.clone();
        tokio::spawn(async move { this.bring_up(restart).await });
    }

    fn bring_up(
        self: Arc<Self>,
        restart: Option<(Option<String>, Option<String>)>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            {
                let mut st = self.lock();
                self.begin(&mut st);
                if st.link.state() != LinkState::Online {
                    // "connecting" settles into online (a bring-up again) or offline (shown then).
                    advance(&mut st, Step::Link);
                    if st.link.state() == LinkState::Offline {
                        self.mark_offline(&mut st);
                    }
                    return;
                }
            }
            let result: Result<(), LinkError> = async {
                let not_opened = self.lock().opened.is_none();
                if not_opened {
                    let opened = self.open().await?;
                    // What the open leaves: nothing (gone, or re-attached), a start, or the restart below.
                    let start = {
                        let mut st = self.lock();
                        if st.disposed {
                            return Ok(());
                        }
                        let mut details = Map::new();
                        details.insert("attached".into(), Value::Bool(opened.attached));
                        details.insert("viewing".into(), Value::Bool(opened.viewing));
                        self.note(&st, "open", details);
                        if !opened.attached {
                            // The host no longer held the tab: a new omp, so a re-attaching page starts over.
                            if st.reattaching {
                                st.omp = None;
                                self.set_status(
                                    &mut st,
                                    "starting",
                                    Map::new(),
                                    false,
                                    Turn::Absent,
                                );
                            }
                            advance(&mut st, Step::Start);
                            true
                        } else if opened.viewing || restart.is_none() {
                            // A retry can join another window's tab. Keep its replayed status.
                            // Only the owner may restart it.
                            advance(&mut st, Step::Ready);
                            return Ok(());
                        } else {
                            false
                        }
                    };
                    if start {
                        let link = self.lock().link.clone();
                        link.request(&self.tab_method("start"), json!({"rtab": self.rtab}), None)
                            .await?;
                        let mut st = self.lock();
                        self.note(&st, "start", Map::new());
                        advance(&mut st, Step::Ready);
                        return Ok(());
                    }
                }
                advance(&mut self.lock(), Step::Start);
                let link = self.lock().link.clone();
                match &restart {
                    Some((cwd, session)) => {
                        let mut params = one("rtab", Value::String(self.rtab.clone()));
                        if let Some(cwd) = cwd.as_ref().filter(|c| !c.is_empty()) {
                            params.insert("cwd".into(), Value::String(cwd.clone()));
                        }
                        if let Some(session) = session.as_ref().filter(|s| !s.is_empty()) {
                            params.insert("sessionPath".into(), Value::String(session.clone()));
                        }
                        link.request(&self.tab_method("restart"), Value::Object(params), None)
                            .await?;
                    }
                    None => {
                        link.request(&self.tab_method("start"), json!({"rtab": self.rtab}), None)
                            .await?;
                    }
                }
                let mut st = self.lock();
                self.note(&st, "start", Map::new());
                advance(&mut st, Step::Ready);
                Ok(())
            }
            .await;
            if let Err(error) = result {
                self.bring_up_failed(error);
            }
        })
    }

    fn bring_up_failed(self: &Arc<Self>, error: LinkError) {
        let mut st = self.lock();
        if st.disposed {
            return;
        }
        let online = st.link.state() == LinkState::Online;
        // A request the host never answered with the link still up: a host too busy to answer yet, never a failed
        // start. The tab says it waits and asks again (`tab.start` is idempotent).
        let unanswered = online && error.code == "timeout";
        let step = st.pending.map(|(s, _)| s).unwrap_or(Step::Open).as_str();
        // Only older hosts use the message as the carrier. Trust a native refusal's own code.
        let legacy = match error.code.as_str() {
            "error" | "protocol" => self.ipc_code(&error),
            _ => None,
        };
        let code = legacy.as_deref().unwrap_or(&error.code);
        // Neither a peer's message nor an unknown wire code is safe to copy into diagnostics.
        let reason = match code {
            "timeout"
            | "too_large"
            | "protocol"
            | "invalid_params"
            | "internal"
            | "session_mutating"
            | "tab_closed"
            | "tab_unavailable"
            | "session_start_failed"
            | "session_registration_failed" => code,
            code if self.known_codes.contains(code) => code,
            _ => "unknown",
        };
        let mut details = one("step", Value::String(step.into()));
        details.insert("code".into(), Value::String(reason.into()));
        if code == "session_open_in_tab" {
            details.insert("holder".into(), Value::Bool(error.holder.is_some()));
        }
        self.note(
            &st,
            if unanswered { "unanswered" } else { "failed" },
            details,
        );
        if unanswered {
            let mut detail = one("slow", Value::Bool(true));
            detail.insert("message".into(), Value::String((self.unanswered_message)()));
            self.set_status(&mut st, "starting", detail, true, Turn::Absent);
            drop(st);
            self.spawn_bring_up(None);
            return;
        }
        if !online {
            if st.link.state() == LinkState::Offline {
                self.mark_offline(&mut st);
            }
            return;
        }
        match code {
            // The host deleted this session while the tab was away: the pool closes the tab.
            "session_deleted" => {
                self.settle(&mut st, None);
                let resume = st.resume.clone().map(Value::String).unwrap_or(Value::Null);
                self.emit("sessionDeleted", resume);
            }
            // The host's window closed the tab this one showed while the link was down: it ends as a view does.
            "view_ended" => {
                self.settle(&mut st, None);
                self.emit("viewEnded", Value::Null);
            }
            // Another tab on the host already shows this session: the pool shows that tab or says where it is open.
            "session_open_in_tab" => {
                self.settle(&mut st, None);
                self.emit(
                    "shownElsewhere",
                    error.holder.clone().unwrap_or(Value::Null),
                );
            }
            // The session's folder on the host is a finished Momo worktree: it closes as a deleted session's does.
            "session_folder_missing" if is_momo_worktree_folder(&st.cwd) => {
                self.settle(&mut st, None);
                self.emit("folderGone", Value::Null);
            }
            _ => {
                st.process_alive = false;
                // The link is up, so this is the host's answer: the omp the tab's asks came from is gone.
                let from_link = error.is_offline();
                let detail = one("message", Value::String(error.message.clone()));
                self.set_status(&mut st, "error", detail, from_link, Turn::Absent);
            }
        }
    }

    fn begin(&self, st: &mut State) {
        self.settle(st, None);
        st.pending = Some((Step::Open, clock::now_ms()));
    }

    fn note(&self, st: &State, step: &'static str, mut details: Map<String, Value>) {
        if let Some((_, at)) = st.pending {
            details.insert("ms".into(), json!(clock::now_ms().saturating_sub(at)));
        }
        self.sink.emit(Out::Log { step, details });
    }

    /// The bring-up ended with `status` (None: abandoned); a running tab logs how long it took.
    fn settle(&self, st: &mut State, status: Option<&str>) {
        if let Some((step, _)) = st.pending
            && status == Some("ready")
        {
            self.note(
                st,
                "ready",
                one("step", Value::String(step.as_str().into())),
            );
        }
        st.pending = None;
    }

    /// The host's answer to `tab.open` for this link session, asking once.
    fn open(self: &Arc<Self>) -> BoxFuture<'static, Result<OpenResult, LinkError>> {
        let mut st = self.lock();
        if let Some((_, opened)) = &st.opened {
            return Box::pin(wait_opened(opened.clone()));
        }
        if st.accepted_close.is_some() && !st.wanted {
            return Box::pin(async {
                Err(LinkError::new(
                    "sidecar_not_connected",
                    "The host tab is closed",
                ))
            });
        }
        st.closing_host = None;
        st.accepted_close = None;
        st.opened_once = true;
        let params = self.open_params(&st);
        st.opens += 1;
        let id = st.opens;
        let (tx, rx) = watch::channel(None);
        st.opened = Some((id, rx.clone()));
        let sent = st.link.request(&self.tab_method("open"), params, None);
        drop(st);
        let this = self.clone();
        tokio::spawn(async move {
            let result = sent.await.and_then(|raw| open_result(&raw));
            {
                let mut st = this.lock();
                match &result {
                    Ok(result) => {
                        if !result.cwd.is_empty() {
                            st.cwd = result.cwd.clone();
                        }
                        if result.viewing != st.viewing {
                            st.viewing = result.viewing;
                            if !st.disposed {
                                this.emit("shared", Value::Null);
                            }
                        }
                        // A new omp never made the calls the old one was waiting on.
                        if result.attached {
                            this.replay_replies(&mut st);
                        } else {
                            st.queued_replies.clear();
                        }
                        // An older host answers `unsupported` and suggests as before.
                        // A worker can leave its group while tab.open is outstanding.
                        let notice = json!({"rtab": this.rtab, "shown": st.shown, "groupWorker": st.group_worker});
                        this.notify(&st, "tab.shown", notice);
                    }
                    Err(_) => {
                        if opened_id(&st) == Some(id) {
                            st.opened = None;
                        }
                    }
                }
            }
            let _ = tx.send(Some(result));
        });
        Box::pin(wait_opened(rx))
    }

    fn open_params(&self, st: &State) -> Value {
        let mut params = Map::new();
        params.insert("rtab".into(), Value::String(self.rtab.clone()));
        params.insert("cwd".into(), Value::String(st.cwd.clone()));
        params.insert("kind".into(), Value::String(self.kind.clone()));
        params.insert("fresh".into(), Value::Bool(self.fresh));
        if st.group_worker {
            params.insert("groupWorker".into(), Value::Bool(true));
        }
        // The worker command follows tab.start. An explicit model has no workerRoute.
        // Send only the hint, never this computer's path or session identity.
        if self.fresh && self.agent_opened && st.resume.is_none() {
            params.insert("workerScratch".into(), Value::Bool(true));
        }
        if let Some(route) = &self.worker_route
            && st.resume.is_none()
        {
            params.insert("workerRoute".into(), route.clone());
        }
        if let Some(resume) = st.resume.as_ref().filter(|r| !r.is_empty()) {
            params.insert("sessionPath".into(), Value::String(resume.clone()));
            let listed = resume.ends_with(".jsonl")
                && self.lists_ref.as_ref().is_some_and(|lists| lists(resume));
            if self.tab_prefix == "tab"
                && (listed
                    || resume.starts_with("momo-live:")
                    || resume.starts_with("momo-journal:")
                    || resume.starts_with("momo-wsl:"))
            {
                params.insert("sessionRef".into(), Value::String(resume.clone()));
                params.insert("ownerDeviceId".into(), Value::String(st.link.device()));
            }
        }
        let resume = st.resume.as_deref().filter(|r| !r.is_empty());
        if let Some(pinned) = &st.pinned
            && resume.is_none_or(|r| r.ends_with(".jsonl"))
        {
            params.insert("backend".into(), pinned.clone());
        }
        // Only with the conversation id the handle names: any other session is a stock file there.
        if let (Some(resume), Some((backend, handle))) = (resume, &st.native)
            && native_id_of(handle) == Some(resume)
        {
            params.insert("backend".into(), backend.clone());
            params.insert("resumeHandle".into(), handle.clone());
        }
        if let Some((text, source)) = &st.session_title {
            params.insert("sessionTitle".into(), Value::String(text.clone()));
            params.insert("sessionTitleSource".into(), Value::String(source.clone()));
        }
        Value::Object(params)
    }

    /// A command for the host's omp. No deadline of this side's own: an unanswered one reads as the host's answer.
    pub async fn command(
        self: &Arc<Self>,
        command: Value,
        wanted: Option<f64>,
    ) -> Result<Value, LinkError> {
        // A caller's "no deadline" becomes the longest window the host takes.
        let timeout_ms: Option<u64> = match wanted {
            Some(w) if !w.is_finite() => Some(self.max_command_timeout_ms),
            Some(w) => Some(w.max(0.0) as u64),
            None => None,
        };
        if self.offline() {
            return Err(LinkError::offline());
        }
        let kind = command
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        // Routing belongs to the paired view. An older host can still take the
        // original worker command, and the bridge never sees a remote tab id.
        let mut command = command;
        let opener = (kind == "agent_control_worker")
            .then(|| command.as_object_mut()?.remove("reportOpener"))
            .flatten();
        // A lost aside receipt must not trigger a second delivery as a prompt.
        let turn = matches!(
            kind.as_str(),
            "steer" | "follow_up" | "prompt" | "agent_control_aside"
        );
        let mut submitted = false;
        let result: Result<Value, LinkError> = async {
            self.open().await?;
            // A page can ask through the active-tab transport before it has a runtime.
            // Check the host that actually opened, including an older host after reattach.
            if matches!(kind.as_str(), "get_model_roles" | "agent_control_review")
                && self
                    .backend()
                    .is_some_and(|backend| backend["kind"] != "omp")
                && (kind == "get_model_roles" || !self.supports_review())
            {
                let data = if kind == "get_model_roles" {
                    json!({"roles":[]})
                } else {
                    Value::Null
                };
                let mut reply =
                    json!({"type":"response","command":kind,"success":true,"data":data});
                if let Some(id) = command.get("id") {
                    reply["id"] = id.clone();
                }
                return Ok(reply);
            }
            let item = command.get("itemTab").is_some()
                || command.get("itemFirst").is_some()
                || kind == "agent_control_item_mail";
            let method = if item {
                "host.item.command".into()
            } else {
                self.tab_method("command")
            };
            let ask = |sent: &Value, fresh: bool| {
                let mut params = one("rtab", Value::String(self.rtab.clone()));
                params.insert("command".into(), sent.clone());
                if let Some(id) = &opener {
                    params.insert("reportOpener".into(), id.clone());
                }
                if let Some(t) = timeout_ms {
                    params.insert("timeoutMs".into(), json!(t));
                }
                if fresh {
                    params.insert("fresh".into(), Value::Bool(true));
                }
                let link = self.lock().link.clone();
                link.request(
                    &method,
                    Value::Object(params),
                    Some(timeout_ms.unwrap_or(HOST_COMMAND_TIMEOUT_MS) + LINK_SLACK_MS),
                )
            };
            if kind == "get_subagent_messages" || kind == "get_subagent_transcript" {
                return self.journal_read(&command, &ask).await;
            }
            let page = self.tail_key(&command);
            // The page's pictures come as references this device reads once, as a journal's do. An older host ignores
            // `imageRefs` and sends the bytes.
            let pictured = self.bytes.is_some() && kind == "get_transcript_page";
            let kept = match (&page, &self.bytes) {
                (Some(key), Some(bytes)) if command.get("ifVersion").is_none() => {
                    crate::remotebytes::transcripts::kept_page(&bytes.transcripts, key).await
                }
                _ => None,
            };
            // A fresh reader asks for the page this device kept, if the transcript is unchanged.
            let mut sent = command.clone();
            if kind == "get_transcript_page" {
                if let Some((version, _)) = &kept {
                    sent["ifVersion"] = version.clone();
                }
                if pictured {
                    sent["imageRefs"] = Value::Bool(true);
                }
            }
            submitted = turn;
            let response = ask(&sent, false).await?;
            if response.get("success") != Some(&Value::Bool(true)) {
                return Ok(response);
            }
            let Some((key, _)) = encoded_read_key(&command) else {
                return Ok(if pictured {
                    self.with_pictures(response).await
                } else {
                    response
                });
            };
            // The answer may be a delta of an earlier one; one this side lacks is asked again whole.
            let null = Value::Null;
            let decoded = {
                let mut st = self.lock();
                st.reads
                    .entry(key.clone())
                    .or_default()
                    .decode(response.get("data").unwrap_or(&null))
            };
            let data = match decoded {
                Some(data) => data,
                None => {
                    let whole = ask(&sent, true).await?;
                    if whole.get("success") != Some(&Value::Bool(true)) {
                        return Ok(whole);
                    }
                    let mut st = self.lock();
                    st.reads
                        .entry(key)
                        .or_default()
                        .decode(whole.get("data").unwrap_or(&null))
                        .unwrap_or(Value::Null)
                }
            };
            if let (Some(page), Some(bytes)) = (&page, &self.bytes) {
                if let Some((_, kept_page)) = kept
                    .as_ref()
                    .filter(|_| data.get("unchanged") == Some(&Value::Bool(true)))
                {
                    let mut answer = response;
                    answer["data"] = kept_page.clone();
                    return Ok(if pictured {
                        self.with_pictures(answer).await
                    } else {
                        answer
                    });
                }
                if let Some(version) = data.get("version").filter(|v| v.is_string())
                    && data.get("unchanged") != Some(&Value::Bool(true))
                    && data.is_object()
                {
                    let (bytes, page, version, data) =
                        (bytes.clone(), page.clone(), version.clone(), data.clone());
                    tokio::spawn(async move {
                        crate::remotebytes::transcripts::keep(
                            &bytes.transcripts,
                            bytes.transcripts_limit,
                            &page,
                            &version,
                            &data,
                        )
                        .await;
                    });
                }
            }
            let mut answer = response;
            answer["data"] = data;
            Ok(if pictured {
                self.with_pictures(answer).await
            } else {
                answer
            })
        }
        .await;
        match result {
            Ok(response) => Ok(response),
            Err(error) if turn => {
                let raw = error.code.as_str();
                let code = self
                    .ipc_code(&error)
                    .or_else(|| self.known_codes.contains(raw).then(|| raw.to_owned()));
                let response = |code: &str| {
                    json!({
                        "type": "response",
                        "command": kind,
                        "success": false,
                        "code": code,
                        "error": format!("RemoteError: {}", error.message),
                    })
                };
                let known = code
                    .as_deref()
                    .is_some_and(|c| c != "remote_timeout" && c != "remote_offline");
                if !submitted || raw == "too_large" || known {
                    return Ok(response(code.as_deref().unwrap_or("preflight_rejected")));
                }
                Ok(response("rpc_delivery_unknown"))
            }
            Err(error) if error.is_offline() => Err(LinkError::offline()),
            Err(error) => Err(error),
        }
    }

    /// Where this device keeps the tab's tail page read at `limit`: by host, the tab's session file and the limit.
    fn tail_key(&self, command: &Value) -> Option<String> {
        self.bytes.as_ref()?;
        let st = self.lock();
        let resume = st.resume.as_ref()?;
        if command.get("type").and_then(Value::as_str) != Some("get_transcript_page")
            || command.get("fromEnd") != Some(&Value::Bool(true))
            || command.get("cursor").is_some()
        {
            return None;
        }
        let limit = match command.get("limit") {
            None => "undefined".to_owned(),
            Some(limit) => crate::remote::events::js::string_of(Some(limit)),
        };
        Some(format!("{}\0{resume}\0tail\0{limit}", st.link.device()))
    }

    /// A subagent's journal: the host leaves its pictures as references this device reads once, and the journal crosses
    /// once per change. An older host ignores `imageRefs` and `tails`: it sends the bytes, and nothing it sends is kept.
    async fn journal_read<F>(&self, command: &Value, ask: &F) -> Result<Value, LinkError>
    where
        F: Fn(&Value, bool) -> BoxFuture<'static, Result<Value, LinkError>>,
    {
        let mut sent = command.clone();
        if self.bytes.is_some() {
            sent["imageRefs"] = Value::Bool(true);
        }
        let key = {
            let st = self.lock();
            match (
                &self.bytes,
                &st.resume,
                command.get("subagentId").and_then(Value::as_str),
            ) {
                (Some(_), Some(resume), Some(id))
                    if !id.is_empty() && command.get("firstPrompt") != Some(&Value::Bool(true)) =>
                {
                    Some(format!("{}\0{resume}\0subagent\0{id}", st.link.device()))
                }
                _ => None,
            }
        };
        let mut response = match (key, &self.bytes) {
            (Some(key), Some(bytes)) => {
                let from_byte = command.get("fromByte").cloned().unwrap_or(json!(0));
                let fetched: Arc<Mutex<Option<Result<Value, LinkError>>>> = Arc::default();
                let kept = fetched.clone();
                let held = crate::remotebytes::transcripts::journal(
                    &bytes.transcripts,
                    bytes.transcripts_limit,
                    &key,
                    &from_byte,
                    |from, tail| {
                        let mut asked = sent.clone();
                        asked["fromByte"] = from;
                        asked["tails"] = Value::Bool(true);
                        if let Some(tail) =
                            tail.filter(|t| t.as_str().is_some_and(|t| !t.is_empty()))
                        {
                            asked["knownTail"] = tail;
                        }
                        let request = ask(&asked, false);
                        async move {
                            let answer = request.await;
                            let data = match &answer {
                                Ok(response)
                                    if response.get("success") == Some(&Value::Bool(true)) =>
                                {
                                    Some(response.get("data").cloned().unwrap_or(Value::Null))
                                }
                                _ => None,
                            };
                            let failed = answer.as_ref().err().cloned();
                            *kept.relock() = Some(answer);
                            match failed {
                                Some(error) => {
                                    Err(crate::server::Fault::new(error.code, error.message))
                                }
                                None => Ok(data),
                            }
                        }
                    },
                )
                .await;
                let fetched = fetched.relock().take();
                let fetched = match fetched {
                    Some(fetched) => fetched?,
                    None => {
                        return Err(match held {
                            Err(fault) => LinkError::new(&fault.code, &fault.message),
                            Ok(_) => LinkError::new(
                                "protocol",
                                "The transcript cache asked the host nothing",
                            ),
                        });
                    }
                };
                match held {
                    Ok(Some(held)) if fetched.get("success") == Some(&Value::Bool(true)) => {
                        let mut response = fetched;
                        let read = response.get_mut("data").and_then(Value::as_object_mut);
                        if let Some(read) = read {
                            let mut messages = held;
                            messages.extend(
                                read.get("messages")
                                    .and_then(Value::as_array)
                                    .cloned()
                                    .unwrap_or_default(),
                            );
                            read.insert("fromByte".into(), json!(0));
                            read.insert("reset".into(), Value::Bool(false));
                            read.insert("messages".into(), Value::Array(messages));
                        }
                        response
                    }
                    _ => fetched,
                }
            }
            _ => ask(&sent, false).await?,
        };
        if self.bytes.is_some()
            && let Some(data) = response
                .get_mut("data")
                .filter(|d| d.get("messages").is_some())
        {
            let messages = data["messages"].take();
            data["messages"] = self.resolve_pictures(messages).await;
        }
        Ok(response)
    }

    /// A page's pictures in place of their references, on the answer handed out: the page this device keeps and the
    /// read decoder's base keep the references, as the host's next answer expects.
    async fn with_pictures(&self, mut response: Value) -> Value {
        if let Some(data) = response
            .get_mut("data")
            .filter(|d| d.get("messages").is_some())
        {
            let messages = data["messages"].take();
            data["messages"] = self.resolve_pictures(messages).await;
        }
        response
    }

    /// Every blob reference in `messages` replaced by its bytes: from this device's folder, else from the host once.
    async fn resolve_pictures(&self, mut messages: Value) -> Value {
        let Some(bytes) = self.bytes.clone() else {
            return messages;
        };
        let mut refs = Vec::new();
        blob_refs(&messages, None, &mut refs);
        if refs.is_empty() {
            return messages;
        }
        let mut unique: Vec<String> = Vec::new();
        for reference in refs {
            if !unique.contains(&reference) {
                unique.push(reference);
            }
        }
        let me = self.me.clone();
        let found = crate::remotebytes::blobs::resolve_refs(
            &bytes.blobs,
            bytes.blobs_limit,
            unique.clone(),
            move |reference: String| {
                let me = me.clone();
                async move {
                    let tab = me.upgrade()?;
                    let response = tab.read_blob(reference).await?;
                    if response.get("success") != Some(&Value::Bool(true)) {
                        return None;
                    }
                    response
                        .get("data")?
                        .get("data")?
                        .as_str()
                        .map(str::to_owned)
                }
            },
        )
        .await;
        let map: HashMap<String, String> = unique
            .into_iter()
            .zip(found)
            .filter_map(|(reference, data)| Some((reference, data?)))
            .collect();
        put_blobs(&mut messages, None, &map);
        messages
    }

    /// One picture's bytes from the host (`read_image_blob`), as a command of the tab's own.
    fn read_blob(self: Arc<Self>, reference: String) -> BoxFuture<'static, Option<Value>> {
        Box::pin(async move {
            if self.offline() {
                return None;
            }
            self.open().await.ok()?;
            let link = self.lock().link.clone();
            let params = json!({
                "rtab": self.rtab,
                "command": {"type": "read_image_blob", "ref": reference},
            });
            link.request(
                &self.tab_method("command"),
                params,
                Some(HOST_COMMAND_TIMEOUT_MS + LINK_SLACK_MS),
            )
            .await
            .ok()
        })
    }

    /// The host is out of reach: a link status, never an error. The tab reads `starting` with `reconnecting`.
    fn mark_offline(&self, st: &mut State) {
        if st.offline_shown {
            return;
        }
        st.offline_shown = true;
        st.process_alive = false;
        let mut detail = one("reconnecting", Value::Bool(true));
        detail.insert("message".into(), Value::String((self.offline_message)()));
        self.set_status(st, "starting", detail, true, Turn::Absent);
    }

    /// The browser page of a sign-in the host runs: the provider sends this computer's browser to the host's loopback
    /// callback, which is this computer's loopback here, so stand in on it. A newer page replaces the stand-in.
    fn relay_sign_in(&self, st: &mut State, request: &Value) {
        let Some(options) = self.sign_in.clone() else {
            return;
        };
        if st.host_sign_ins.is_empty()
            || request.get("method").and_then(Value::as_str) != Some("open_url")
            || !request.get("launchUrl").is_some_and(Value::is_string)
        {
            return;
        }
        let Some(url) = request.get("url").and_then(Value::as_str) else {
            return;
        };
        self.end_sign_in_relay(st);
        let Some(callback) = crate::remotebytes::signin::loopback_callback(url) else {
            return;
        };
        let port = options.port.unwrap_or(callback.port);
        let me = self.me.clone();
        let failure = options.failure.clone();
        let forward: crate::remotebytes::signin::Forward = Arc::new(move |path, query| {
            let me = me.clone();
            let failure = failure.clone();
            Box::pin(async move {
                let Some(tab) = me.upgrade() else {
                    return json!({"failure": failure()});
                };
                match tab.forward_sign_in_callback(path, query).await {
                    Some(page) => json!({"page": page}),
                    None => json!({"failure": failure()}),
                }
            })
        });
        let (relay, started) = crate::remotebytes::signin::start_in_core(
            callback,
            options.port,
            SIGN_IN_RELAY_TIMEOUT_MS,
            forward,
            Arc::new(|| {}),
        );
        st.sign_in_relay = Some(relay);
        let me = self.me.clone();
        tokio::spawn(async move {
            let answer = started.await;
            let Some(tab) = me.upgrade() else {
                crate::remotebytes::signin::close_relay(relay);
                return;
            };
            let st = tab.lock();
            if st.sign_in_relay != Some(relay) || st.disposed {
                drop(st);
                crate::remotebytes::signin::close_relay(relay);
                return;
            }
            match answer.get("listening") {
                Some(Value::Bool(true)) => tab.emit("signInRelay", json!({"listening": true})),
                Some(Value::Bool(false)) => {
                    tab.emit("signInRelay", json!({"listening": false, "port": port}));
                }
                _ => {}
            }
        });
    }

    fn end_sign_in_relay(&self, st: &mut State) {
        let Some(relay) = st.sign_in_relay.take() else {
            return;
        };
        crate::remotebytes::signin::close_relay(relay);
        self.emit("signInRelay", Value::Null);
    }

    /// The browser's callback to the host (`host.signIn.callback`); None when the host could not take it.
    async fn forward_sign_in_callback(&self, path: String, query: String) -> Option<Value> {
        if self.offline() {
            return None;
        }
        let tab = self.me.upgrade()?;
        tab.open().await.ok()?;
        let link = self.lock().link.clone();
        let reply = link
            .request(
                SIGN_IN_CALLBACK_METHOD,
                json!({"rtab": self.rtab, "path": path, "query": query}),
                None,
            )
            .await
            .ok()?;
        let page = reply.as_object()?;
        let status = page.get("status")?.as_f64()?;
        let ok = (100.0..=599.0).contains(&status)
            && page.get("contentType").is_some_and(Value::is_string)
            && page.get("body").is_some_and(Value::is_string);
        ok.then(|| reply.clone())
    }

    /// `from_link`: this side derived the status instead of the host's omp.
    fn set_status(
        &self,
        st: &mut State,
        status: &str,
        detail: Map<String, Value>,
        from_link: bool,
        turn: Turn,
    ) {
        if status == "starting" || status == "restarting" {
            invalidate_host_close(st);
        }
        // Only `starting` keeps a bring-up waiting; every other status ends it.
        if status != "starting" {
            self.settle(st, Some(status));
        }
        st.status = status.into();
        st.reattaching =
            status == "starting" && detail.get("reconnecting") == Some(&Value::Bool(true));
        st.detail = detail;
        st.status_from_link = from_link;
        let payload = payload_of(st);
        self.sink.emit(Out::Status {
            payload,
            turn,
            from_link,
        });
    }
}

fn image_reference<'a>(record: &'a Map<String, Value>, key: Option<&str>) -> Option<&'a str> {
    use crate::remotebytes::blobs::{is_blob_ref, is_image_position};

    let data = record.get("data")?.as_str()?;
    (is_blob_ref(data) && is_image_position(record, key)).then_some(data)
}

/// Every image whose bytes stock left as a blob reference, in order (`imageBlobSites`, image-blobs.ts).
fn blob_refs(value: &Value, key: Option<&str>, out: &mut Vec<String>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| blob_refs(item, key, out)),
        Value::Object(record) => {
            if let Some(data) = image_reference(record, key) {
                out.push(data.to_owned());
                return;
            }
            for (child_key, child) in record {
                blob_refs(child, Some(child_key), out);
            }
        }
        _ => {}
    }
}

/// Each image blob reference with bytes in `found` replaced by them; the rest stay (shown as unavailable).
fn put_blobs(value: &mut Value, key: Option<&str>, found: &HashMap<String, String>) {
    match value {
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| put_blobs(item, key, found)),
        Value::Object(record) => {
            if let Some(reference) = image_reference(record, key) {
                if let Some(data) = found.get(reference) {
                    record.insert("data".into(), Value::String(data.clone()));
                }
                return;
            }
            for (child_key, child) in record.iter_mut() {
                put_blobs(child, Some(child_key.as_str()), found);
            }
        }
        _ => {}
    }
}

fn one(key: &str, value: Value) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert(key.into(), value);
    map
}

fn payload_of(st: &State) -> Value {
    let mut payload = one("status", Value::String(st.status.clone()));
    payload.insert("cwd".into(), Value::String(st.cwd.clone()));
    payload.extend(st.detail.clone());
    Value::Object(payload)
}

fn opened_id(st: &State) -> Option<u64> {
    st.opened.as_ref().map(|(id, _)| *id)
}

fn invalidate_host_close(st: &mut State) {
    st.closing_host = None;
    if let Some(accepted) = &mut st.accepted_close {
        accepted.current = false;
    }
}

fn advance(st: &mut State, step: Step) {
    if let Some(pending) = &mut st.pending {
        pending.0 = step;
    }
}

fn queue_reply(st: &mut State, frame: Value) {
    st.queued_replies.push(frame);
    if st.queued_replies.len() > MAX_QUEUED_FRAMES {
        st.queued_replies.remove(0);
    }
}

async fn wait_opened(mut opened: Opened) -> Result<OpenResult, LinkError> {
    loop {
        if let Some(result) = opened.borrow_and_update().clone() {
            return result;
        }
        if opened.changed().await.is_err() {
            return Err(LinkError::offline());
        }
    }
}

#[test]
fn paired_start_refusals_accept_legacy_shapes_and_only_show_known_reasons() {
    let read = |detail: Value| {
        status_arg(
            &json!({"status":"error","cwd":"","kind":"agent","processAlive":false,
            "statusPayload":detail}),
        )
        .unwrap()
        .payload
    };
    let secret = "acc_example /private/workspace token";
    for detail in [
        json!({"code":"needs_account","message": secret}),
        json!({"failure":{"code":"needs_account","message": secret}}),
        json!({"needsAccount":true,"message": secret}),
    ] {
        let shown = read(detail);
        assert_eq!(shown["needsAccount"], true);
        assert!(shown["message"].as_str().unwrap().contains("Settings"));
        assert!(!json!(shown).to_string().contains("acc_"));
    }
    let login = read(json!({"code":"needs_auth","message":secret}));
    assert_eq!(login["code"], "needs_auth");
    assert!(login["message"].as_str().unwrap().contains("Sign in"));
    for detail in [
        json!({"code":"other","message":secret}),
        json!({"message":secret}),
        json!({"failure":{"code":secret,"message":secret}}),
    ] {
        let shown = read(detail);
        assert_eq!(shown["code"], "start_failed");
        assert!(!json!(shown).to_string().contains("private"));
    }
}

#[cfg(test)]
#[path = "tab_tests.rs"]
mod tests;
