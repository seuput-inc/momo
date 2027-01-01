//! The tab's pushes to pages and main's copy of its stream (docs/rust-node-removal.md, "C5. The drain"): every push
//! about a tab leaves the pool, the one sender, in the order its inputs reached it.
//!
//! **Lanes.** Every lane main opens is routed (`sidecar.open {route}`): the lane hands each event it sends main to the
//! hub thread (`hub::post`), which runs [`lane_event`] for it in the lane's order. Agent events (the lane's event
//! filter, main's `AGENT_EVENT_TYPES`) wait in the lane's batch (`drain.rs`, the core's clock). A batch leaves before a
//! response's answer (whose `pushed` is read after it), before `prompt_result`, `session_settled` and an ask, before
//! the lane's status, and when the omp starts or ends. It goes to the pool, when a pool named the lane (`spawn`
//! answers `lane`, a later lane comes as `feed lane`), and then to main as one `sidecar.events`.
//!
//! **The pool's part.** The windows wired to the tab get the batch, each through its own slimmer, after the subagent
//! frames buffered before it; the batch is then projected for the pool's rules (`feed events`), whose `TAB_STATUS`
//! follows it. Every other frame of the tab is classified by the tables main hands at open: subagent frames batch while
//! a window shows the tab, the forwarded ones (`FORWARDED_TAB_EVENTS`) go at once. The lane's status goes as
//! `SIDECAR_STATUS`.
//!
//! **Main's projection.** Main reads no `message_update` or `tool_execution_update` of a pool tab, unless a paired
//! device views the tab (the link encoder reads the whole stream) or main asked for it (`mainStream`). What main gets
//! of a `message_update` is slimmed as `sidecar/stream.rs` slims it, and the slimmer starts over whenever main missed
//! an update. A lane nobody routes (a test's) keeps sending main each frame itself.
//!
//! **Tabs without a lane** (a paired host's tab, a device's view) are fed by main (`feed page*`): their events come
//! already batched by the link, so they leave at once, after the subagent frames buffered before them.

use momo_base::relock::Relock;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::drain::{Batch, EventDrain};
use super::state::Ctx;
use crate::remote::events::slim::{PageOutputs, SharedBatch, Slimmer, main_copy};
use crate::server::Events;

/// The frame tables (were `sidecar.ts`' `FRAME_EVENTS` and the pool's `FORWARDED_TAB_EVENTS`), handed in by main at
/// open as data: the renderer and main keep reading the same definitions.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct FrameTables {
    /// Subagent frames: batched while a window shows the tab.
    pub subagent: HashSet<String>,
    /// Frame type → the `IPC_EVENTS` key a shown tab forwards it on, as `{tabId, payload}`.
    pub forward: HashMap<String, String>,
}

/// What a tab's pushes need between frames.
#[derive(Default)]
pub(super) struct PageStream {
    /// The tab's lane, once main named it.
    pub lane: Option<String>,
    /// Protect the live OMP catalog while this lane can serve its extension models.
    pub omp_catalog: Option<std::sync::Arc<()>>,
    // A turn can span two lanes. Its terminal frames stay with the tab until
    // the next start supersedes them or the continuation is refused.
    quota_generation: u64,
    quota_end: Vec<Value>,
    /// The lane whose run `quota_end` ends.
    quota_lane: Option<String>,
    /// Main asked for the whole stream (`mainStream`).
    pub main_full: bool,
    /// Subagent frames waiting for their batch.
    subagents: EventDrain,
    /// The owner's live summary survives the last window unwiring from the tab.
    roster: Option<Box<crate::hub::DesktopRoster>>,
    /// One per window wired to the tab, in wiring order.
    viewers: Vec<Viewer>,
    /// What the wired windows hold of the running calls' output.
    outputs: PageOutputs,
    /// In-flight output isn't in the committed transcript. Keep it once per tab, in hub order.
    live: LiveOutput,
    /// The deadline a hub timer waits for.
    armed: Option<Instant>,
}

/// A window wired to the tab.
struct Viewer {
    win: i64,
    /// Its first update of a message stays whole.
    slim: Slimmer,
    /// The output batch it joined at: a call whose last whole update went before it goes whole again.
    joined: u64,
}

#[derive(Default)]
struct LiveOutput {
    reply: Option<LiveReply>,
    /// Running /btw records, including the current follow-up. A final record retires its copy.
    btw: HashMap<String, Value>,
    /// A question's initial record can come from its command response alone. In that case
    /// each paused window needs just the suffix it missed, applied to its own record.
    btw_suffixes: HashMap<i64, HashMap<String, String>>,
}

struct LiveReply {
    id: Value,
    message: Value,
    blocks: BTreeMap<u64, Value>,
}

impl LiveReply {
    fn block(&mut self, index: u64, field: &str) -> &mut Value {
        self.blocks
            .entry(index)
            .or_insert_with(|| json!({"type":field,(field):""}))
    }

    fn snapshot(&self) -> Value {
        let mut event = json!({
            "type":"message_update",
            "message":self.message,
            "assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":""}
        });
        if !self.id.is_null() {
            event["messageId"] = self.id.clone();
        }
        event["message"]["content"] = Value::Array(self.blocks.values().cloned().collect());
        event
    }

    // Only append the unseen suffix of a cumulative block. Its classification can
    // still change on thinking_end, even if the close supplied no more text.
    fn prefix(&mut self, index: u64, block: &Value) {
        let Some(field @ ("text" | "thinking")) = block["type"].as_str() else {
            return;
        };
        let Some(full) = block[field].as_str() else {
            return;
        };
        let held = self.block(index, field);
        if let Value::String(body) = &mut held[field]
            && let Some(suffix) = full.get(body.len()..)
        {
            body.push_str(suffix);
        }
        if block["narration"] == true {
            held["narration"] = Value::Bool(true);
        }
    }

    fn update(&mut self, event: &Value) {
        let update = &event["assistantMessageEvent"];
        let Some(index) = update["contentIndex"].as_u64() else {
            return;
        };
        // A slimmed close can carry only the narrated block, without a new delta.
        if update["type"] == "thinking_end"
            && let Some(block) = update["partial"]["content"].get(index as usize)
            && block["type"] == "thinking"
            && block["narration"] == true
        {
            self.prefix(index, block);
            return;
        }
        let Some(delta) = update["delta"].as_str() else {
            return;
        };
        let field = match update["type"].as_str() {
            Some("text_delta") => "text",
            Some("thinking_delta") => "thinking",
            _ => return,
        };
        if let Value::String(text) = &mut self.block(index, field)[field] {
            text.push_str(delta);
        }
    }
}

impl LiveOutput {
    fn observe(&mut self, event: &Value) {
        let message = &event["message"];
        match event["type"].as_str() {
            Some("agent_start" | "agent_end") => self.reply = None,
            Some("message_end") if message["role"] == "assistant" => self.reply = None,
            Some("message_start" | "message_update") if message["role"] == "assistant" => {
                let id = &event["messageId"];
                if self.reply.as_ref().is_none_or(|reply| {
                    reply.message["timestamp"] != message["timestamp"]
                        || (!id.is_null() && !reply.id.is_null() && reply.id != *id)
                }) {
                    let mut meta = message.clone();
                    meta["content"] = Value::Array(Vec::new());
                    self.reply = Some(LiveReply {
                        id: id.clone(),
                        message: meta,
                        blocks: BTreeMap::new(),
                    });
                }
                let reply = self.reply.as_mut().expect("started above");
                if reply.id.is_null() && !id.is_null() {
                    reply.id = id.clone();
                }
                // Stock sends the whole prefix. Append only the new bytes, without cloning
                // the growing body or adding the delta it already contains a second time.
                if let Some(content) = message["content"]
                    .as_array()
                    .filter(|blocks| !blocks.is_empty())
                {
                    for (index, block) in content.iter().enumerate() {
                        reply.prefix(index as u64, block);
                    }
                } else {
                    // A native lane supplies metadata and only the new text or thinking.
                    reply.update(event);
                }
            }
            _ => {}
        }
    }

    fn btw_frame(&mut self, frame: &Value, paused: &[i64]) {
        fn latest(record: &mut Value) -> &mut Value {
            if let Some(index) = record["followUps"]
                .as_array()
                .and_then(|turns| turns.len().checked_sub(1))
            {
                &mut record["followUps"][index]
            } else {
                record
            }
        }
        if let Some(id) = frame["record"]["id"].as_str() {
            for missed in self.btw_suffixes.values_mut() {
                missed.remove(id);
            }
            let mut record = frame["record"].clone();
            if latest(&mut record)["status"] == "running" {
                self.btw.insert(id.to_owned(), record);
            } else {
                self.btw.remove(id);
            }
        } else if let (Some(id), Some(delta)) =
            (frame["recordId"].as_str(), frame["delta"].as_str())
        {
            if let Some(record) = self.btw.get_mut(id) {
                if let Value::String(answer) = &mut latest(record)["answer"] {
                    answer.push_str(delta);
                }
            } else {
                for &win in paused {
                    self.btw_suffixes
                        .entry(win)
                        .or_default()
                        .entry(id.to_owned())
                        .or_default()
                        .push_str(delta);
                }
            }
        }
    }
}

impl PageStream {
    pub(super) fn summary_agents(&self, facts: &mut Map<String, Value>) {
        let rows = self
            .roster
            .as_ref()
            .map(|roster| roster.rows())
            .unwrap_or_default();
        facts.insert("agents".into(), json!(rows));
    }

    fn clear_roster(&mut self) {
        if self.roster.take().is_some() {
            crate::hub::desktop::sessions_changed();
        }
    }

    fn reset_lane(&mut self) {
        self.live = LiveOutput::default();
        self.omp_catalog = None;
        self.clear_roster();
    }

    fn next_turn(&mut self) {
        self.quota_generation = self.quota_generation.wrapping_add(1);
        self.quota_end.clear();
    }

