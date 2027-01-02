//! Protocol 2 reads are scoped to exactly one host. Neither the local store nor this host's
//! version chain contains a paired host's rows.

use crate::relock::Relock;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::fail::{Fail, R, fail};
use super::super::host::HostState;
use super::super::js::{one_line, trim};
use super::super::sessions::queue::item_starts;
use super::super::state::{BackgroundTaskInfo, LiveWorkerInfo, WorkerRead};
use super::super::types::{
    ControlTab, DeviceState, Schedule, ScheduleEvent, ScheduleFrequency, ScheduleRun,
    SchedulesState,
};
use super::super::util::join;
use super::super::wrap::AGENT_SCHEDULE_PREFIX;
use super::bots::{
    BotView, collect_worker_items, new_id, validate_item_batch, worker_links, worker_state,
    worker_tab,
};
use super::item_landing::Landings;
use super::item_project::ItemProjects;
use super::items::{
    active_reviews, board_item, board_links, board_session, item_sessions, item_store_error,
    read_facts, session_meter, session_state, work_tab,
};
use crate::agentctl::journal::bots::{BotRecord, WORKERS_KEPT, specialty};
use crate::agentctl::journal::items::{
    EvidenceSource, EvidenceStatus, HistoryCursor, ItemMeter, ItemRecord, Items, STATUSES,
    parse_iso,
};
use crate::remote::devices::host_call::FeedRefresh;
pub use crate::remote::devices::host_call::ITEMS_QUERY as PEER_QUERY;
use crate::routines::sidebar_projects::{Listed, listed};

const MAX_SAFE: u64 = (1 << 53) - 1;
pub const PEER_CHANGE: &str = "host.bots.itemsChange";
/// Bound simultaneous session reads while returning a line for every running worker.
pub(super) const LIVE_BATCH: usize = 8;

fn invalid() -> Fail {
    Fail::Tool("Invalid protocol 2 item query.".into())
}

fn text(v: &Value, max: usize) -> R<&str> {
    v.as_str()
        .filter(|s| {
            !s.is_empty()
                && trim(s) == *s
                && !s.contains(char::is_control)
                && s.encode_utf16().take(max + 1).count() <= max
        })
        .ok_or_else(invalid)
}

fn integer(v: &Value, min: u64, max: u64) -> R<u64> {
    v.as_u64()
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(invalid)
}

const CURSOR: &[&str] = &["at", "number"];

fn keys(v: &Value, allowed: &[&str]) -> R<()> {
    if v.as_object()
        .is_some_and(|obj| obj.keys().all(|key| allowed.contains(&key.as_str())))
    {
        Ok(())
    } else {
        Err(invalid())
    }
}

// A newer host can add fields to replies. Never copy its additions into a follow-up request.
fn reply_fields(value: &mut Value, known: &[&str]) -> R<()> {
    value
        .as_object_mut()
        .ok_or_else(invalid)?
        .retain(|key, _| known.contains(&key.as_str()));
    Ok(())
}

