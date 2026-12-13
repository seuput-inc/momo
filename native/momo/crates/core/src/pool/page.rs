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
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::drain::{Batch, EventDrain};
use super::state::Ctx;
use crate::remote::events::slim::{SharedBatch, Slimmer, main_copy};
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
    /// Main asked for the whole stream (`mainStream`).
    pub main_full: bool,
    /// Subagent frames waiting for their batch.
    subagents: EventDrain,
    /// One per window wired to the tab, in wiring order: its first update of a message stays whole.
    slim: Vec<(i64, Slimmer)>,
    /// The deadline a hub timer waits for.
    armed: Option<Instant>,
}

impl PageStream {
    pub(super) fn wired(&mut self, win: i64) {
        if !self.slim.iter().any(|(id, _)| *id == win) {
            self.slim.push((win, Slimmer::new()));
        }
    }

    pub(super) fn unwired(&mut self, win: i64) {
        self.slim.retain(|(id, _)| *id != win);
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
    drain: EventDrain,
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
            ctx.bind_local_lane(&tab, None);
        }
        LANES.with(|lanes| lanes.borrow_mut().remove(&lane));
        STREAMS.with(|streams| streams.borrow_mut().remove(&lane));
    });
}

fn with_stream<T>(lane: &str, work: impl FnOnce(&mut LaneStream) -> T) -> T {
    STREAMS.with(|streams| work(streams.borrow_mut().entry(lane.to_owned()).or_default()))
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

/// An event of a routed lane, on the hub thread in the lane's order. `bin` is omp's line as it wrote it; `agent`: the
/// frame is one of the lane's agent events.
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
            "sidecar.session" => super::peer::emit(tab, "session", &data["identity"]),
            "sidecar.resumeHandle" => super::peer::emit(tab, "resumeHandle", &data["resumeHandle"]),
            "sidecar.bridgeState" => {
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
    match name {
        "sidecar.frame" if data.get("desktopSpawnId").is_some() => {
            if let Some((ctx, tab)) = desktop
                && let Some(spawn) = data["desktopSpawnId"].as_u64()
                && let Some(frame) = bin
                    .as_deref()
                    .and_then(|b| serde_json::from_slice::<Value>(b).ok())
            {
                super::desktop_slot::frame(ctx, tab, lane, spawn, &frame);
            }
        }
        "sidecar.frame" => {
            let frame = bin
                .as_deref()
                .and_then(|raw| serde_json::from_slice::<Value>(raw).ok())
                .filter(Value::is_object);
            if let Some(frame) = frame {
                if agent {
                    if let Some((_, tab)) = desktop {
                        super::desktop_autopilot::frame(tab, &frame);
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
                    super::peer::status(ctx, tab, &data["payload"]);
                }
            }
        }
        "sidecar.spawned" | "sidecar.exited" => {
            flush_lane(lane);
            if name == "sidecar.spawned"
                && let Some((_, tab)) = desktop
            {
                super::peer::spawned(tab);
            }
            with_stream(lane, |stream| {
                stream.main.reset();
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
    fn bind_local_lane(&self, tab: &str, lane: Option<&str>) {
        self.with(|pool| {
            if let Some(entry) = pool.entry_mut(tab)
                && entry.device.is_none()
                && !entry.hosted_view
            {
                entry.local_lane = lane.and_then(crate::sidecar::local_lane);
            }
        });
    }

    /// Main named the tab's lane (its `spawn` answer, or a lane it opened again). None: the tab has none.
    pub(super) fn name_lane(&self, tab: &str, lane: Option<String>) {
        let Some(previous) = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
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

    /// A subagent frame: batched while a window shows the tab, dropped otherwise (nobody reads it).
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
        let mut batches = self.subagent_batches(tab);
        // The overlay only touches autopilot_update, which project_events ignores.
        let events = events
            .into_iter()
            .map(|event| {
                if event["type"] == "autopilot_update" {
                    self.autopilot_overlay(tab, event)
                } else {
                    event
                }
            })
            .collect();
        batches.push(Batch::Events(events));
        self.page_out(tab, batches, host)
    }

    /// A tab's status: the lane's own, or main's for a tab without a lane.
    pub(super) fn page_status(&self, tab: &str, payload: &Value) {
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

    /// The window missed pushes: the next update of each message of its tabs goes whole.
    pub(super) fn resnapshot(&self, win: i64) {
        self.with(|pool| {
            for entry in &mut pool.entries {
                for (id, slim) in &mut entry.page.slim {
                    if *id == win {
                        slim.reset();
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

    /// `EVENTS_BATCH` to every window wired to the tab, each slimmed by its own slimmer; windows that stand at the
    /// same message get one push.
    fn send_events(&self, tab: &str, events: Vec<Value>) {
        type Group = (Vec<i64>, Option<std::sync::Arc<[Value]>>);
        let groups = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            let wins = entry.full.clone()?;
            let mut shared = SharedBatch::default();
            let mut groups: Vec<Group> = Vec::new();
            for win in wins {
                entry.page.wired(win);
                let Some((_, slim)) = entry.page.slim.iter_mut().find(|(id, _)| *id == win) else {
                    continue;
                };
                let out = slim.slim_shared(&events, &mut shared);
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
        // There is at most one unslimmed group. Move the original events into its envelope.
        let mut events = events;
        for (wins, out) in groups.into_iter().flatten() {
            let payload = match out {
                Some(out) => Value::Array(out.to_vec()),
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
        let wins = self.with(|pool| pool.entry(tab).and_then(|entry| entry.full.clone()));
        if let Some(wins) = wins {
            self.send(wins, key, tab_payload(tab, payload));
        }
    }

    /// The bridge's `autopilot_update` with what only the run's coordinator knows (main's `Autopilot.overlay`).
    fn autopilot_overlay(&self, tab: &str, mut frame: Value) -> Value {
        let busy =
            |child: &str| self.with(|pool| pool.entry(child).is_some_and(|entry| entry.busy()));
        if let Some(status) =
            crate::autopilot::page_status(tab, frame.get("status").unwrap_or(&Value::Null), &busy)
        {
            frame["status"] = status;
        }
        frame
    }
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
                let last = event["messages"]
                    .as_array()
                    .and_then(|messages| messages.iter().rev().find(|m| m["role"] == "assistant"));
                let mut out = Map::new();
                out.insert("type".into(), json!(ty));
                defined(&mut out, "isTerminal", event.get("isTerminal"));
                defined(&mut out, "hostTurn", event.get("hostTurn"));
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
                {
                    let mut notice = json!({"type": ty, "message": reason});
                    for key in ["code", "resetsAtMs"] {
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
            json!({"type": "autopilot_update", "status": {"busy": true}}),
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