    pub(super) fn wired(&mut self, win: i64) {
        if !self.viewers.iter().any(|viewer| viewer.win == win) {
            self.viewers.push(Viewer {
                win,
                slim: Slimmer::new(),
                joined: self.outputs.batch(),
            });
        }
    }

    pub(super) fn unwired(&mut self, win: i64) {
        self.viewers.retain(|viewer| viewer.win != win);
        if self.viewers.is_empty() {
            // With no recipients even the call's end will bypass the encoder.
            self.outputs = PageOutputs::default();
        }
    }
}

// ---- lanes --------------------------------------------------------------------------------------------------------

/// Lanes whose events go through the hub. Read on the lane's own task for every event it sends.
static ROUTED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

/// A lane's batch and main's slimmer (hub thread).
#[derive(Default)]
struct LaneStream {
    /// Only a local omp process has a bridge the desktop can probe.
    omp_pid: Option<u32>,
    stock_spawn: Option<u64>,
    drain: EventDrain,
    /// Do not send a terminal account failure to viewers until rotation decides.
    quota_frames: Vec<Value>,
    retry_exhausted: Option<bool>,
    /// The `cmd` of the batch's first event: main fences a batch as it fenced the frames.
    cmd: Option<Value>,
    /// Main's copy of a `message_update` (`sidecar/stream.rs`).
    main: Slimmer,
    armed: Option<Instant>,
    events: Option<Events>,
    /// A native switch waits on this same ordered stream until the candidate owns its tab.
    candidate: Option<tokio::sync::mpsc::UnboundedSender<crate::sidecar::LaneEvent>>,
}

thread_local! {
    /// Each named lane's pool instance and tab.
    static LANES: RefCell<HashMap<String, (u64, String)>> = RefCell::default();
    static STREAMS: RefCell<HashMap<String, LaneStream>> = RefCell::default();
}

/// Lane `lane` sends every event through the hub from now (main opened it with `route`).
pub(crate) fn route(lane: &str) {
    ROUTED.relock().insert(lane.to_owned());
    // A deferred tab can name its lane before sidecar.open registers its inbox.
    let lane = lane.to_owned();
    crate::hub::post(move || {
        if let Some((ctx, tab)) = owner_of(&lane) {
            ctx.bind_local_lane(&tab, Some(&lane));
        }
    });
}

/// Whether lane `lane`'s events go through the hub.
pub(crate) fn routed(lane: &str) -> bool {
    ROUTED.relock().contains(lane)
}

/// Lane `lane` ended: nothing of it comes any more (its last events are queued on the hub ahead of this).
pub(crate) fn lane_ended(lane: &str) {
    if !ROUTED.relock().remove(lane) {
        return;
    }
    let lane = lane.to_owned();
    crate::hub::post(move || {
        flush_lane(&lane);
        if let Some((ctx, tab)) = owner_of(&lane) {
            ctx.flush_lane_error(&tab, &lane);
            ctx.bind_local_lane(&tab, None);
        }
        LANES.with(|lanes| lanes.borrow_mut().remove(&lane));
        STREAMS.with(|streams| streams.borrow_mut().remove(&lane));
    });
}

fn with_stream<T>(lane: &str, work: impl FnOnce(&mut LaneStream) -> T) -> T {
    STREAMS.with(|streams| work(streams.borrow_mut().entry(lane.to_owned()).or_default()))
}

pub(super) fn stock_process(lane: &str) -> Option<(u32, u64)> {
    STREAMS.with(|streams| {
        let streams = streams.borrow();
        let stream = streams.get(lane)?;
        Some((stream.omp_pid?, stream.stock_spawn?))
    })
}

/// The lane reads as one whose omp runs as `pid` under spawn `spawn`.
#[cfg(test)]
pub(super) fn test_stock_process(lane: &str, pid: u32, spawn: u64) {
    with_stream(lane, |stream| {
        stream.omp_pid = Some(pid);
        stream.stock_spawn = Some(spawn);
    });
}

pub(super) fn forget_lane(pool: u64, tab: &str, lane: &str) {
    LANES.with(|lanes| {
        let mut lanes = lanes.borrow_mut();
        if lanes
            .get(lane)
            .is_some_and(|(id, owner)| *id == pool && owner == tab)
        {
            lanes.remove(lane);
        }
    });
}

/// The pool and tab that named the lane, while that tab still has it.
fn owner_of(lane: &str) -> Option<(Ctx, String)> {
    let (pool, tab) = LANES.with(|lanes| lanes.borrow().get(lane).cloned())?;
    let ctx = super::ctx_of(pool)?;
    ctx.with(|p| {
        p.entry(&tab)
            .is_some_and(|entry| entry.page.lane.as_deref() == Some(lane))
    })
    .then_some((ctx, tab))
}

pub(super) fn candidate_events(
    lane: &str,
) -> tokio::sync::mpsc::UnboundedReceiver<crate::sidecar::LaneEvent> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    with_stream(lane, |stream| stream.candidate = Some(tx));
    rx
}

/// An event of a routed lane, on the hub thread in the lane's order. The lane moves its
/// decoded frame into the envelope. Only raw wire receivers also need a binary payload.
pub(crate) fn lane_event(
    lane: &str,
    name: &str,
    mut data: Value,
    bin: Option<Vec<u8>>,
    agent: bool,
    events: &Events,
) {
    let owner = owner_of(lane);
    if owner.is_none()
        && with_stream(lane, |stream| {
            let Some(tx) = &stream.candidate else {
                return false;
            };
            if matches!(
                name,
                "sidecar.status"
                    | "sidecar.session"
                    | "sidecar.resumeHandle"
                    | "sidecar.tabSession"
            ) {
                let _ = tx.send(crate::sidecar::LaneEvent {
                    name: name.to_owned(),
                    data: data.clone(),
                    bin: None,
                });
            }
            true
        })
    {
        return;
    }
    let desktop = owner
        .as_ref()
        .filter(|(ctx, _)| ctx.out.id() == super::DESKTOP);
    if let Some((ctx, tab)) = desktop {
        ctx.with(|pool| pool.now = momo_base::clock::now_ms() as i64);
        match name {
            "sidecar.gateAsk" => {
                if let Some(ask) = data["ask"].as_u64() {
                    super::desktop_worktree::begin(ctx, tab, lane, ask);
                }
            }
            "sidecar.agentEvent" if data["event"]["type"] == "turn_started" => {
                super::bot_usage::record(ctx, tab, crate::stats::bot::Event::Start);
            }
            "sidecar.agentEvent" if data["event"]["type"] == "turn_finished" => {
                super::bot_usage::record(ctx, tab, crate::stats::bot::Event::End);
            }
            "sidecar.agentEvent" if data["event"]["type"] == "usage" => {
                if let Some(event) = crate::stats::bot::Event::usage(&data) {
                    super::bot_usage::record(ctx, tab, event);
                }
            }
            "sidecar.status" if data["payload"]["status"] == "ready" => {
                super::session_prefs::connected(ctx, tab, false);
            }
            "sidecar.session" | "sidecar.tabSession" => {
                let identity = &data["identity"];
                let file = data["sessionPath"]
                    .as_str()
                    .or_else(|| identity["sessionFile"].as_str());
                ctx.with(|pool| {
                    if let Some(entry) = pool.entry_mut(tab) {
                        let changed = |old: Option<&str>, new: Option<&str>| {
                            old.zip(new).is_some_and(|(a, b)| !b.is_empty() && a != b)
                        };
                        if changed(entry.session_id.as_deref(), identity["sessionId"].as_str())
                            || changed(entry.session_file.as_deref(), file)
                        {
                            entry.page.clear_roster();
                        }
                    }
                });
                if name == "sidecar.session" {
                    super::peer::emit(tab, "session", identity);
                }
            }
            "sidecar.resumeHandle" => super::peer::emit(tab, "resumeHandle", &data["resumeHandle"]),
            "sidecar.bridgeState" => {
                if data["connected"] == true {
                    super::session_prefs::connected(ctx, tab, true);
                }
                let version = crate::tools::active_instance()
                    .and_then(|tools| {
                        crate::tools::omp::state(&tools)["installed"]
                            .as_str()
                            .map(str::to_owned)
                    })
                    .or_else(|| crate::stock::desktop_env().get("OMP_VERSION").cloned())
                    .unwrap_or_default();
                if let Some(pid) = with_stream(lane, |stream| stream.omp_pid)
                    && !version.is_empty()
                {
                    crate::hub::bridge_health::probe(lane, pid, &version, &data);
                }
                super::peer::emit(
                    tab,
                    "bridge",
                    &json!({
                        "ompVersion":version, "connected":data["connected"]==true,
                        "error":data["error"].as_str().unwrap_or_default()
                    }),
                );
            }
            _ => {}
        }
        if matches!(
            name,
            "sidecar.status"
                | "sidecar.resumeHandle"
                | "sidecar.session"
                | "sidecar.tabSession"
                | "sidecar.agentBackend"
        ) {
            let (ctx, tab, lane) = (ctx.clone(), tab.clone(), lane.to_owned());
            let event = crate::sidecar::LaneEvent {
                name: name.to_owned(),
                data: data.clone(),
                bin: None,
            };
            super::spawn(async move {
                if let Err(error) = super::selection::feed_desktop(&ctx, &tab, &lane, &event).await
                {
                    eprintln!("momo-core: desktop lane: {}", error.message);
                }
            });
        }
    }
    with_stream(lane, |stream| {
        stream.candidate = None;
        stream.events = desktop.is_none().then(|| events.clone());
    });
    // Consume the private payload before forwarding metadata to any wire receiver.
    let frame = if name == "sidecar.frame" {
        let frame = data
            .as_object_mut()
            .and_then(|data| data.shift_remove("frame"));
        // The pool's original wire replay injects binary frames directly, bypassing the lane.
        #[cfg(test)]
        let frame = frame.or_else(|| serde_json::from_slice(bin.as_deref()?).ok());
        frame.filter(Value::is_object)
    } else {
        None
    };
    match name {
        "sidecar.frame" if data.get("desktopSpawnId").is_some() => {
            if let Some((ctx, tab)) = desktop
                && let Some(spawn) = data["desktopSpawnId"].as_u64()
                && let Some(frame) = frame
            {
                super::desktop_slot::frame(ctx, tab, lane, spawn, &frame);
            }
        }
        "sidecar.frame" => {
            if let Some(frame) = frame {
                if agent {
                    if let Some((ctx, tab)) = desktop {
                        super::bot_usage::frame(ctx, tab, &frame);
                    }
                    let cmd = data.get("cmd").cloned().unwrap_or(Value::Null);
                    with_stream(lane, |stream| {
                        stream.cmd.get_or_insert(cmd);
                        stream.drain.event(frame, Instant::now());
                    });
                    arm_lane(lane);
                    return;
                }
                let ty = frame["type"].as_str().unwrap_or_default();
                if desktop.is_some() && ty == "checkout_files" {
                    super::desktop_checkout::changed();
                    return;
                }
                // A response nobody waits for (its caller timed out) still closes the batch before it, and a fast
                // ask must see the user message that started its turn before the pool decides who answers it.
                if matches!(ty, "response" | "prompt_result" | "session_settled")
                    || (ty == "extension_ui_request"
                        && matches!(frame["method"].as_str(), Some("ask" | "form")))
                {
                    flush_lane(lane);
                }
                if let Some((ctx, tab)) = desktop {
                    super::desktop_events::frame(ctx, tab, lane, &data, &frame);
                }
                if let Some((ctx, tab)) = &owner {
                    ctx.page_frame(tab, frame);
                }
            }
            if owner.is_some() {
                data["pooled"] = json!(true);
            }
        }
        "sidecar.answer" => {
            flush_lane(lane);
            data["pushed"] = json!(crate::pages::pushed());
        }
        "sidecar.status" => {
            flush_lane(lane);
            if let Some((ctx, tab)) = &owner {
                ctx.page_status(tab, &data["payload"]);
                if desktop.is_some() {
                    if data["payload"]["status"] == "ready" {
                        super::desktop_checkout::changed();
                    }
                    super::peer::status(ctx, tab, &data["payload"]);
                }
            }
        }
        "sidecar.spawned" | "sidecar.exited" => {
            flush_lane(lane);
            if let Some((ctx, tab)) = &owner {
                if name == "sidecar.exited" {
                    super::bot_usage::record(ctx, tab, crate::stats::bot::Event::End);
                    ctx.flush_lane_error(tab, lane);
                }
                // A process can restart on the same lane without a terminal message.
                ctx.with(|pool| {
                    if let Some(entry) = pool.entry_mut(tab) {
                        entry.page.reset_lane();
                    }
                });
            }
            if name == "sidecar.spawned"
                && let Some((_, tab)) = desktop
            {
                super::peer::spawned(tab);
            }
            with_stream(lane, |stream| {
                stream.main.reset();
                // Only a running stock omp's updates are known to hold a call's whole output; an exited one's
                // lane keeps every update until the next spawn says what runs there.
                stream.drain.whole_outputs(
                    name == "sidecar.spawned" && data["executionHost"].as_str() != Some("agent"),
                );
                stream.stock_spawn = data["spawnId"].as_u64();
                stream.omp_pid = if name == "sidecar.spawned" && data["executionHost"].is_null() {
                    data["pid"].as_u64().and_then(|pid| pid.try_into().ok())
                } else {
                    None
                };
            });
        }
        _ => {}
    }
    if desktop.is_none() {
        send(events, name, &data, bin);
    }
}