// A peer predating botRates can answer with Home. Keep only the requested bot's meter,
// and never mistake a malformed response for a refusal of the new query.
fn project_rates(answer: &mut Value, bot: &str) -> R<()> {
    reply_fields(answer, &["protocol", "bot", "workers", "legacy"])?;
    if answer["bot"] != bot || answer.get("legacy").is_some_and(|v| v != true) {
        return Err(invalid());
    }
    for worker in answer["workers"].as_array_mut().ok_or_else(invalid)? {
        reply_fields(worker, &["session", "device", "state", "itemId", "live"])?;
        if !worker["session"].is_string()
            || !matches!(
                worker["state"].as_str(),
                Some("working" | "idle" | "closed")
            )
            || ["device", "itemId"]
                .iter()
                .any(|k| worker.get(*k).is_some_and(|v| !v.is_string()))
        {
            return Err(invalid());
        }
        if let Some(live) = worker.get_mut("live") {
            reply_fields(
                live,
                &["phase", "elapsed", "tokensPerSecond", "estimatedRate"],
            )?;
            if live.get("phase").is_some_and(|v| !v.is_string())
                || live.get("estimatedRate").is_some_and(|v| !v.is_boolean())
                || live
                    .get("elapsed")
                    .is_some_and(|v| integer(v, 0, MAX_SAFE).is_err())
                || live
                    .get("tokensPerSecond")
                    .is_some_and(|v| v.as_f64().is_none_or(|n| n < 0.0))
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

enum Query<'a> {
    Feed {
        since: Option<&'a str>,
        room_seen: bool,
    },
    Linked {
        bot: &'a str,
        sessions: Vec<&'a str>,
    },
    /// What the workers of a bot's items in progress do now (#109).
    Live { bot: &'a str },
    /// Host-authoritative bot Home snapshot (workers + live activity + routines + identity) (#140).
    BotHome { bot: &'a str },
    /// One sample per listed worker for the chat and room meters.
    BotRates { bot: &'a str },
    Page {
        bot: &'a str,
        before: Option<(f64, u32)>,
        unread: Option<u64>,
    },
    Detail {
        bot: &'a str,
        id: &'a Value,
        before: Option<u64>,
        after: Option<u64>,
    },
    Receipt {
        bot: &'a str,
        id: &'a Value,
        request: &'a str,
        question: Option<u64>,
    },
    /// The questions of this computer's inbox that ended, newest first (`service/work/question_history.rs`).
    History(Option<HistoryCursor>),
}

impl<'a> Query<'a> {
    fn parse(v: &'a Value) -> R<Self> {
        if v["protocol"] != 2 {
            return Err(invalid());
        }
        let optional_int = |key, min| v.get(key).map(|n| integer(n, min, MAX_SAFE)).transpose();
        match v["action"].as_str() {
            Some("itemsFeed") => {
                keys(v, &["protocol", "action", "since", "roomSeenDelta"])?;
                let since = v.get("since").map(|s| text(s, 256)).transpose()?;
                let room_seen = match v.get("roomSeenDelta") {
                    None => false,
                    Some(Value::Bool(true)) if since.is_some() => true,
                    _ => return Err(invalid()),
                };
                Ok(Self::Feed { since, room_seen })
            }
            Some("itemsLinked") => {
                keys(v, &["protocol", "action", "bot", "sessions"])?;
                let sessions = v["sessions"]
                    .as_array()
                    .filter(|s| (1..=128).contains(&s.len()))
                    .ok_or_else(invalid)?;
                Ok(Self::Linked {
                    bot: text(&v["bot"], 256)?,
                    sessions: sessions.iter().map(|s| text(s, 32_768)).collect::<R<_>>()?,
                })
            }
            Some("itemsLive") => {
                keys(v, &["protocol", "action", "bot"])?;
                Ok(Self::Live {
                    bot: text(&v["bot"], 256)?,
                })
            }
            Some("botHome") => {
                keys(v, &["protocol", "action", "bot"])?;
                Ok(Self::BotHome {
                    bot: text(&v["bot"], 256)?,
                })
            }
            Some("botRates") => {
                keys(v, &["protocol", "action", "bot"])?;
                Ok(Self::BotRates {
                    bot: text(&v["bot"], 256)?,
                })
            }
            Some("itemsPage") => {
                keys(v, &["protocol", "action", "id", "before", "unreadSince"])?;
                let before = v
                    .get("before")
                    .map(|c| -> R<_> {
                        keys(c, CURSOR)?;
                        let at = c["at"]
                            .as_i64()
                            .filter(|n| n.unsigned_abs() <= MAX_SAFE)
                            .ok_or_else(invalid)?;
                        Ok((at as f64, integer(&c["number"], 1, u32::MAX.into())? as u32))
                    })
                    .transpose()?;
                Ok(Self::Page {
                    bot: text(&v["id"], 256)?,
                    before,
                    unread: optional_int("unreadSince", 0)?,
                })
            }
            Some("itemDetail") => {
                keys(
                    v,
                    &[
                        "protocol",
                        "action",
                        "id",
                        "bot",
                        "beforeEvent",
                        "afterEvent",
                    ],
                )?;
                let before = optional_int("beforeEvent", 1)?;
                let after = optional_int("afterEvent", 0)?;
                if before.is_some() && after.is_some() {
                    return Err(invalid());
                }
                let bot = text(&v["bot"], 256)?;
                let id = &v["id"];
                if id.is_string() {
                    text(id, 256)?;
                } else {
                    integer(id, 1, u32::MAX.into())?;
                }
                Ok(Self::Detail {
                    bot,
                    id,
                    before,
                    after,
                })
            }
            Some("itemReceipt") => {
                keys(
                    v,
                    &["protocol", "action", "id", "bot", "requestId", "question"],
                )?;
                let bot = text(&v["bot"], 256)?;
                let id = &v["id"];
                text(id, 256)?;
                Ok(Self::Receipt {
                    bot,
                    id,
                    request: text(&v["requestId"], 200)?,
                    question: optional_int("question", 1)?,
                })
            }
            Some("questionHistory") => {
                keys(v, &["protocol", "action", "before"])?;
                let before = v
                    .get("before")
                    .map(|c| -> R<_> {
                        keys(c, CURSOR)?;
                        Ok((
                            integer(&c["at"], 0, MAX_SAFE)? as i64,
                            integer(&c["number"], 1, u32::MAX.into())? as i64,
                        ))
                    })
                    .transpose()?;
                Ok(Self::History(before))
            }
            _ => Err(invalid()),
        }
    }
}

pub fn validate_change(r: &Value) -> R<()> {
    match r["action"].as_str() {
        Some("itemsOpened") => {
            keys(r, &["action", "id"])?;
            text(&r["id"], 256)?;
        }
        Some("itemBatch") => {
            validate_item_batch(r)?;
            text(&r["requestId"], 200)?;
            for id in r["ids"].as_array().into_iter().flatten() {
                text(id, 256)?;
            }
        }
        Some("item") => {
            keys(
                r,
                &[
                    "action",
                    "id",
                    "ids",
                    "status",
                    "note",
                    "wait",
                    "answer",
                    "comment",
                    "requestId",
                    "snoozeUntil",
                ],
            )?;
            match (r.get("id"), r.get("ids")) {
                (Some(id), None) => {
                    text(id, 256)?;
                }
                (None, Some(ids)) => {
                    for id in ids
                        .as_array()
                        .filter(|a| !a.is_empty())
                        .ok_or_else(invalid)?
                    {
                        text(id, 256)?;
                    }
                }
                _ => return Err(invalid()),
            }
            if let Some(id) = r.get("requestId") {
                text(id, 200)?;
            }
            if r.get("status")
                .is_some_and(|s| !s.as_str().is_some_and(|s| STATUSES.contains(&s)))
                || ["note", "wait", "comment"]
                    .iter()
                    .any(|k| r.get(*k).is_some_and(|v| !v.is_string()))
                || r.get("snoozeUntil")
                    .is_some_and(|s| !s.is_null() && s.as_str().and_then(parse_iso).is_none())
            {
                return Err(invalid());
            }
            if let Some(answer) = r.get("answer") {
                keys(answer, &["question", "text", "choice"])?;
                if answer.get("text").is_some_and(|v| !v.is_string()) {
                    return Err(invalid());
                }
                if let Some(q) = answer.get("question") {
                    integer(q, 1, MAX_SAFE)?;
                }
                if let Some(c) = answer.get("choice") {
                    integer(c, 0, MAX_SAFE)?;
                }
            }
        }
        _ => return fail("Not an item change."),
    }
    Ok(())
}

struct ReadReceipt {
    version: u64,
    id: String,
    seq: u64,
}

pub(super) struct View {
    epoch: String,
    offset: u64,
    floor: u64,
    reads: VecDeque<ReadReceipt>,
    pub(super) stamp: Option<u64>,
    read_at: f64,
    expires: f64,
}

impl Default for View {
    fn default() -> Self {
        Self {
            epoch: new_id("items"),
            offset: 0,
            floor: 0,
            reads: VecDeque::new(),
            stamp: None,
            read_at: f64::NEG_INFINITY,
            expires: f64::INFINITY,
        }
    }
}

#[derive(Default)]
pub struct Views {
    pub(super) refresh: Arc<tokio::sync::Mutex<()>>,
    pub(super) landings: Arc<Landings>,
    pub(super) local: View,
    pub(super) peer: View,
}

// An item write advances the store's revision. Each invalidated metadata projection adds one
// to the wire counter and raises the oldest usable base; the two audiences never share bases.
impl View {
    fn current(&self, stamp: u64, now: f64) -> bool {
        self.stamp == Some(stamp) && (self.read_at..self.expires).contains(&now)
    }

    fn sync(&mut self, revision: u64, stamp: u64, now: f64) {
        if !self.current(stamp, now) {
            self.offset += 1;
            self.floor = revision + self.offset;
            self.reads.clear();
            self.stamp = Some(stamp);
            self.expires = f64::INFINITY;
        }
        self.read_at = now;
    }

    fn record_read(&mut self, revision: u64, id: &str, seq: u64) {
        if self.stamp.is_none() {
            return;
        }
        self.offset += 1;
        self.reads.push_back(ReadReceipt {
            version: revision + self.offset,
            id: id.to_owned(),
            seq,
        });
        if self.reads.len() > 128
            && let Some(old) = self.reads.pop_front()
        {
            self.floor = old.version;
        }
    }

    // Each receipt advances the wire version but not the item journal. Subtract
    // only the offset at the requested base, even for interleaved item writes.
    fn since(&self, version: &str, revision: u64, room_seen: bool) -> Option<(u64, usize)> {
        let (epoch, number) = version.rsplit_once('.')?;
        let number = number.parse::<u64>().ok()?;
        if epoch != self.epoch || !(self.floor..=revision + self.offset).contains(&number) {
            return None;
        }
        let start = self.reads.partition_point(|read| read.version <= number);
        let newer = self.reads.len() - start;
        (room_seen || newer == 0).then(|| (number - (self.offset - newer as u64), start))
    }
}

// Runtime facts may change without a registry write. Hash only the tab facts these projections
// read and the external SOUL files' stamps, not the item table or the host's full snapshot.
fn dynamic_stamp(state: &HostState, bots: &[BotRecord], rosters: u64, projects: &Listed) -> u64 {
    let mut hash = DefaultHasher::new();
    rosters.hash(&mut hash);
    // What the rows call their projects.
    projects.hash(&mut hash);
    for device in &state.devices {
        (&device.id, device.state == DeviceState::Online).hash(&mut hash);
    }
    for tab in &state.tabs {
        (
            tab.status.as_str(),
            tab.recovering(),
            tab.reconnecting,
            tab.session_held,
            tab.host_work() == Some(super::super::types::StoredWork::Idle),
        )
            .hash(&mut hash);
        (
            &tab.tab_id,
            &tab.former_ids,
            &tab.session_path,
            &tab.device,
            &tab.cwd,
            (tab.viewing, tab.session_moved),
            tab.busy,
            tab.worker_startup(),
            session_state(tab),
            tab.title.as_str(),
            tab.worktree
                .as_ref()
                .map(|w| (&w.branch, &w.path, &w.base_cwd)),
            tab.scheduled_retry
                .as_ref()
                .filter(|r| r.limit)
                .map(|r| r.at.to_bits()),
        )
            .hash(&mut hash);
    }
    for bot in bots {
        bot.id.hash(&mut hash);
        std::fs::metadata(Path::new(&bot.folder).join("SOUL.md"))
            .ok()
            .map(|s| (s.modified().ok(), s.len()))
            .hash(&mut hash);
    }
    hash.finish()
}

fn saved_tokens(item: &ItemRecord) -> u64 {
    item.links
        .iter()
        .filter(|l| l.kind == "session")
        .filter_map(|link| link.total_tokens)
        .fold(0, u64::saturating_add)
}

/// Keep one session's activity, but add the meters of all distinct running sessions: the item's own worker while it
/// works, whose row it is and whom its Stop ends, else the newest.
struct WorkingItem {
    id: String,
    saved: u64,
    sessions: Vec<(ControlTab, u64, ItemMeter)>,
}

impl WorkingItem {
    fn collect(items: &Items, state: &HostState, bot: &str) -> Vec<Self> {
        items
            .bot_open(bot)
            .filter(|i| i.status == "working")
            .filter_map(|item| {
                let item = board_item(items, item);
                let mut sessions: Vec<_> = item_sessions(state, &item)
                    .into_iter()
                    .filter(|(tab, _)| tab.busy)
                    .map(|(tab, saved)| (tab.clone(), saved, session_meter(&item, tab)))
                    .collect();
                if let Some(own) = item.work.as_ref().and_then(|work| work_tab(state, work))
                    && let Some(at) = sessions
                        .iter()
                        .position(|(tab, ..)| tab.tab_id == own.tab_id)
                {
                    sessions[..=at].rotate_right(1);
                }
                (!sessions.is_empty()).then(|| Self {
                    id: item.id.clone(),
                    saved: saved_tokens(&item),
                    sessions,
                })
            })
            .collect()
    }

    /// One sampled counter per worker. Apply the boundary before both the
    /// individual worker rows and the aggregate item line read the sample.
    fn scope(&self, readings: &mut HashMap<String, LiveWorkerInfo>, host: &AgentControl) {
        let now = host.now();
        for (tab, _, meter) in &self.sessions {
            let info = readings.get_mut(&tab.tab_id).expect("sampled worker");
            if meter.baseline.is_none()
                && let Some(committed) = info.committed
            {
                host.start_item_meter(&self.id, tab, *meter, committed);
            }
            info.total_tokens = meter.delta(info.total_tokens);
            if meter.start == 0 && meter.baseline.is_none() {
                info.elapsed = None;
            } else if let Some(elapsed) = info.elapsed.as_mut() {
                *elapsed = (*elapsed).min((now as u64).saturating_sub(meter.start));
            }
        }
    }

    fn line(&self, readings: &HashMap<String, LiveWorkerInfo>, extended: bool) -> Value {
        let primary = &self.sessions[0].0;
        let mut info = readings[&primary.tab_id].clone();
        info.total_tokens = self.saved;
        info.output_rate = None;
        for (tab, saved, _) in &self.sessions {
            let reading = &readings[&tab.tab_id];
            info.total_tokens = info
                .total_tokens
                .saturating_add(reading.total_tokens.saturating_sub(*saved));
            if let Some((rate, estimated)) = reading.output_rate {
                let (prior, approx) = info.output_rate.unwrap_or_default();
                info.output_rate = Some((prior + rate, approx || estimated));
            }
        }
        let session = primary
            .session_path
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&primary.tab_id);
        info.to_item_json(&self.id, Some(session), extended)
    }
}

fn decorate<'a>(
    row: &mut Value,
    item: &ItemRecord,
    bot: Option<&'a BotRecord>,
    projects: &mut ItemProjects<'a>,
    now: f64,
    store: &Items,
    starts: &BTreeMap<String, &'static str>,
) -> f64 {
    if let Some(project) = projects.get(item, bot) {
        row["project"] = Value::String(project.name);
        if let Some(folder) = project.folder {
            row["projectFolder"] = Value::String(folder);
            if let Some(device) = project.device {
                row["projectDevice"] = Value::String(device);
            }
        }
    }
    // A historical link still identifies the project and its checkout, even
    // when its session now reports progress on a different item.
    let view = board_item(store, item);
    let item = view.as_ref();
    // A review's last entry is its verdict. A later stale, unknown or failed
    // verdict supersedes any earlier pass, including after a new assignment.
    if item.status == "working"
        && item
            .evidence
            .iter()
            .rev()
            .find(|row| row.source == EvidenceSource::Review)
            .is_some_and(|row| row.status == EvidenceStatus::Passed)
    {
        row["reviewPassed"] = Value::Bool(true);
    }
    decorate_board_row(
        row,
        item,
        bot,
        projects.state,
        store,
        now,
        starts.get(&item.id).copied(),
    )
}

/// Both feed generations keep activity and usage independent of the session
/// shown in the header. The legacy snapshot is also read by paired clients.
pub(super) fn decorate_board_row(
    row: &mut Value,
    item: &ItemRecord,
    bot: Option<&BotRecord>,
    state: &HostState,
    store: &Items,
    now: f64,
    pending: Option<&'static str>,
) -> f64 {
    let total = saved_tokens(item);
    if total > 0 {
        row["usageTotal"] = json!(total);
    }
    let mut live = item
        .work
        .as_ref()
        .filter(|work| work.authorized())
        .and_then(|work| work_tab(state, work))
        .is_some_and(|tab| matches!(session_state(tab), "working" | "waiting"));
    let mut any_session_done = false;
    let detail = row.get("sessionLinks").is_none();
    let reviews = active_reviews(state, item, bot, store);
    if let Some(count) = super::items::active_workers(state, item, &reviews, pending) {
        row["activeWorkers"] = json!(count);
    }
    if detail {
        row["links"] = json!(board_links(state, item, reviews));
        // The worker roster may not include the holder. Distinguish this
        // host's confirmed binding from an older peer's unfiltered links.
        row["holderSession"] = json!(board_session(item));
    } else {
        row["sessionLinks"] = json!(
            board_session(item)
                .into_iter()
                .chain(reviews.into_iter().map(|(link, _)| link.target.as_str()))
                .collect::<Vec<_>>()
        );
    }
    let (stale, limit, startup) = read_facts(state, item, bot, |_, status| {
        if matches!(status, "working" | "waiting") {
            live = true;
        } else if status == "done" {
            any_session_done = true;
        }
    });
    // Keep status independent of the links visible in the header.
    if live {
        row["live"] = Value::Bool(true);
    }
    let startup = startup.or(pending.filter(|_| !live));
    if item.is_open()
        && let Some(startup) = startup
    {
        row["startup"] = json!(startup);
    }
    if item.status == "working"
        && !live
        && startup.is_none()
        && any_session_done
        && item
            .events
            .iter()
            .any(|event| event.kind == "worker" && event.state.as_deref() == Some("done"))
    {
        row["workerDone"] = Value::Bool(true);
    }
    if !live
        && startup.is_none()
        && let Some(presence) = super::items::worker_presence(state, item)
    {
        row["workerPresence"] = json!(presence);
    }
    if detail && let Some(fields) = row.as_object_mut() {
        fields.remove("stale");
        fields.remove("limitUntil");
    }
    if stale.is_some_and(|at| now >= at) {
        row["stale"] = Value::Bool(true);
    }
    if let Some(limit) = limit {
        row["limitUntil"] = Value::String(limit);
    }
    stale.filter(|at| *at > now).unwrap_or(f64::INFINITY)
}

fn decorate_rows(
    rows: &mut Value,
    items: &Items,
    bots: &[BotRecord],
    state: &HostState,
    listed: &Listed,
    now: f64,
    starts: &BTreeMap<String, &'static str>,
) -> R<f64> {
    let rows = rows.as_array_mut().ok_or_else(invalid)?;
    if rows.is_empty() {
        return Ok(f64::INFINITY);
    }
    let mut by_id = HashMap::with_capacity(bots.len());
    for bot in bots {
        by_id.entry(bot.id.as_str()).or_insert(bot);
    }
    let mut projects = ItemProjects::new(state, listed);
    let mut expires = f64::INFINITY;
    for row in rows {
        let item = row["id"]
            .as_str()
            .and_then(|id| items.get(id))
            .ok_or_else(invalid)?;
        let bot = by_id.get(item.bot.as_str()).copied();
        expires = expires.min(decorate(row, item, bot, &mut projects, now, items, starts));
    }
    Ok(expires)
}

pub(super) fn is_bot_schedule(bot: &BotRecord, schedule: &Schedule) -> bool {
    let wakes = schedule.draft.wake_session.as_deref().is_some_and(|wake| {
        bot.home.as_deref() == Some(wake) || bot.sessions.iter().any(|chat| chat == wake)
    });
    // A paired device's fresh run in the folder is that device's; one that wakes the bot's chat is the bot's.
    wakes || (schedule.device.is_none() && schedule.draft.cwd == bot.folder)
}

fn is_watch_event(event: &ScheduleEvent, has_deadline: bool) -> bool {
    if has_deadline {
        return true;
    }
    match event {
        ScheduleEvent::Github { run, ask, .. } => run.is_some() || ask.is_none(),
        ScheduleEvent::Git { .. } | ScheduleEvent::Files { .. } => true,
        ScheduleEvent::Webhook { .. }
        | ScheduleEvent::Session { .. }
        | ScheduleEvent::Email { .. }
        | ScheduleEvent::Calendar { .. }
        | ScheduleEvent::Telegram { .. }
        | ScheduleEvent::Discord { .. }
        | ScheduleEvent::Slack { .. }
        | ScheduleEvent::Linear { .. }
        | ScheduleEvent::Google { .. } => false,
    }
}

/// Active running or event-waiting watch schedules for this bot (#159).
fn bot_home_background_schedules(
    bot: &BotRecord,
    schedules: &SchedulesState,
) -> Vec<BackgroundTaskInfo> {
    let mut out = Vec::new();
    for schedule in schedules
        .schedules
        .iter()
        .filter(|schedule| is_bot_schedule(bot, schedule))
    {
        let last = schedules
            .runs
            .iter()
            .find(|run| run.schedule_id == schedule.id);
        let running = last.is_some_and(|run| run.status == "running");
        let watching = !running
            && schedule.draft.enabled
            && !schedules.paused
            && matches!(
                &schedule.draft.frequency,
                ScheduleFrequency::Event { event, by } if is_watch_event(event, by.is_some())
            );
        if !running && !watching {
            continue;
        }
        let title = one_line(&schedule.draft.name, 80);
        if title.is_empty() {
            continue;
        }
        let started_at_ms = if running {
            last.and_then(|run| parse_iso(&run.started_at))
        } else {
            parse_iso(&schedule.created_at)
        }
        .filter(|ms| ms.is_finite() && *ms > 0.0)
        .map(|ms| ms.round() as u64);
        out.push(BackgroundTaskInfo {
            id: format!("schedule:{}", schedule.id),
            title,
            kind: "schedule",
            started_at_ms,
        });
    }
    out
}

/// An agent's one-time schedule or wait (`[agent] …`: `at`, `in_minutes`, a wait with a deadline or a GitHub run wait)
/// that spent its start and whose newest run ended, however it ended: never started again, and the engine deletes it
/// as that run ends (`drop_ended_agent_once`), so a bot's routines never list one (a journal from before #620 or an
/// older host included). The owner's own and an agent's repeating routines stay with their failures. Mirrors
/// `spentAgentOnce` in `bot-automations.ts`.
fn spent_agent_once(schedule: &Schedule, last: Option<&ScheduleRun>) -> bool {
    let one_time = match &schedule.draft.frequency {
        ScheduleFrequency::Once { .. } => true,
        ScheduleFrequency::Event { event, by } => {
            by.is_some()
                || matches!(event.as_ref(), ScheduleEvent::Github { run: Some(run), .. } if run.is_object())
        }
        _ => false,
    };
    one_time
        && !schedule.draft.enabled
        && schedule.draft.name.starts_with(AGENT_SCHEDULE_PREFIX)
        && last.is_some_and(|run| run.status != "running")
}

fn bot_home_routines(bot: &BotRecord, schedules: &SchedulesState) -> Vec<Value> {
    let last_of = |schedule: &Schedule| {
        schedules
            .runs
            .iter()
            .find(|run| run.schedule_id == schedule.id)
    };
    let mut rows: Vec<(usize, u8, Option<f64>, Value)> = schedules
        .schedules
        .iter()
        .filter(|schedule| is_bot_schedule(bot, schedule))
        .filter(|schedule| !spent_agent_once(schedule, last_of(schedule)))
        .enumerate()
        .map(|(index, schedule)| {
            let last = last_of(schedule);
            let next = schedules.next_runs.get(&schedule.id).cloned().flatten();
            let state = if last.is_some_and(|run| run.status == "running") {
                "running"
            } else if last.is_some_and(|run| run.status == "failed") {
                "failed"
            } else if !schedule.draft.enabled || schedules.paused {
                "paused"
            } else {
                "scheduled"
            };
            let rank = match state {
                "failed" => 0,
                "running" => 1,
                "scheduled" => 2,
                _ => 3,
            };
            let next_ms = next.as_deref().and_then(parse_iso);
            (
                index,
                rank,
                next_ms,
                json!({
                    "id": schedule.id,
                    "name": schedule.draft.name,
                    "state": state,
                    "next": next,
                }),
            )
        })
        .collect();
    rows.sort_by(|a, b| {
        a.1.cmp(&b.1)
            .then_with(|| match (a.2, b.2) {
                (Some(x), Some(y)) => x.total_cmp(&y),
                _ => std::cmp::Ordering::Equal,
            })
            .then_with(|| a.0.cmp(&b.0))
    });
    rows.into_iter().map(|(_, _, _, row)| row).collect()
}

impl AgentControl {
    /// Only the owner's entry accepts a host. Main validates the remote reply for this request
    /// at the link boundary (including a negotiated old-host projection); errors stay errors.
    pub async fn items_query(&self, request: Value) -> R<Value> {
        self.items_query_for(request, None).await
    }

    pub(crate) async fn items_query_for(
        &self,
        mut request: Value,
        refresh: Option<FeedRefresh>,
    ) -> R<Value> {
        let device = request
            .as_object_mut()
            .and_then(|r| r.remove("device"))
            .ok_or_else(invalid)?;
        let query = Query::parse(&request)?;
        if device.is_null() {
            return self.answer_items_v2(query, false).await;
        }
        let device = text(&device, 256)?;
        let page = matches!(query, Query::Page { .. } | Query::History(_));
        let feed = matches!(query, Query::Feed { .. });
        let rates = match query {
            Query::BotRates { bot } => Some(bot.to_owned()),
            _ => None,
        };
        let mut answer: Value = if self.host.native_services() {
            if feed
                && let Some(cached) = {
                    let across = self.across();
                    across
                        .copies
                        .host(device)
                        .filter(|copy| !copy.online)
                        .and_then(|_| across.copies.cached(device, false))
                }
                && let Some(feed) = cached.get("feed")
            {
                return Ok(feed.clone());
            }
            if feed || rates.is_some() {
                let profile = self.bots().profile().map(Path::to_owned);
                self.host
                    .peer_items(profile.as_deref(), device, request, refresh)
                    .await?
            } else {
                self.host.peer(device, PEER_QUERY, request, None).await?
            }
        } else {
            if self.host.state().device(device).is_none()
                && self.across().copies.host(device).is_none()
            {
                return fail("Select a paired computer by its id.");
            }
            self.host
                .ask(
                    "remoteItemsQuery",
                    json!({"device":device,"request":request}),
                )
                .await?
        };
        if answer["protocol"] != 2 {
            return fail("The paired computer did not answer the protocol 2 item query.");
        }
        if feed {
            super::rooms_shared::localize(&mut answer, device);
        }
        if let Some(bot) = rates {
            project_rates(&mut answer, &bot).map_err(|_| {
                Fail::Tool("Invalid bot rates reply from the paired computer.".into())
            })?;
        }
        if page && let Some(next) = answer.get_mut("next").filter(|v| !v.is_null()) {
            reply_fields(next, CURSOR)?;
        }
        Ok(answer)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn items_query_from(&self, request: &Value) -> R<Value> {
        self.read_items_v2(Query::parse(request)?, true)
    }

    /// A paired device's read, the live one included (`itemsQueryFrom`).
    pub async fn items_answer_from(&self, request: &Value) -> R<Value> {
        self.answer_items_v2(Query::parse(request)?, true).await
    }

    /// [`Self::items_answer_from`] for the paired device `peer`, whose own bots the groups' rosters mark.
    pub async fn items_answer_to(&self, request: &Value, peer: &str) -> R<Value> {
        let mut answer = self.items_answer_from(request).await?;
        super::rooms_shared::mark_yours(&mut answer, peer);
        Ok(answer)
    }

    async fn answer_items_v2(&self, query: Query<'_>, peer: bool) -> R<Value> {
        if matches!(
            query,
            Query::Feed { .. } | Query::Page { .. } | Query::Detail { .. }
        ) {
            self.refresh_board_landings().await;
        }
        // Both a local window and a paired viewer reach the owning host here. Return
        // the current snapshot immediately. A completed move publishes its replacement.
        if matches!(query, Query::Feed { since: None, .. })
            && self.host.native_services()
            && !self.bots().folders_checked
        {
            let control = self.clone();
            tokio::spawn(async move {
                if control.sweep_once().await {
                    control.finish_moves().await;
                }
            });
        }
        match query {
            Query::Live { bot } => self.items_live(bot).await,
            Query::BotHome { bot } => self.bot_home_snapshot(bot).await,
            Query::BotRates { bot } => self.bot_rates(bot).await,
            Query::History(before) => {
                let control = self.clone();
                tokio::task::spawn_blocking(move || control.question_history(before, peer))
                    .await
                    .map_err(|e| Fail::other(e.to_string()))?
            }
            Query::Detail {
                bot,
                id,
                before,
                after,
            } => {
                let control = self.clone();
                let bot = bot.to_owned();
                let id = id.clone();
                tokio::task::spawn_blocking(move || {
                    control.read_items_v2(
                        Query::Detail {
                            bot: &bot,
                            id: &id,
                            before,
                            after,
                        },
                        peer,
                    )
                })
                .await
                .map_err(|e| Fail::other(e.to_string()))?
            }
            query => self.read_items_v2(query, peer),
        }
    }

    /// A rail needs neither the bot's private history nor Home's files, schedules, jobs or item activity.
    /// Read the visible tail under the journal locks and release both before asking any live session.
    async fn bot_rates(&self, bot_id: &str) -> R<Value> {
        let state = self.host.state();
        let mut busy = HashMap::new();
        let mut workers = Vec::new();
        let mut running = Vec::new();
        {
            let bots = self.bots();
            let bot = bots
                .all()
                .iter()
                .find(|bot| bot.id == bot_id)
                .ok_or_else(|| Fail::Tool("No such bot on this computer.".into()))?;
            let links = collect_worker_items(&self.items(), std::slice::from_ref(bot), &state.tabs)
                .remove(bot_id);
            for worker in &bot.workers[bot.workers.len().saturating_sub(WORKERS_KEPT)..] {
                let tab = worker_tab(worker, &state.tabs);
                let (status, _) = worker_state(tab);
                let mut row = json!({"session":worker.session, "state":status});
                if let Some(device) = &worker.device {
                    row["device"] = json!(device);
                }
                if let Some(item) = worker_links(worker, tab, links.as_ref()).next() {
                    row["itemId"] = json!(item.id);
                }
                if let Some(tab) = tab.filter(|tab| tab.busy) {
                    busy.entry(tab.tab_id.as_str()).or_insert(tab);
                    running.push((workers.len(), tab.tab_id.as_str()));
                }
                workers.push(row);
            }
        }
        let readings = self.live_readings(busy, WorkerRead::Rate).await;
        for (index, id) in running {
            if let Some(info) = readings.get(id).filter(|info| !info.is_empty()) {
                workers[index]["live"] = info.to_worker_json();
            }
        }
        Ok(json!({"protocol":2, "bot":bot_id, "workers":workers}))
    }

    /// `botHome`: host-authoritative bot Home model (#140), identical for local windows and paired peers.
    /// Produces the bot's workers (with linked item metadata and live activity), live item activity lines
    /// (including todo progress and model), ranked routines from host schedules, and identity file summary.
    async fn bot_home_snapshot(&self, bot_id: &str) -> R<Value> {
        let state = self.host.state();
        let (bot, item_links, working_items) = {
            let bots = self.bots();
            let bot = bots
                .all()
                .iter()
                .find(|b| b.id == bot_id)
                .cloned()
                .ok_or_else(|| Fail::Tool("No such bot on this computer.".into()))?;
            let items = self.items();
            let item_links = collect_worker_items(&items, std::slice::from_ref(&bot), &state.tabs)
                .remove(&bot.id)
                .unwrap_or_default();
            let working_items = WorkingItem::collect(&items, &state, &bot.id);
            (bot, item_links, working_items)
        };

        let kept_workers = &bot.workers[bot.workers.len().saturating_sub(WORKERS_KEPT)..];
        let mut workers_json = self.bot_worker_rows(kept_workers, &state.tabs, Some(&item_links));

        // Deduplicate every busy tab across both workers and working items so each live session is queried once.
        let mut busy_tabs = HashMap::new();
        for worker in kept_workers {
            if let Some(tab) = worker_tab(worker, &state.tabs).filter(|tab| tab.busy) {
                busy_tabs.entry(tab.tab_id.as_str()).or_insert(tab);
            }
        }
        for (tab, ..) in working_items.iter().flat_map(|item| &item.sessions) {
            busy_tabs.entry(tab.tab_id.as_str()).or_insert(tab);
        }

        // The visible worker list is bounded. Include older running workers in the
        // total without querying them for meters or sending their session details.
        let active_workers = bot
            .workers
            .iter()
            .filter_map(|worker| worker_tab(worker, &state.tabs))
            .chain(
                working_items
                    .iter()
                    .flat_map(|item| item.sessions.iter().map(|(tab, ..)| tab)),
            )
            .filter(|tab| super::items::running_worker(&state, tab))
            .map(|tab| &tab.tab_id)
            .collect::<HashSet<_>>()
            .len();

        // Collect live tabs belonging to this bot (home/chat tabs + active workers + working items)
        // for background job inspection, including idle tabs that may still have background jobs running (#159).
        let mut bg_tabs: HashMap<String, (ControlTab, bool)> = HashMap::new();
        for tab in &state.tabs {
            if tab.device.is_none()
                && !tab.hidden
                && tab.status.is_up()
                && (tab.bot_chat_id.as_deref() == Some(bot.id.as_str())
                    || tab
                        .session_path
                        .as_deref()
                        .is_some_and(|path| bot.has_session(path)))
            {
                bg_tabs
                    .entry(tab.tab_id.clone())
                    .or_insert_with(|| (tab.clone(), true));
            }
        }
        for worker in kept_workers {
            if let Some(tab) =
                worker_tab(worker, &state.tabs).filter(|tab| !tab.hidden && tab.status.is_up())
            {
                bg_tabs
                    .entry(tab.tab_id.clone())
                    .or_insert_with(|| (tab.clone(), false));
            }
        }
        for (tab, ..) in working_items.iter().flat_map(|item| &item.sessions) {
            if !tab.hidden && tab.status.is_up() {
                bg_tabs
                    .entry(tab.tab_id.clone())
                    .or_insert_with(|| (tab.clone(), false));
            }
        }
        let bg_tab_list: Vec<(ControlTab, bool)> = bg_tabs.into_values().collect();

        let fetch_live = self.live_readings(busy_tabs, WorkerRead::Activity);

        let fetch_background = async {
            let mut tasks = Vec::new();
            for batch in bg_tab_list.chunks(LIVE_BATCH) {
                let results = join::all(
                    batch
                        .iter()
                        .map(|(tab, is_home)| join::boxed(self.tab_background_tasks(tab, *is_home)))
                        .collect(),
                )
                .await;
                for batch_tasks in results {
                    tasks.extend(batch_tasks);
                }
            }
            tasks
        };

        let fetch_schedules = async {
            match self.schedule_source(None) {
                Some(source) => source.state().await.ok(),
                None => None,
            }
        };

        let (mut info_by_tab, mut bg_list, schedules_state) =
            tokio::join!(fetch_live, fetch_background, fetch_schedules);

        for item in &working_items {
            item.scope(&mut info_by_tab, self);
        }

        for row in &mut workers_json {
            if let Some(tab_id) = row.get("tabId").and_then(Value::as_str)
                && let Some(info) = info_by_tab.get(tab_id)
                && !info.is_empty()
            {
                row["live"] = info.to_worker_json();
            }
        }

        let live: Vec<Value> = working_items
            .iter()
            .map(|item| item.line(&info_by_tab, true))
            .collect();

        let routines = schedules_state
            .as_ref()
            .map(|schedules| bot_home_routines(&bot, schedules))
            .unwrap_or_default();

        if let Some(schedules) = schedules_state.as_ref() {
            bg_list.extend(bot_home_background_schedules(&bot, schedules));
        }
        let mut seen_bg = HashSet::new();
        bg_list.retain(|task| seen_bg.insert(task.id.clone()));
        bg_list.sort_by(|a, b| {
            let rank = |kind: &str| match kind {
                "terminal" => 0u8,
                "task" => 1,
                _ => 2,
            };
            rank(a.kind)
                .cmp(&rank(b.kind))
                .then_with(|| match (a.started_at_ms, b.started_at_ms) {
                    (Some(x), Some(y)) => x.cmp(&y),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                })
                .then_with(|| a.id.cmp(&b.id))
        });
        let background_tasks: Vec<Value> =
            bg_list.iter().map(BackgroundTaskInfo::to_json).collect();

        let folder = Path::new(&bot.folder);
        let identity = json!({
            "specialty": specialty(folder),
            "soulExists": folder.join("SOUL.md").is_file(),
            "memoryExists": folder.join("MEMORY.md").is_file(),
        });

        Ok(json!({
            "protocol": 2,
            "bot": bot.id,
            "workers": workers_json,
            "activeWorkers": active_workers,
            "live": live,
            "routines": routines,
            "backgroundTasks": background_tasks,
            "identity": identity,
        }))
    }

    async fn live_readings(
        &self,
        tabs: HashMap<&str, &ControlTab>,
        read: WorkerRead,
    ) -> HashMap<String, LiveWorkerInfo> {
        let tab_list: Vec<_> = tabs.into_values().collect();
        let mut info_by_tab = HashMap::new();
        for batch in tab_list.chunks(LIVE_BATCH) {
            let results = join::all(
                batch
                    .iter()
                    .map(|tab| {
                        let tab_id = tab.tab_id.clone();
                        join::boxed(async move { (tab_id, self.live_worker_info(tab, read).await) })
                    })
                    .collect(),
            )
            .await;
            for (tab_id, info) in results {
                info_by_tab.insert(tab_id, info);
            }
        }
        info_by_tab
    }

    /// The compact activity read uses the very same worker snapshots as Home.
    async fn items_live(&self, bot: &str) -> R<Value> {
        let state = self.host.state();
        if !self.bots().all().iter().any(|b| b.id == bot) {
            return fail("No such bot on this computer.");
        }
        let running = WorkingItem::collect(&self.items(), &state, bot);
        let tabs = running
            .iter()
            .flat_map(|item| &item.sessions)
            .map(|(tab, ..)| (tab.tab_id.as_str(), tab))
            .collect();
        let mut readings = self.live_readings(tabs, WorkerRead::Activity).await;
        for item in &running {
            item.scope(&mut readings, self);
        }
        let live: Vec<_> = running
            .iter()
            .map(|item| item.line(&readings, false))
            .collect();
        Ok(json!({ "protocol": 2, "live": live }))
    }

    /// An explicit source is required even when only one host currently has an item with this id.
    pub async fn items_change(&self, device: Value, request: Value) -> R<Value> {
        if device.is_null() {
            return self.items_change_from(&request).await;
        }
        let device = text(&device, 256)?;
        validate_change(&request)?;
        let mut result: Value = if self.host.native_services() {
            // The live link authenticates the host and refuses an offline mutation
            // before sending it. Never retry an unacknowledged change via the port.
            self.host
                .peer(device, PEER_CHANGE, request.clone(), Some(60_000))
                .await?
        } else {
            let state = self.host.state();
            let Some(peer) = state.device(device) else {
                return fail("Select a paired computer by its id.");
            };
            if peer.state != DeviceState::Online {
                return fail(format!(
                    "{} is offline: its items change only while it is connected.",
                    peer.name
                ));
            }
            self.host
                .ask(
                    "remoteItemsChange",
                    json!({"device": device, "request": request}),
                )
                .await?
        };
        // A single change succeeds with exactly {}. Stripping fields first
        // would turn a failure or a legacy snapshot into that confirmation.
        let batch = request["action"] == "itemBatch";
        if (!batch && keys(&result, &["refused"]).is_err())
            || result.get("state").is_some()
            || result
                .get("refused")
                .is_some_and(|v| v != "question_changed")
            || batch != result.get("itemBatchResult").is_some()
        {
            return fail("The paired computer did not confirm the item change.");
        }
        reply_fields(&mut result, &["refused", "itemBatchResult"])?;
        if let Some(batch) = result.get_mut("itemBatchResult") {
            reply_fields(batch, &["ids", "changed", "refused"])?;
            if batch["ids"] != request["ids"]
                || !batch["changed"].as_array_mut().is_some_and(|rows| {
                    rows.iter_mut().all(|r| {
                        reply_fields(r, &["id", "version"]).is_ok()
                            && r["id"].is_string()
                            && r["version"].as_u64().is_some()
                    })
                })
                || !batch
                    .get("refused")
                    .is_some_and(|v| v.is_null() || v == "question_changed")
            {
                return fail("The paired computer did not confirm this item batch.");
            }
        }
        Ok(result)
    }

    pub async fn items_change_from(&self, request: &Value) -> R<Value> {
        validate_change(request)?;
        if request["action"] == "itemsOpened" {
            self.items_opened(request["id"].as_str().expect("validated bot id"), true)?;
            return Ok(json!({}));
        }
        self.owner_item(request, true).await
    }

    fn read_items_v2(&self, query: Query<'_>, peer: bool) -> R<Value> {
        if let Query::Feed { since, room_seen } = query {
            return self.items_feed(since, peer, room_seen);
        }
        let state = self.host.state();
        let now = self.now();
        let starts = if matches!(query, Query::Detail { .. }) {
            item_starts(self)
        } else {
            BTreeMap::new()
        };
        let landings = self.items_feed.relock().landings.clone();
        let bots = self.bots();
        let items = self.items();
        let own = |id: &str| {
            bots.all()
                .iter()
                .find(|b| b.id == id)
                .ok_or_else(|| Fail::Tool("No such bot on this computer.".into()))
        };
        let mut answer = match query {
            Query::Linked { bot, sessions } => items.items_linked(&own(bot)?.id, &sessions),
            Query::Page {
                bot,
                before,
                unread,
            } => {
                let bot = own(bot)?;
                let mut page = items.board_page(&bot.id, before, unread, now, &landings.pending);
                decorate_rows(
                    &mut page["closed"],
                    &items,
                    std::slice::from_ref(bot),
                    &state,
                    &listed(),
                    now,
                    &starts,
                )?;
                for row in page["closed"].as_array_mut().unwrap() {
                    landings.decorate(row);
                }
                page
            }
            Query::Detail {
                bot,
                id,
                before,
                after,
            } => {
                let bot = own(bot)?;
                let mut detail = items
                    .item_detail(&bot.id, id, before, after)
                    .map_err(item_store_error)?;
                let item = detail["item"]["id"]
                    .as_str()
                    .and_then(|id| items.get(id))
                    .ok_or_else(invalid)?;
                decorate(
                    &mut detail["item"],
                    item,
                    Some(bot),
                    &mut ItemProjects::new(&state, &listed()),
                    now,
                    &items,
                    &starts,
                );
                landings.decorate(&mut detail["item"]);
                let mut evidence = item.evidence.clone();
                drop(items);
                drop(bots);
                if !evidence.is_empty() {
                    ItemRecord::refresh_checks(&mut evidence);
                    detail["item"]["evidence"] = json!(evidence);
                }
                detail
            }
            Query::Receipt {
                bot,
                id,
                request,
                question,
            } => {
                own(bot)?;
                items
                    .item_receipt(bot, id, request, question)
                    .map_err(item_store_error)?
            }
            Query::Feed { .. } => unreachable!(),
            // Asynchronous: `answer_items_v2` reads them.
            Query::Live { .. }
            | Query::BotHome { .. }
            | Query::BotRates { .. }
            | Query::History(_) => return Err(invalid()),
        };
        answer["protocol"] = json!(2);
        Ok(answer)
    }

    fn items_feed(&self, since: Option<&str>, peer: bool, room_seen: bool) -> R<Value> {
        let mut views = self.items_feed.relock();
        let state = self.host.state();
        let state = state.as_ref();
        let now = self.now();
        let landings = views.landings.clone();
        let view = if peer {
            &mut views.peer
        } else {
            &mut views.local
        };
        // Before the bots' lock: the groups have their own.
        let rosters = self.rosters_stamp();
        let starts = item_starts(self);
        let bots = self.bots();
        let projects = listed();
        let stamp = dynamic_stamp(state, bots.all(), rosters, &projects);
        let mut items = self.items();
        let clock_changed = items.refresh_archive_clock(now);
        let revision = items.feed_revision();
        if clock_changed || (view.stamp.is_some() && !view.current(stamp, now)) {
            self.host
                .port()
                .tell("itemsV2Changed", &json!({"botHomes":true}));
        }
        view.sync(revision, stamp, now);
        let base = since.and_then(|version| view.since(version, revision, room_seen));
        let mut answer = items.board_rows(base.map(|(items, _)| items), &landings.pending);
        let seed = answer.get("open").is_some();
        let field = if seed { "open" } else { "set" };
        let expiry = decorate_rows(
            &mut answer[field],
            &items,
            bots.all(),
            state,
            &projects,
            now,
            &starts,
        )?;
        for row in answer[field].as_array_mut().unwrap() {
            landings.decorate(row);
        }
        let worker_items = if seed {
            collect_worker_items(&items, bots.all(), &state.tabs)
        } else {
            HashMap::new()
        };
        drop(items);
        if seed {
            answer["roomSeenDelta"] = json!(true);
            view.expires = expiry;
            let records = bots.all().to_owned();
            drop(bots);
            // Rooms have their own lock, never taken with the bots or items locks.
            for bot in &records {
                if answer["counts"].get(&bot.id).is_none() {
                    answer["counts"][&bot.id] =
                        json!({"openCount":0,"closedTotal":0,"archiveRevision":0});
                }
            }
            let metadata = self.bot_metadata(
                records,
                state,
                if peer { BotView::Peer } else { BotView::Local },
                &worker_items,
            );
            if !peer {
                answer["remote"] = Value::Array(self.across().copies.sources());
            }
            if let Value::Object(fields) = metadata {
                for (key, value) in fields {
                    answer[key] = value;
                }
            }
        } else {
            view.expires = view.expires.min(expiry);
            answer["base"] = json!(since);
            if let Some((_, start)) = base
                && start < view.reads.len()
            {
                let mut latest = BTreeMap::new();
                for read in view.reads.range(start..) {
                    latest.insert(&read.id, read.seq);
                }
                answer["roomSeen"] = Value::Array(
                    latest
                        .into_iter()
                        .map(|(id, seq)| json!({"id": id, "seq": seq}))
                        .collect(),
                );
            }
        }
        answer["protocol"] = json!(2);
        answer["kind"] = json!(if seed { "seed" } else { "delta" });
        answer["version"] = json!(format!("{}.{}", view.epoch, revision + view.offset));
        Ok(answer)
    }

    pub(super) fn room_seen_changed(&self, id: &str) {
        {
            let mut views = self.items_feed.relock();
            // Journal writes finish before this lock. Sample the latest watermark
            // so out-of-order notices cannot publish a stale value.
            let seen = self.rooms().find(id).and_then(|room| room.owner_seen);
            if let Some(seq) = seen {
                let revision = self.items().feed_revision();
                views.local.record_read(revision, id, seq);
                views.peer.record_read(revision, id, seq);
            }
        }
        self.items_v2_changed(false, false);
        self.legacy_bots_changed();
    }

    pub(super) fn items_sources_changed(&self) {
        self.items_feed.relock().local.stamp = None;
        self.host
            .port()
            .tell("itemsV2Changed", &json!({"localOnly":true}));
    }

    pub(in crate::agentctl::service) fn items_v2_changed(&self, metadata: bool, bot_homes: bool) {
        if metadata {
            let mut views = self.items_feed.relock();
            views.local.stamp = None;
            views.peer.stamp = None;
        }
        let change = if bot_homes {
            json!({"botHomes":true})
        } else {
            json!({})
        };
        self.host.port().tell("itemsV2Changed", &change);
    }

    pub(super) fn observe_items_v2(&self, state: &HostState) {
        let mut views = self.items_feed.relock();
        if views.local.stamp.is_none() && views.peer.stamp.is_none() {
            return;
        }
        let rosters = self.rosters_stamp();
        let stamp = dynamic_stamp(state, self.bots().all(), rosters, &listed());
        let now = self.now();
        let Views { local, peer, .. } = &mut *views;
        let mut changed = self.items().refresh_archive_clock(now);
        for view in [local, peer] {
            if view.stamp.is_some() && !view.current(stamp, now) {
                view.stamp = None;
                changed = true;
            }
        }
        if changed {
            self.host
                .port()
                .tell("itemsV2Changed", &json!({"botHomes":true}));
        }
    }
}

#[cfg(test)]
mod routine_tests {
    use super::*;

    #[test]
    fn a_bots_routines_leave_out_an_agents_spent_one_time_start_and_keep_the_rest() {
        let bot = BotRecord {
            id: "b".into(),
            folder: "/bot".into(),
            ..Default::default()
        };
        let once = json!({"kind": "once", "at": "2026-12-14T05:00:00Z"});
        let wait = json!({"kind": "event", "event": {"source": "files", "path": "/bot"}, "by": "2026-12-14T05:00:00Z"});
        let every = json!({"kind": "interval", "minutes": 60});
        let schedule = |id: &str, name: &str, frequency: &Value, enabled: bool| {
            json!({"id": id, "name": name, "prompt": "p", "cwd": "/bot", "frequency": frequency,
                "model": null, "autoApprove": false, "enabled": enabled, "createdAt": "2026-12-14T00:00:00Z"})
        };
        let run = |id: &str, status: &str| {
            json!({"id": format!("r-{id}"), "scheduleId": id, "trigger": "schedule",
                "startedAt": "2026-12-14T05:00:00Z", "endedAt": "2026-12-14T05:01:00Z", "status": status})
        };
        let state: SchedulesState = serde_json::from_value(json!({
            "paused": false,
            "schedules": [
                schedule("failed", "[agent] failed", &once, false),
                schedule("stopped", "[agent] stopped", &once, false),
                schedule("missed", "[agent] missed", &wait, false),
                schedule("running", "[agent] running", &once, false),
                schedule("paused", "[agent] paused", &once, false),
                schedule("later", "[agent] later", &once, true),
                schedule("every", "[agent] every", &every, true),
                schedule("mine", "Mine", &once, false),
            ],
            "runs": [
                run("failed", "failed"),
                run("stopped", "stopped"),
                run("missed", "skipped"),
                run("running", "running"),
                run("every", "failed"),
                run("mine", "failed"),
            ],
            "nextRuns": {"later": "2026-12-14T09:00:00Z", "every": "2026-12-14T06:00:00Z"},
        }))
        .unwrap();
        let rows = bot_home_routines(&bot, &state);
        let listed: Vec<(&str, &str)> = rows
            .iter()
            .map(|row| (row["id"].as_str().unwrap(), row["state"].as_str().unwrap()))
            .collect();
        assert_eq!(
            listed,
            [
                ("every", "failed"),
                ("mine", "failed"),
                ("running", "running"),
                ("later", "scheduled"),
                ("paused", "paused"),
            ]
        );
    }
}