fn send(events: &Events, name: &str, data: &Value, bin: Option<Vec<u8>>) {
    match bin {
        Some(bin) => events.send_bin(name, data, bin),
        None => events.send(name, data),
    }
}

/// A hub timer for the lane's next deadline, unless one already waits for it or an earlier one.
fn arm_lane(lane: &str) {
    let due = with_stream(lane, |stream| {
        let deadline = stream.drain.deadline()?;
        if stream.armed.is_some_and(|armed| armed <= deadline) {
            return None;
        }
        stream.armed = Some(deadline);
        Some(deadline)
    });
    let Some(deadline) = due else { return };
    let lane = lane.to_owned();
    crate::hub::spawn(async move {
        tokio::time::sleep_until(deadline.into()).await;
        let batches = STREAMS.with(|streams| {
            let mut streams = streams.borrow_mut();
            let stream = streams.get_mut(&lane)?;
            if stream.armed == Some(deadline) {
                stream.armed = None;
            }
            let mut out = Vec::new();
            stream
                .drain
                .tick(Instant::now(), &mut |batch| out.push(batch));
            Some(out)
        });
        for batch in batches.into_iter().flatten() {
            if let Batch::Events(batch) = batch {
                emit_batch(&lane, batch);
            }
        }
        if STREAMS.with(|streams| streams.borrow().contains_key(&lane)) {
            arm_lane(&lane);
        }
    });
}

/// The lane's batch goes now.
pub(crate) fn flush_lane(lane: &str) {
    let batches = STREAMS.with(|streams| {
        let mut streams = streams.borrow_mut();
        let stream = streams.get_mut(lane)?;
        let mut out = Vec::new();
        stream.drain.flush_events(&mut |batch| out.push(batch));
        Some(out)
    });
    for batch in batches.into_iter().flatten() {
        if let Batch::Events(batch) = batch {
            emit_batch(lane, batch);
        }
    }
}

/// Keep the provider error off the page while the pool tries another account.
/// The rules still see the original projection, even across batch boundaries.
fn hold_quota_frames(
    stream: &mut LaneStream,
    batch: &mut Vec<Value>,
    backend: crate::agent::BackendId,
    reported: bool,
) -> Vec<Value> {
    use crate::agent::backends::antigravity::is_unknown_model_key;
    use crate::usage::rotation::{explicit, explicit_reason, unavailable};
    let held = &mut stream.quota_frames;
    let mut release = Vec::new();
    let mut visible = Vec::new();
    for event in batch.drain(..) {
        let ty = event["type"].as_str().unwrap_or_default();
        if ty == "agent_start" {
            release.clear();
            held.clear();
        } else if ty == "auto_retry_start" {
            stream.retry_exhausted = Some(
                stream.retry_exhausted == Some(true)
                    || !held.is_empty()
                    || event["errorMessage"]
                        .as_str()
                        .is_some_and(|s| explicit_reason("", s, backend)),
            );
        }
        let failed = |m: &Value| {
            m["stopReason"] == "error"
                && (!held.is_empty()
                    || m["errorMessage"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .map_or(reported || stream.retry_exhausted == Some(true), |s| {
                            explicit_reason("", s, backend) || is_unknown_model_key(s)
                        }))
        };
        let hold = match ty {
            "notice" => {
                event["level"] == "error" && (explicit(&event, backend) || unavailable(&event))
            }
            "message_start" | "message_end" | "turn_end" => failed(&event["message"]),
            "agent_end" => {
                event["isTerminal"] != false
                    && event["messages"]
                        .as_array()
                        .and_then(|ms| ms.iter().rfind(|m| m["role"] == "assistant"))
                        .is_some_and(failed)
            }
            "auto_retry_end" => {
                let previous = stream.retry_exhausted.take().unwrap_or(false);
                event["success"] != true
                    && event["finalError"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .map_or(previous || reported || !held.is_empty(), |s| {
                            explicit_reason("", s, backend)
                        })
            }
            _ => false,
        };
        if hold {
            let end =
                ty == "auto_retry_end" || (ty == "agent_end" && stream.retry_exhausted.is_none());
            held.push(event);
            if end {
                release.append(held);
            }
        } else {
            if ty == "auto_retry_end" && event["success"] == true {
                held.clear();
            } else if matches!(ty, "agent_end" | "auto_retry_end") {
                visible.append(held);
            }
            visible.push(event);
        }
    }
    *batch = visible;
    release
}

/// One batch of the lane: to the pool's windows and rules first, then main's projection of it.
fn emit_batch(lane: &str, batch: Vec<Value>) {
    let owner = owner_of(lane);
    let full = owner
        .as_ref()
        .is_none_or(|(ctx, tab)| ctx.with(|pool| pool.entry(tab).is_some_and(main_reads_whole)));
    let (out, cmd, events) = with_stream(lane, |stream| {
        if stream.events.is_none() {
            stream.cmd = None;
            return (Vec::new(), Value::Null, None);
        }
        let out = main_copy(full, &mut stream.main, &batch);
        let cmd = stream.cmd.take().unwrap_or(Value::Null);
        (out, cmd, stream.events.clone())
    });
    let pooled = owner.is_some();
    if let Some((ctx, tab)) = owner {
        let mut batch = batch;
        if batch.iter().any(|event| event["type"] == "agent_start") {
            ctx.commit_moved_run(&tab, lane);
        }
        if ctx.out.id() == super::DESKTOP
            && let Some((backend, reported)) = ctx.with(|p| {
                let entry = p.entry(&tab)?;
                entry.account_id.as_ref()?;
                let backend = entry.backend.unwrap_or(crate::agent::BackendId::Omp);
                let reported = entry
                    .tracking
                    .reported_error
                    .as_deref()
                    .is_some_and(|s| crate::usage::rotation::explicit_reason("", s, backend));
                Some((backend, reported))
            })
            && (with_stream(lane, |stream| !stream.quota_frames.is_empty())
                || batch.iter().any(|e| {
                    matches!(
                        e["type"].as_str(),
                        Some("agent_end" | "auto_retry_start" | "auto_retry_end" | "notice")
                    ) || e["message"]["stopReason"] == "error"
                }))
        {
            let projected = project_events(&batch);
            let held = with_stream(lane, |stream| {
                hold_quota_frames(stream, &mut batch, backend, reported)
            });
            if !batch.is_empty() {
                let _ = ctx.page_batch(&tab, super::peer::batch(&ctx, &tab, batch), None);
            }
            let turn = ctx.defer_quota(&tab, held);
            super::spawn(async move {
                if let Err(err) = ctx.feed_events(&tab, &Value::Array(projected)).await {
                    eprintln!("momo-core: quota batch: {}", err.message);
                }
                if let Some(turn) = turn {
                    ctx.release_quota(&tab, turn);
                }
            });
            return;
        }
        let batch = if ctx.out.id() == super::DESKTOP {
            super::peer::batch(&ctx, &tab, batch)
        } else {
            batch
        };
        let projected = ctx.page_batch(&tab, batch, None);
        ctx.feed_later(&tab, projected);
    }
    let Some(events) = events.filter(|_| !out.is_empty()) else {
        return;
    };
    let text = crate::remote::events::js::stringify(&Value::Array(out)).into_bytes();
    let mut data = json!({"tab": lane, "cmd": cmd});
    if pooled {
        data["pooled"] = json!(true);
    }
    events.send_bin("sidecar.events", &data, text);
}

/// Main reads the whole stream of a tab a paired device views (its link's encoder) or that it asked it of.
pub(super) fn main_reads_whole(entry: &super::state::Entry) -> bool {
    entry.page.main_full || !entry.device_views.is_empty()
}

// ---- the pool's side ----------------------------------------------------------------------------------------------

impl Ctx {
    fn defer_quota(&self, tab: &str, held: Vec<Value>) -> Option<(u64, u64)> {
        if held.is_empty() {
            return None;
        }
        self.with(|pool| {
            let e = pool.entry_mut(tab)?;
            e.page.quota_end.extend(held);
            e.page.quota_lane = e.page.lane.clone();
            Some((e.seq, e.page.quota_generation))
        })
    }

    /// The next run starts while the last one's refusal is still held: the turn moved to another key of the same
    /// session. Its pages still get what that run committed (the person's prompt and the refusal, as a reload reads
    /// them) before the new one: a page drops a run's live rows it never saw committed, and the prompt with them. A
    /// turn that moved to another lane has a session of its own, which never held that run.
    fn commit_moved_run(&self, tab: &str, lane: &str) {
        let end = self.with(|pool| {
            let page = &mut pool.entry_mut(tab)?.page;
            if page.quota_lane.as_deref() != Some(lane) {
                return None;
            }
            let held = std::mem::take(&mut page.quota_end);
            held.into_iter().rfind(|event| event["type"] == "agent_end")
        });
        if let Some(mut end) = end {
            // The turn goes on, so no page says it failed.
            end["isTerminal"] = json!(false);
            let _ = self.page_batch(tab, super::peer::batch(self, tab, vec![end]), None);
        }
    }

    fn release_quota(&self, tab: &str, turn: (u64, u64)) {
        if self.with(|pool| {
            pool.entry(tab).is_some_and(|e| {
                (e.seq, e.page.quota_generation) == turn && e.quota_retry.is_none()
            })
        }) {
            self.flush_quota(tab);
        }
    }

    pub(super) fn flush_quota(&self, tab: &str) {
        if let Some(held) =
            self.with(|pool| Some(std::mem::take(&mut pool.entry_mut(tab)?.page.quota_end)))
            && !held.is_empty()
        {
            let _ = self.page_batch(tab, super::peer::batch(self, tab, held), None);
        }
    }

    fn flush_lane_error(&self, tab: &str, lane: &str) {
        let held = with_stream(lane, |stream| {
            stream.retry_exhausted = None;
            std::mem::take(&mut stream.quota_frames)
        });
        self.defer_quota(tab, held);
        self.flush_quota(tab);
    }

    fn bind_local_lane(&self, tab: &str, lane: Option<&str>) {
        self.with(|pool| {
            if let Some(entry) = pool.entry_mut(tab)
                && entry.device.is_none()
                && !entry.hosted_view
            {
                entry.local_lane = lane.and_then(crate::sidecar::local_lane);
                if lane.is_none() {
                    entry.page.clear_roster();
                }
            }
        });
    }

    /// Main named the tab's lane (its `spawn` answer, or a lane it opened again). None: the tab has none.
    pub(super) fn name_lane(&self, tab: &str, lane: Option<String>) {
        let Some(previous) = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            if entry.page.lane != lane {
                entry.page.reset_lane();
            }
            Some(std::mem::replace(&mut entry.page.lane, lane.clone()))
        }) else {
            return;
        };
        self.bind_local_lane(tab, lane.as_deref());
        LANES.with(|lanes| {
            let mut lanes = lanes.borrow_mut();
            if let Some(previous) = previous.filter(|previous| Some(previous) != lane.as_ref()) {
                lanes.remove(&previous);
            }
            if let Some(lane) = lane {
                lanes.insert(lane, (self.out.id(), tab.to_owned()));
            }
        });
    }

    /// One whole frame of a lane's tab that is no agent event.
    fn page_frame(&self, tab: &str, frame: Value) {
        let Some(ty) = frame["type"].as_str().map(str::to_owned) else {
            return;
        };
        if self.frames.subagent.contains(&ty) {
            if self.out.id() == super::DESKTOP {
                // Track the owner's frame before the page-only visibility gate.
                // A paired viewer receives its roster from this same publication.
                if ty != "subagent_event"
                    && self.with(|pool| {
                        let now = pool.clock();
                        pool.entry_mut(tab)
                            .filter(|entry| entry.device.is_none() && !entry.hosted_view)
                            .is_some_and(|entry| {
                                entry
                                    .page
                                    .roster
                                    .get_or_insert_with(Default::default)
                                    .frame(&frame, now)
                            })
                    })
                {
                    crate::hub::desktop::sessions_changed();
                }
                super::peer::emit(tab, "subagentFrame", &frame);
            }
            self.page_subagent(tab, frame);
            return;
        }
        if let Some(key) = self.frames.forward.get(&ty) {
            let payload = if ty == "available_commands_update" {
                frame.get("commands").cloned().unwrap_or(Value::Null)
            } else {
                frame
            };
            if self.out.id() == super::DESKTOP
                && let Some(name) = crate::remote::devices::tabs::forwarded_event(key)
            {
                super::peer::emit(tab, name, &payload);
            }
            self.send_shown(tab, key, payload);
        }
    }

    /// Only a window showing the tab needs the full subagent frame.
    pub(super) fn page_subagent(&self, tab: &str, frame: Value) {
        let shown = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            entry.full.as_ref()?;
            entry.page.subagents.subagent(frame, Instant::now());
            Some(())
        });
        if shown.is_some() {
            self.arm(tab);
        }
    }

    /// A batch of the tab's events (its lane's, or main's for a tab without one: a paired host's link, a notice main
    /// made). `host`: what the rules read, when it differs from what the windows get (a host's stamps).
    #[must_use = "the projection is for the pool's own feed"]
    pub(super) fn page_batch(
        &self,
        tab: &str,
        events: Vec<Value>,
        host: Option<Vec<Value>>,
    ) -> Vec<Value> {
        // A worker running on a paired host has no local billing lane.
        if self.out.id() == super::DESKTOP
            && self.with(|pool| {
                pool.entry(tab)
                    .is_some_and(|e| e.device.is_some() && super::state::Pool::is_worker(e))
            })
        {
            for event in &events {
                super::bot_usage::frame(self, tab, event);
            }
        }
        // Fence old asynchronous releases before viewers can see a new start,
        // even if the new turn is on exactly the same lane.
        if events.iter().any(|e| e["type"] == "agent_start") {
            self.with(|pool| {
                if let Some(entry) = pool.entry_mut(tab) {
                    entry.page.next_turn();
                }
            });
        }
        let mut batches = self.subagent_batches(tab);
        batches.push(Batch::Events(events));
        self.page_out(tab, batches, host)
    }

    /// A tab's status: the lane's own, or main's for a tab without a lane.
    pub(super) fn page_status(&self, tab: &str, payload: &Value) {
        // A replacement lane may already be ready when it becomes the tab's owner.
        if payload["status"] == "ready" && super::model_catalog::ready(self, tab) {
            crate::tools::omp_ready();
        } else if matches!(
            payload["status"].as_str(),
            Some("starting" | "restarting" | "error" | "exited" | "asleep")
        ) {
            self.with(|pool| {
                if let Some(entry) = pool.entry_mut(tab) {
                    entry.page.omp_catalog = None;
                    if payload["status"] != "asleep" {
                        entry.page.clear_roster();
                    }
                }
            });
        }
        let payload = if payload.is_object() {
            payload.clone()
        } else {
            Value::Object(Map::new())
        };
        self.send_shown(tab, "SIDECAR_STATUS", payload);
    }

    /// Everything the tab has waiting goes now: its subagent frames, then its lane's batch.
    pub(super) fn page_flush(&self, tab: &str) {
        self.page_flush_subagents(tab);
        let lane = self.with(|pool| pool.entry(tab).and_then(|entry| entry.page.lane.clone()));
        if let Some(lane) = lane {
            flush_lane(&lane);
        }
    }

    /// The subagent frames buffered while the windows were wired.
    pub(super) fn page_flush_subagents(&self, tab: &str) {
        let batches = self.subagent_batches(tab);
        let projected = self.page_out(tab, batches, None);
        self.feed_later(tab, projected);
    }

    fn subagent_batches(&self, tab: &str) -> Vec<Batch> {
        self.with(|pool| {
            let mut out = Vec::new();
            if let Some(entry) = pool.entry_mut(tab) {
                entry
                    .page
                    .subagents
                    .flush_subagents(&mut |batch| out.push(batch));
            }
            out
        })
    }

    /// Called in the same hub job as wiring the window, before any newer delta can reach it.
    pub(super) fn restore_live_output(&self, tab: &str, win: i64) {
        self.with(|pool| {
            let Some(entry) = pool.entry_mut(tab) else {
                return;
            };
            let live = &mut entry.page.live;
            if let Some(reply) = &live.reply {
                self.send(
                    vec![win],
                    "EVENTS_BATCH",
                    tab_payload(tab, Value::Array(vec![reply.snapshot()])),
                );
            }
            for record in live.btw.values() {
                self.send(
                    vec![win],
                    "BTW_FRAME",
                    tab_payload(tab, json!({"type":"btw_record","record":record})),
                );
            }
            if let Some(suffixes) = live.btw_suffixes.remove(&win) {
                for (id, delta) in suffixes {
                    self.send(
                        vec![win],
                        "BTW_FRAME",
                        tab_payload(tab, json!({"type":"btw_delta","recordId":id,"delta":delta})),
                    );
                }
            }
        });
    }

    /// The window missed pushes: the next update of each message and each running call of its tabs goes whole.
    pub(super) fn resnapshot(&self, win: i64) {
        self.with(|pool| {
            for entry in &mut pool.entries {
                let batch = entry.page.outputs.batch();
                for viewer in &mut entry.page.viewers {
                    if viewer.win == win {
                        viewer.slim.reset();
                        viewer.joined = batch;
                    }
                }
            }
        });
    }

    /// A hub timer for the tab's subagent batch, unless one already waits for it or an earlier one.
    fn arm(&self, tab: &str) {
        let due = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            let deadline = entry.page.subagents.deadline()?;
            if entry.page.armed.is_some_and(|armed| armed <= deadline) {
                return None;
            }
            entry.page.armed = Some(deadline);
            Some((deadline, entry.seq))
        });
        let Some((deadline, seq)) = due else { return };
        let ctx = self.clone();
        let tab = tab.to_owned();
        super::spawn(async move {
            tokio::time::sleep_until(deadline.into()).await;
            let batches = ctx.with(|pool| {
                let entry = pool.entry_mut(&tab).filter(|entry| entry.seq == seq)?;
                if entry.page.armed == Some(deadline) {
                    entry.page.armed = None;
                }
                let mut out = Vec::new();
                entry
                    .page
                    .subagents
                    .tick(Instant::now(), &mut |batch| out.push(batch));
                Some(out)
            });
            let Some(batches) = batches else { return };
            let projected = ctx.page_out(&tab, batches, None);
            ctx.feed_later(&tab, projected);
            ctx.arm(&tab);
        });
    }

    /// Sends the batches in order and answers what the pool's own rules read of the events among them (the projection
    /// for `feed("events")`), for the caller to feed: at once when main fed the batch, as a task on the lane's tick.
    fn page_out(&self, tab: &str, batches: Vec<Batch>, read: Option<Vec<Value>>) -> Vec<Value> {
        let mut read = read;
        let mut projected = Vec::new();
        for batch in batches {
            match batch {
                Batch::Subagents(frames) => {
                    self.send_shown(tab, "SUBAGENT_FRAMES", Value::Array(frames));
                }
                Batch::Events(events) => {
                    self.model_wait_tab_events(tab, &events);
                    projected.extend(project_events(read.as_deref().unwrap_or(&events)));
                    self.send_events(tab, events);
                    read = None;
                }
            }
        }
        projected
    }

    /// Feeds the projection of a batch the core drained itself, after the job that sent it.
    fn feed_later(&self, tab: &str, projected: Vec<Value>) {
        if projected.is_empty() {
            return;
        }
        let ctx = self.clone();
        let tab = tab.to_owned();
        super::spawn(async move {
            if let Err(error) = ctx
                .feed(&tab, "events", &Value::Array(projected), false)
                .await
            {
                eprintln!("momo-core: the pool did not take a batch of {tab}: {error:?}");
            }
        });
    }

    /// `EVENTS_BATCH` to every window wired to the tab: the running calls' output as the windows hold it, then each
    /// window's own slimming; windows that stand at the same message get one push. The batch is changed where it
    /// stands and copied only for windows that need a slimming of their own.
    fn send_events(&self, tab: &str, mut events: Vec<Value>) {
        // A bot group's member answers in this tab: its room follows the turn, whether or not a window shows the tab.
        crate::routines::room_feeds::observe(tab, &events);
        type Group = (Vec<i64>, Option<std::sync::Arc<Vec<Value>>>);
        let groups = self.with(|pool| {
            let index = pool.index(tab)?;
            let paused: Vec<_> = pool.paused_panes(&pool.entries[index]).collect();
            let entry = &mut pool.entries[index];
            for event in &events {
                entry.page.live.observe(event);
            }
            if !paused.is_empty() {
                let status = if entry.full.is_none() {
                    // Move the final commit instead of duplicating its messages for an idle desktop.
                    events.retain(hidden_event);
                    std::mem::take(&mut events)
                } else {
                    events
                        .iter()
                        .filter(|event| hidden_event(event))
                        .cloned()
                        .collect()
                };
                if !status.is_empty() {
                    self.send(
                        paused,
                        "EVENTS_BATCH",
                        tab_payload(tab, Value::Array(status)),
                    );
                }
            }
            let wins = entry.full.clone()?;
            let page = &mut entry.page;
            for &win in &wins {
                page.wired(win);
            }
            let joined = page
                .viewers
                .iter()
                .filter(|viewer| wins.contains(&viewer.win))
                .map(|viewer| viewer.joined)
                .max()
                .unwrap_or_default();
            page.outputs.encode(&mut events, joined);
            if let [win] = wins[..] {
                let viewer = page.viewers.iter_mut().find(|viewer| viewer.win == win)?;
                viewer.slim.slim_owned(&mut events);
                return Some(vec![(wins, None)]);
            }
            let mut shared = SharedBatch::default();
            let mut groups: Vec<Group> = Vec::new();
            for win in wins {
                let Some(viewer) = page.viewers.iter_mut().find(|viewer| viewer.win == win) else {
                    continue;
                };
                let out = viewer.slim.slim_shared(&events, &mut shared);
                let same = groups.iter_mut().find(|(_, known)| match (known, &out) {
                    (None, None) => true,
                    (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
                    _ => false,
                });
                match same {
                    Some((group, _)) => group.push(win),
                    None => groups.push((vec![win], out)),
                }
            }
            Some(groups)
        });
        // There is at most one unslimmed group: the batch itself goes in its envelope. A slimmed batch only its group
        // holds (the shared batch is gone) is moved out of its `Arc`, not copied.
        for (wins, out) in groups.into_iter().flatten() {
            let payload = match out {
                Some(out) => Value::Array(
                    std::sync::Arc::try_unwrap(out).unwrap_or_else(|out| (*out).clone()),
                ),
                None => Value::Array(std::mem::take(&mut events)),
            };
            self.send(wins, "EVENTS_BATCH", tab_payload(tab, payload));
        }
    }

    /// A frame main forwards of a tab without a lane, on its `IPC_EVENTS` key.
    pub(super) fn page_forward(&self, tab: &str, key: &str, payload: Value) {
        self.send_shown(tab, key, payload);
    }

    /// `{tabId, payload}` on `key` to every window wired to the tab (`forwardActive`).
    fn send_shown(&self, tab: &str, key: &str, payload: Value) {
        let wins = self.with(|pool| {
            let Some(index) = pool.index(tab) else {
                return Vec::new();
            };
            let entry = &pool.entries[index];
            let mut wins = entry.full.clone().unwrap_or_default();
            if key == "SUBAGENT_FRAMES" {
                // Unwiring flushes frames queued before the hide for the other viewers.
                wins.retain(|win| {
                    !pool
                        .windows
                        .get(win)
                        .is_some_and(|window| window.streams_paused)
                });
            } else {
                // Keep the complete records, status, prompt answers and one-shot notices.
                let incremental = match payload["type"].as_str() {
                    Some("live_levels" | "btw_delta") => true,
                    Some("live_transcript") => payload["final"] == false,
                    _ => false,
                };
                if key == "BTW_FRAME" {
                    let paused: Vec<_> = pool.paused_panes(entry).collect();
                    pool.entries[index].page.live.btw_frame(&payload, &paused);
                    if !incremental {
                        wins.extend(paused);
                    }
                } else if !incremental {
                    wins.extend(pool.paused_panes(entry));
                }
            }
            wins
        });
        if !wins.is_empty() {
            self.send(wins, key, tab_payload(tab, payload));
        }
    }
}

/// Commit the turn once even when hidden. The messages store drives auto-speech from
/// that commit, never from the history read on restore.
fn hidden_event(event: &Value) -> bool {
    matches!(
        event["type"].as_str(),
        Some(
            "agent_start"
                | "agent_end"
                | "desktop_slot_update"
                | "auto_retry_start"
                | "auto_retry_end"
                | "retry_fallback_applied"
                | "retry_fallback_succeeded"
                | "notice"
                | "goal_time_limit_reached"
                | "ttsr_triggered"
                | "auto_compaction_start"
                | "auto_compaction_end"
                | "manual_compaction_start"
                | "manual_compaction_end"
        )
    )
}

/// Move the payload directly into the frame. json! would serialize the entire batch a second time.
fn tab_payload(tab: &str, payload: Value) -> Value {
    let mut frame = json!({"tabId": tab});
    frame["payload"] = payload;
    frame
}

// ---- what the rules read of a batch ------------------------------------------------------------------------------

/// The agent events the pool's rules read, and of each only what they read (was `sidecar-pool.ts` `projectEvents`).
pub(super) fn project_events(events: &[Value]) -> Vec<Value> {
    let mut kept = Vec::new();
    for event in events {
        let Some(ty) = event["type"].as_str() else {
            continue;
        };
        match ty {
            "agent_start"
            | "tool_execution_start"
            | "tool_execution_end"
            | "auto_compaction_start"
            | "auto_compaction_end"
            | "manual_compaction_start"
            | "manual_compaction_end" => kept.push(json!({"type": ty})),
            "agent_end" => {
                let last = super::run::last_assistant(event.get("messages"));
                let mut out = Map::new();
                out.insert("type".into(), json!(ty));
                defined(&mut out, "isTerminal", event.get("isTerminal"));
                defined(&mut out, "hostTurn", event.get("hostTurn"));
                if event["pendingWorkerReport"] == true {
                    out.insert("pendingWorkerReport".into(), Value::Bool(true));
                }
                // The projection below drops tool results. Even a terminal-only
                // batch must not authorize automatic replay after a tool ran.
                if last.is_some_and(|m| m["stopReason"] == "error")
                    && event["messages"]
                        .as_array()
                        .is_some_and(|rows| rows.iter().any(|m| m["role"] == "toolResult"))
                {
                    out.insert("ranTool".into(), Value::Bool(true));
                }
                let messages = match last {
                    Some(last) => {
                        let mut message = Map::new();
                        message.insert("role".into(), json!("assistant"));
                        defined(&mut message, "stopReason", last.get("stopReason"));
                        defined(&mut message, "errorMessage", last.get("errorMessage"));
                        if claude_retry_blocked(last) {
                            message.insert("retryBlocked".into(), json!(true));
                        }
                        let content = match &last["content"] {
                            Value::String(text) => Some(json!(text)),
                            Value::Array(parts) => Some(Value::Array(
                                parts
                                    .iter()
                                    .filter(|part| part["type"] == "text")
                                    .map(|part| {
                                        let mut text = Map::new();
                                        text.insert("type".into(), json!("text"));
                                        defined(&mut text, "text", part.get("text"));
                                        Value::Object(text)
                                    })
                                    .collect(),
                            )),
                            _ => None,
                        };
                        defined(&mut message, "content", content.as_ref());
                        vec![Value::Object(message)]
                    }
                    None => Vec::new(),
                };
                out.insert("messages".into(), Value::Array(messages));
                kept.push(Value::Object(out));
            }
            "auto_retry_start" => {
                let mut out = Map::new();
                out.insert("type".into(), json!(ty));
                for key in ["attempt", "maxAttempts", "delayMs", "errorMessage"] {
                    defined(&mut out, key, event.get(key));
                }
                kept.push(Value::Object(out));
            }
            "auto_retry_end" => {
                let mut out = Map::new();
                out.insert("type".into(), json!(ty));
                for key in ["success", "attempt", "hostTurn", "finalError"] {
                    defined(&mut out, key, event.get(key));
                }
                kept.push(Value::Object(out));
            }
            "goal_updated" => {
                let status = event["goal"]["status"].as_str().map(str::to_owned);
                kept.push(json!({"type": ty, "goal": {"status": status}}));
            }
            "notice" if event["level"] == "error" => {
                // A provider can reject the first request without producing any assistant text.
                if let Some(reason) = ["message", "code"]
                    .into_iter()
                    .find_map(|key| event[key].as_str().filter(|s| !s.trim().is_empty()))
                    .or_else(|| {
                        crate::usage::rotation::auth_error(event).then_some("authentication_error")
                    })
                {
                    let mut notice = json!({"type": ty, "message": reason});
                    for key in ["code", "resetsAtMs", "status", "statusCode"] {
                        if let Some(value) = event.get(key) {
                            notice[key] = value.clone();
                        }
                    }
                    kept.push(notice);
                }
            }
            "message_end" => {
                let message = &event["message"];
                let mut out = Map::new();
                defined(&mut out, "role", message.get("role"));
                if message["role"] == "user" {
                    out.insert("text".into(), json!(message_text(message)));
                }
                if message["role"] == "assistant" && claude_retry_blocked(message) {
                    out.insert("retryBlocked".into(), json!(true));
                }
                if message["role"] == "assistant" && message["stopReason"] == "error" {
                    defined(&mut out, "errorMessage", message.get("errorMessage"));
                }
                kept.push(json!({"type": ty, "message": out}));
            }
            _ => {}
        }
    }
    kept
}

/// `JSON.stringify` leaves out a key whose value is `undefined`.
fn defined(map: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(value) = value {
        map.insert(key.into(), value.clone());
    }
}

/// The text a user message carries (a string, or its text blocks).
fn message_text(message: &Value) -> String {
    match &message["content"] {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .map(|block| {
                if block["type"] == "text" {
                    block["text"].as_str().unwrap_or_default()
                } else {
                    ""
                }
            })
            .collect(),
        _ => String::new(),
    }
}

use momo_base::json::truthy;

/// `sidecar-run-state.ts` `claudeRetryBlocked`: a failed Claude reply stock must not replay on its own.
pub(super) fn claude_retry_blocked(last: &Value) -> bool {
    if last["stopReason"] != "error" || last["api"] != "anthropic-messages" {
        return false;
    }
    if truthy(&last["claudeApiRoute"]) {
        return true;
    }
    let content_length = match &last["content"] {
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        _ => false,
    };
    if truthy(&last["responseId"]) || last["ttft"].is_number() || content_length {
        return true;
    }
    let message = last["errorMessage"].as_str().unwrap_or_default();
    if anthropic_stream_error(message) {
        return true;
    }
    if !anthropic_api_key(&js_string(&last["provider"])) {
        return false;
    }
    if crate::resume::is_billing_cap(Some(message)) {
        return true;
    }
    !(status_code(message, "429") && crate::resume::retry_after_ms(Some(message)).is_some())
        && !status_code(message, "529")
}

/// `String(value)` of a provider field.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// `/^<code>\b/`.
fn status_code(message: &str, code: &str) -> bool {
    message.starts_with(code)
        && message
            .as_bytes()
            .get(code.len())
            .is_none_or(|next| !is_word(*next))
}

/// `/^anthropic-api-key(?:-\d+)?$/`.
fn anthropic_api_key(provider: &str) -> bool {
    let Some(rest) = provider.strip_prefix("anthropic-api-key") else {
        return false;
    };
    rest.is_empty()
        || rest
            .strip_prefix('-')
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// `/\bAnthropic stream (?:envelope )?error\b/i`.
fn anthropic_stream_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    for phrase in ["anthropic stream error", "anthropic stream envelope error"] {
        let mut from = 0;
        while let Some(at) = lower[from..].find(phrase) {
            let start = from + at;
            let end = start + phrase.len();
            let before = start == 0 || !is_word(bytes[start - 1]);
            let after = bytes.get(end).is_none_or(|next| !is_word(*next));
            if before && after {
                return true;
            }
            from = start + 1;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_unshown_tabs_roster_follows_its_own_lane_without_forwarding_frames() {
        use crate::pool::{DESKTOP, KIND, ctx_of, turn};
        let owner = crate::hub::Local {
            ask: |_, _, _| unreachable!(),
            push: |_, item| assert_ne!(item["k"], "send", "no window is watching"),
        };
        let options = turn::desktop_options(std::path::Path::new("test"));
        crate::hub::open_local(&KIND, DESKTOP, &options, owner).unwrap();
        let ctx = ctx_of(DESKTOP).unwrap();
        let tab = "unshown";
        ctx.seed(&[json!({"tab":tab,"win":1,"status":"ready","lane":"test-a","cwd":"/project"})]);
        let lifecycle = |status: &str| {
            json!({"type":"subagent_lifecycle","payload":{
                "agent":"task","index":0,"id":"worker","status":status,"description":"Initial"
            }})
        };
        ctx.page_frame(
            tab,
            json!({"type":"subagent_progress","payload":{"progress":{"id":"bad","status":"running"}}}),
        );
        assert_eq!(
            ctx.summary_facts(tab, None).await.unwrap()["agents"],
            json!([])
        );
        ctx.page_frame(tab, lifecycle("started"));
        let facts = ctx.summary_facts(tab, None).await.unwrap();
        assert_eq!(facts["agents"][0]["status"], "running");
        ctx.page_frame(
            tab,
            json!({"type":"subagent_progress","payload":{
                "agent":"task","index":0,"assignment":"Title: Read sources\nprivate instructions",
                "progress":{"id":"worker","status":"running","tokens":13,"currentTool":"read",
                    "recentOutput":["private result"],"currentToolArgs":"private arguments"}
            }}),
        );
        let facts = ctx.summary_facts(tab, None).await.unwrap();
        let worker = &facts["agents"][0];
        assert_eq!(worker["title"], "Read sources");
        assert_eq!(worker["step"], "read");
        assert_eq!(worker["tokens"], 13);
        assert!(!facts.to_string().contains("private"));
        ctx.page_frame(
            tab,
            json!({"type":"subagent_progress","payload":{
                "agent":"task","index":0,"task":"private follow-up",
                "progress":{"id":"worker","status":"running","tokens":18}
            }}),
        );
        let facts = ctx.summary_facts(tab, None).await.unwrap();
        assert_eq!(facts["agents"][0]["title"], "Read sources");
        assert_eq!(facts["agents"][0]["tokens"], 18);
        ctx.page_frame(
            tab,
            json!({"type":"subagent_lifecycle","payload":{"id":"worker","status":"completed"}}),
        );
        assert_eq!(
            ctx.summary_facts(tab, None).await.unwrap()["agents"],
            json!([])
        );
        ctx.page_frame(tab, lifecycle("started"));
        ctx.page_status(tab, &json!({"status":"restarting"}));
        assert_eq!(
            ctx.summary_facts(tab, None).await.unwrap()["agents"],
            json!([])
        );
        ctx.page_frame(tab, lifecycle("started"));
        ctx.name_lane(tab, Some("test-b".into()));
        assert_eq!(
            ctx.summary_facts(tab, None).await.unwrap()["agents"],
            json!([])
        );
        ctx.name_lane(tab, None);
        (KIND.close)(DESKTOP);
    }

    #[test]
    fn a_tab_envelope_reuses_the_message_buffer() {
        let payload = json!([{"content": "stream"}]);
        let original = payload[0]["content"].as_str().unwrap().as_ptr();
        let frame = tab_payload("tab", payload);
        assert_eq!(frame["tabId"], "tab");
        assert_eq!(
            frame["payload"][0]["content"].as_str().unwrap().as_ptr(),
            original
        );
    }

    #[test]
    fn projects_what_the_rules_read() {
        let events = vec![
            json!({"type": "message_update", "message": {"role": "assistant"}}),
            json!({"type": "agent_start", "extra": 1}),
            json!({"type": "message_end", "message": {"role": "user", "content": [{"type": "text", "text": "hi"}, {"type": "image"}]}}),
            json!({"type": "agent_end", "isTerminal": false, "messages": [
                {"role": "user", "content": "q"},
                {"role": "assistant", "stopReason": "stop", "content": [{"type": "text", "text": "a"}, {"type": "thinking"}]},
            ]}),
            json!({"type": "goal_updated", "goal": {"status": "active", "x": 1}}),
            json!({"type": "goal_updated"}),
        ];
        assert_eq!(
            project_events(&events),
            vec![
                json!({"type": "agent_start"}),
                json!({"type": "message_end", "message": {"role": "user", "text": "hi"}}),
                json!({"type": "agent_end", "isTerminal": false, "messages": [
                    {"role": "assistant", "stopReason": "stop", "content": [{"type": "text", "text": "a"}]},
                ]}),
                json!({"type": "goal_updated", "goal": {"status": "active"}}),
                json!({"type": "goal_updated", "goal": {"status": null}}),
            ]
        );
    }

    #[test]
    fn a_claude_reply_that_must_not_replay() {
        let failed = |extra: Value| {
            let mut message =
                json!({"role": "assistant", "stopReason": "error", "api": "anthropic-messages"});
            for (key, value) in extra.as_object().unwrap() {
                message[key] = value.clone();
            }
            message
        };
        assert!(!claude_retry_blocked(&json!({"stopReason": "stop"})));
        assert!(claude_retry_blocked(&failed(json!({"responseId": "r"}))));
        assert!(claude_retry_blocked(&failed(
            json!({"errorMessage": "x: Anthropic stream envelope error."})
        )));
        assert!(!claude_retry_blocked(&failed(
            json!({"errorMessage": "Anthropic streamy error"})
        )));
        assert!(!claude_retry_blocked(&failed(
            json!({"provider": "anthropic"})
        )));
        assert!(claude_retry_blocked(&failed(
            json!({"provider": "anthropic-api-key-2", "errorMessage": "500 oops"})
        )));
        assert!(!claude_retry_blocked(&failed(
            json!({"provider": "anthropic-api-key", "errorMessage": "529 overloaded"})
        )));
        assert!(!claude_retry_blocked(&failed(
            json!({"provider": "anthropic-api-key", "errorMessage": "429 slow retry-after-ms=10"})
        )));
        assert!(claude_retry_blocked(&failed(
            json!({"provider": "anthropic-api-key", "errorMessage": "4290 odd"})
        )));
    }
}

#[test]
fn quota_frames_wait_for_rotation_across_batches_without_hiding_work() {
    let backend = crate::agent::BackendId::Omp;
    let mut stream = LaneStream::default();
    let mut first = vec![
        json!({"type":"tool_execution_end"}),
        json!({"type":"notice","level":"error","code":"insufficient_quota"}),
    ];
    assert!(hold_quota_frames(&mut stream, &mut first, backend, false).is_empty());
    assert_eq!(first, vec![json!({"type":"tool_execution_end"})]);
    let mut last =
        vec![json!({"type":"agent_end","messages":[{"role":"assistant","stopReason":"error"}]})];
    let release = hold_quota_frames(&mut stream, &mut last, backend, false);
    assert!(last.is_empty() && stream.quota_frames.is_empty());
    assert_eq!(release.len(), 2);
    assert_eq!(release[1]["type"], "agent_end");
}

#[test]
fn worker_pool_auth_notice_waits_for_the_terminal_outcome() {
    let mut stream = LaneStream::default();
    let backend = crate::agent::BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
    let mut first = vec![
        json!({"type":"notice","level":"error","code":"invalid_grant","message":"request rejected"}),
    ];
    assert!(hold_quota_frames(&mut stream, &mut first, backend, false).is_empty());
    assert!(first.is_empty());
    let mut end =
        vec![json!({"type":"agent_end","messages":[{"role":"assistant","stopReason":"error"}]})];
    assert_eq!(
        hold_quota_frames(&mut stream, &mut end, backend, false).len(),
        2
    );
    assert!(end.is_empty());
}

#[test]
fn unknown_model_key_waits_for_recovery_and_keeps_the_unprocessed_report_signal() {
    use crate::agent::{BackendId, ProviderCliKind};
    let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
    let mut stream = LaneStream::default();
    let error = "The model is unavailable. Choose another model or account to continue.";
    let mut first =
        vec![json!({"type":"notice","level":"error","code":"model_not_found","message":error})];
    let mut last = vec![
        json!({"type":"agent_end","pendingWorkerReport":true,"messages":[
            {"role":"assistant","stopReason":"error","errorMessage":error}
        ]}),
    ];
    let projected = project_events(&last);
    assert!(hold_quota_frames(&mut stream, &mut first, backend, false).is_empty());
    assert!(first.is_empty());
    let held = hold_quota_frames(&mut stream, &mut last, backend, false);
    assert!(last.is_empty());
    assert_eq!(held.len(), 2);
    assert_eq!(projected[0]["pendingWorkerReport"], true);
}

#[test]
fn quota_retry_end_uses_the_reported_error_if_stock_omits_final_error() {
    let backend = crate::agent::BackendId::Omp;
    for reported in [true, false] {
        let mut stream = LaneStream::default();
        let mut events = vec![json!({"type":"auto_retry_end","success":false})];
        if !reported {
            events.insert(
                0,
                json!({"type":"auto_retry_start","errorMessage":"out of credits"}),
            );
        }
        let held = hold_quota_frames(&mut stream, &mut events, backend, reported);
        assert_eq!(held, [json!({"type":"auto_retry_end","success":false})]);
        assert!(events.iter().all(|e| e["type"] != "auto_retry_end"));
    }
}

#[tokio::test]
async fn quota_frames_belong_to_one_turn_even_across_a_failed_switch_or_exit() {
    thread_local! {
        static SENT: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
    }
    let take = || SENT.take();
    let local = crate::hub::Local {
        ask: |id, q, item| {
            if q == "switchBackend" {
                super::ctx_of(id)
                    .unwrap()
                    .name_lane("quota-view", Some("quota-replacement".into()));
                return Box::pin(async {
                    Ok(json!({"switched":true, "lane":"quota-replacement"}))
                });
            }
            SENT.with_borrow_mut(|out| out.push(json!({"ask":q, "item":item})));
            Box::pin(async { Ok(Value::Null) })
        },
        push: |_, item| SENT.with_borrow_mut(|out| out.push(item)),
    };
    crate::hub::open_local(&super::KIND, super::DESKTOP, &json!({}), local).unwrap();
    let ctx = super::ctx_of(super::DESKTOP).unwrap();
    let tab = "quota-view";
    let mut entry = super::state::Entry::new(1, tab.into(), 6, "agent".into(), "ready".into());
    entry.full = Some(vec![6]);
    entry.cwd = Some("/work".into());
    let dir = tempfile::tempdir().unwrap();
    let registry = crate::accounts::registry_for_dir(dir.path());
    let [first, second] = super::turn::quota_accounts(&registry);
    entry.backend = Some(first.backend);
    entry.account_id = Some(first.id.clone());
    entry.model_id = Some(first.cached_models[0].id.clone());
    ctx.with(|p| {
        p.accounts_override = Some(registry);
        p.entries.push(entry);
    });
    let _commands = crate::sidecar::register_test_command_lane_with_state(
        &first.id,
        Some(json!({"messages":[{"role":"user","content":"hello"}]})),
    );
    let (_handle, _calls) = crate::sidecar::register_test_bridge_lane("quota-replacement");
    ctx.name_lane(tab, Some(first.id.clone()));
    let error = json!({"type":"notice","level":"error","message":"out of credits"});
    let end = json!({"type":"agent_end","messages":[{"role":"assistant","stopReason":"error"}]});
    let held = vec![error.clone(), end];
    let stale = ctx.defer_quota(tab, held.clone()).unwrap();
    let _ = ctx.page_batch(tab, vec![json!({"type":"agent_start"})], None);
    take();
    let current = ctx.defer_quota(tab, held.clone()).unwrap();
    ctx.release_quota(tab, stale);
    assert!(take().is_empty());
    // The bridge-only replacement commits but refuses turn_target.
    ctx.feed_events(tab, &Value::Array(project_events(&held)))
        .await
        .unwrap();
    ctx.with(|p| {
        let entry = &p.entries[0];
        assert_eq!(entry.account_id.as_ref(), Some(&second.id));
        assert!(entry.local_lane.is_some() && !entry.reject_close_busy());
    });
    ctx.release_quota(tab, current);
    let sent = take();
    let batches: Vec<_> = sent
        .iter()
        .filter(|f| f["channel"] == "EVENTS_BATCH")
        .collect();
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0]["data"]["payload"], json!(held));

    // A prompt that got a positive response without agent_start remains held
    // until the corresponding prompt_result, never a sibling's result.
    ctx.with(|p| {
        let e = &mut p.entries[0];
        let token = e.begin_quota_retry();
        e.quota_tried.push(crate::usage::rotation::TriedRoute {
            account_id: "spent".into(),
            provider: None,
            model: None,
        });
        assert!(
            e.tracking
                .run
                .dispatch_pending_start(token, Some("retry".into()))
        );
    });
    let pending = ctx.defer_quota(tab, held.clone()).unwrap();
    ctx.release_quota(tab, pending);
    ctx.feed(tab, "promptNoAgent", &json!({"id":"other"}), false)
        .await
        .unwrap();
    assert!(ctx.with(|p| p.entries[0].busy()));
    assert!(take().is_empty());
    ctx.feed(tab, "promptNoAgent", &json!({"id":"retry"}), false)
        .await
        .unwrap();
    assert!(ctx.with(|p| !p.entries[0].reject_close_busy() && p.entries[0].quota_tried.is_empty()));
    let sent = take();
    assert_eq!(sent[0]["data"]["payload"], json!(held));
    assert!(
        sent.iter()
            .any(|f| f["channel"] == "TAB_STATUS" && f["data"]["status"] == "ready"),
        "{sent:?}"
    );
    assert!(sent.iter().any(|f| f["ask"] == "onRunningChange"));
    assert!(
        sent.iter()
            .any(|f| f["ask"] == "announce" && f["item"]["activity"]["type"] == "idle")
    );

    let (frames, _) = tokio::sync::mpsc::unbounded_channel();
    let events = Events::new(&frames);
    with_stream("quota-replacement", |stream| {
        stream.quota_frames.push(error.clone())
    });
    lane_event(
        "quota-replacement",
        "sidecar.exited",
        json!({}),
        None,
        false,
        &events,
    );
    assert_eq!(take()[0]["data"]["payload"], json!([error]));
    ctx.flush_lane_error(tab, "quota-replacement");
    assert!(take().is_empty());
    crate::sidecar::unregister_test_lane(&first.id);
    crate::sidecar::unregister_test_lane("quota-replacement");
}

/// A running call's output through the pool's sender: each window rebuilds every update exactly, and a window that
/// joins, is wired again (its tab shown again) or asks to start over (a paired page that missed pushes) gets the whole
/// output first, in the one push the tab's windows share.
#[tokio::test]
async fn running_output_reaches_the_windows_once_and_whole_where_they_hold_none() {
    use crate::remote::events::slim::{OUTPUT_SEQ, PageOutputsReader};
    thread_local! {
        static SENT: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
    }
    let local = crate::hub::Local {
        ask: |_, _, _| Box::pin(async { Ok(Value::Null) }),
        push: |_, item| SENT.with_borrow_mut(|out| out.push(item)),
    };
    crate::hub::open_local(&super::KIND, 717, &json!({}), local).unwrap();
    let ctx = super::ctx_of(717).unwrap();
    let tab = "output-view";
    let mut entry = super::state::Entry::new(1, tab.into(), 6, "agent".into(), "ready".into());
    entry.full = Some(vec![6]);
    ctx.with(|p| p.entries.push(entry));
    let log = |lines: usize| -> String {
        (0..lines)
            .map(|line| format!("[{line:>3}] Compiling crate-{line} v0.{line}.0\n"))
            .collect()
    };
    let mut pages: HashMap<i64, PageOutputsReader> = HashMap::new();
    // Sends `log(lines)` and answers the pushes' windows and whether the output went whole.
    let mut step = |lines: usize| -> Vec<(Vec<i64>, bool)> {
        let batch = vec![
            json!({"type": "tool_execution_update", "toolCallId": "c1", "toolName": "bash",
            "args": {"command": "make"}, "partialResult": {"content": [{"type": "text", "text": log(lines)}]}}),
        ];
        let _ = ctx.page_batch(tab, batch.clone(), None);
        SENT.take()
            .into_iter()
            .filter(|item| item["channel"] == "EVENTS_BATCH")
            .map(|item| {
                let wins: Vec<i64> = serde_json::from_value(item["wins"].clone()).unwrap();
                let payload = item["data"]["payload"].as_array().unwrap().clone();
                assert!(payload[0].get(OUTPUT_SEQ).is_some());
                for win in &wins {
                    let rebuilt = pages.entry(*win).or_default().read(&payload);
                    assert_eq!(rebuilt, batch, "window {win}, {lines} lines");
                }
                (wins, payload[0]["partialResult"]["content"].is_array())
            })
            .collect()
    };
    let wire = |win: i64, on: bool| {
        ctx.with(|p| {
            let entry = p.entry_mut(tab).unwrap();
            let wins = entry.full.get_or_insert_with(Vec::new);
            if on {
                entry.page.wired(win);
                wins.push(win);
            } else {
                entry.page.unwired(win);
                wins.retain(|known| *known != win);
            }
        })
    };
    assert_eq!(step(10), [(vec![6], true)]);
    assert_eq!(step(11), [(vec![6], false)]);
    wire(7, true);
    assert_eq!(step(12), [(vec![6, 7], true)]);
    assert_eq!(step(13), [(vec![6, 7], false)]);
    ctx.resnapshot(7);
    assert_eq!(step(14), [(vec![6, 7], true)]);
    assert_eq!(step(15), [(vec![6, 7], false)]);
    // The tab hidden in window 6 and shown again: that window's page dropped nothing, but the core cannot know it.
    wire(6, false);
    assert_eq!(step(16), [(vec![7], false)]);
    wire(6, true);
    assert_eq!(step(17), [(vec![7, 6], true)]);
    assert_eq!(step(18), [(vec![7, 6], false)]);
}

/// A batch keeps only a call's latest whole output while a stock omp runs on the lane: once it exits, the lane keeps
/// every update until the next spawn says what runs there, and an agent backend's lane (updates that carry only what
/// was added) never drops one.
#[test]
fn a_lane_keeps_only_a_calls_latest_output_while_a_stock_omp_runs_on_it() {
    let (frames, _) = tokio::sync::mpsc::unbounded_channel();
    let events = Events::new(&frames);
    let lane = "whole-outputs";
    let kept = || {
        with_stream(lane, |stream| {
            let now = Instant::now();
            for text in ["make\n", "make\nok\n"] {
                stream.drain.event(
                    json!({"type": "tool_execution_update", "toolCallId": "c1", "toolName": "bash",
                    "partialResult": {"content": [{"type": "text", "text": text}]}}),
                    now,
                );
            }
            let mut kept = Vec::new();
            stream.drain.flush_events(&mut |batch| {
                if let Batch::Events(batch) = batch {
                    kept.extend(batch);
                }
            });
            kept.len()
        })
    };
    let spawned = |data: Value| lane_event(lane, "sidecar.spawned", data, None, false, &events);
    assert_eq!(kept(), 2, "nothing spawned yet");
    spawned(json!({"pid": 4242}));
    assert_eq!(kept(), 1, "stock omp");
    lane_event(lane, "sidecar.exited", json!({}), None, false, &events);
    assert_eq!(kept(), 2, "exited");
    spawned(json!({"pid": 4243, "executionHost": "wsl"}));
    assert_eq!(kept(), 1, "WSL omp");
    spawned(json!({"executionHost": "agent"}));
    assert_eq!(kept(), 2, "agent backend");
    STREAMS.with(|streams| streams.borrow_mut().remove(lane));
}

#[cfg(test)]
#[test]
fn a_routed_update_reaches_the_batch_as_a_value_without_wire_bytes() {
    let (events, _keep, _frames) = crate::server::Events::capture();
    let lane = "decoded-update";
    let update =
        json!({"type":"message_update","message":{"role":"assistant","timestamp":7,"content":[]}});
    let data = json!({"cmd":3,"frame":update});
    let snapshot = data["frame"]["message"]["role"].as_str().unwrap().as_ptr();
    lane_event(lane, "sidecar.frame", data, None, true, &events);
    let mut received = vec![];
    with_stream(lane, |stream| {
        stream.drain.flush_events(&mut |batch| {
            if let Batch::Events(frames) = batch {
                received.extend(frames);
            }
        })
    });
    STREAMS.with(|streams| streams.borrow_mut().remove(lane));
    assert_eq!(received, [update]);
    assert_eq!(
        snapshot,
        received[0]["message"]["role"].as_str().unwrap().as_ptr()
    );
}

/// A key's refusal moves the turn to the account's other key in the same session: the pages keep the prompt the refused
/// run holds. Its end was dropped with the refusal, and the prompt left the chat until a reload (#1040).
#[tokio::test]
async fn a_turn_that_moves_to_another_key_keeps_the_refused_prompt_on_its_pages() {
    thread_local! {
        static SENT: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
    }
    let local = crate::hub::Local {
        ask: |_, _, _| Box::pin(async { Ok(Value::Null) }),
        push: |_, item| SENT.with_borrow_mut(|out| out.push(item)),
    };
    crate::hub::open_local(&super::KIND, super::DESKTOP, &json!({}), local).unwrap();
    let ctx = super::ctx_of(super::DESKTOP).unwrap();
    let tab = "moved-key";
    let mut entry = super::state::Entry::new(1, tab.into(), 6, "agent".into(), "ready".into());
    entry.full = Some(vec![6]);
    entry.cwd = Some("/work".into());
    entry.account_id = Some("one-profile".into());
    ctx.with(|p| p.entries.push(entry));
    let error = r#"400 {"type":"error","error":{"message":"Your credit balance is too low"}}"#;
    let end = json!({"type":"agent_end","isTerminal":true,"messages":[
        {"role":"user","entryId":"u1","content":"fix the build"},
        {"role":"assistant","entryId":"a1","stopReason":"error","errorMessage":error,"content":[]},
    ]});
    let shown = || -> Vec<Value> {
        SENT.take()
            .iter()
            .filter(|frame| frame["channel"] == "EVENTS_BATCH")
            .flat_map(|frame| frame["data"]["payload"].as_array().unwrap().clone())
            .collect()
    };
    for same_lane in [true, false] {
        ctx.name_lane(tab, Some("first-key".into()));
        emit_batch("first-key", vec![end.clone()]);
        assert_eq!(
            shown(),
            Vec::<Value>::new(),
            "the refusal waits for the rotation"
        );
        let lane = if same_lane {
            "first-key"
        } else {
            "second-account"
        };
        ctx.name_lane(tab, Some(lane.into()));
        emit_batch(lane, vec![json!({"type":"agent_start"})]);
        let mut events = shown();
        assert_eq!(events.pop().unwrap()["type"], "agent_start");
        if same_lane {
            let mut committed = end.clone();
            committed["isTerminal"] = json!(false);
            assert_eq!(events, [committed]);
        } else {
            assert!(
                events.is_empty(),
                "another session never held that run: {events:?}"
            );
        }
    }
    ctx.name_lane(tab, None);
    (super::KIND.close)(super::DESKTOP);
}
