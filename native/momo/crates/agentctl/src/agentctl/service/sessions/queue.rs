//! The host's worker budget at work: `momo_session_open` past the budget waits in one queue for the whole computer,
//! taken round robin across bots (each bot, or each chat that is no bot's, is one lane), and starts by itself when a
//! worker finishes or memory pressure eases. A bot's available planned work gets one wake per ready set.
//! A journal remembers those sets and interrupted opens across restarts, never the caller's permissions.
//! The budget itself is `resources::HostWorkerBudget`.

use crate::relock::Relock;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::{Duration, Instant};

use momo_checks::heavy::MemoryPressure;

use crate::agentctl::journal::items::{ItemRecord, Items, OpenRequest};
use crate::agentctl::journal::mail_outbox::MAIL_OUTBOX_TTL_MS;
use crate::agentctl::journal::rooms::GroupOrigin;
use crate::agentctl::resources::{HostWorkerBudget, WorkerKind};
use crate::agentctl::rules::mail::{Mail, MailKind};
use crate::agentctl::service::js::one_line;
use crate::agentctl::service::ptc::{self, VerifiedCaller};
use crate::agentctl::service::resolve::local_device;
use crate::agentctl::service::types::{ControlTab, OpenOne, TabStatus, Tool};
use crate::agentctl::service::{AgentControl, ITEM_OPEN_REQUEST, Inner};

/// How often a waiting queue looks at the host again when nothing woke it sooner (a worker settling wakes it at once).
const RECHECK: Duration = Duration::from_secs(3);
/// How long the host line of a bot's context is reused: the heavy pool's status reads files and the disks.
const HOST_LINE_TTL: Duration = Duration::from_secs(5);

/// Each local open keeps one reservation through setup. Once the tab is known,
/// the reservation and the live worker share its identity.
static NEXT_SLOT: AtomicU64 = AtomicU64::new(0);
static INFLIGHT: Mutex<BTreeMap<u64, Option<String>>> = Mutex::new(BTreeMap::new());
static QUEUE: LazyLock<Mutex<HostQueue<Queued>>> = LazyLock::new(Default::default);
static KICK: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);

pub(in crate::agentctl::service) struct Slot(pub(in crate::agentctl::service) u64);

/// Bind before the desktop publishes the first snapshot containing this tab.
pub fn bind_slot(id: u64, tab: &str) {
    if let Some(entry) = INFLIGHT.relock().get_mut(&id) {
        *entry = Some(tab.to_owned());
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        INFLIGHT.relock().remove(&self.0);
        KICK.notify_one();
    }
}

fn take_slot() -> Slot {
    let id = NEXT_SLOT.fetch_add(1, Ordering::Relaxed);
    INFLIGHT.relock().insert(id, None);
    Slot(id)
}

pub fn inflight() -> usize {
    INFLIGHT.relock().len()
}

/// Read the tabs under the same lock that binds and releases slots. A scan
/// crossing the handoff must always count a worker exactly once.
pub(in crate::agentctl::service) fn worker_load(workers: impl Iterator<Item = String>) -> usize {
    let opens = INFLIGHT.relock();
    let mut tabs: HashSet<_> = workers.collect();
    tabs.extend(opens.values().flatten().cloned());
    tabs.len() + opens.values().filter(|tab| tab.is_none()).count()
}

/// Something settled (a worker reported, closed, or an open finished): the queue looks at the host now.
pub fn kick() {
    KICK.notify_one();
}

/// Only enough to report an interrupted open. Neither a brief nor a caller's
/// authority survives a restart. Live receipts also cover the interval between
/// popping a request and recording the worker on its item.
#[derive(Clone, Serialize, Deserialize)]
struct Receipt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<GroupOrigin>,
    bot: Option<String>,
    session: Option<String>,
    item: Option<String>,
    /// A review or throwaway check can be waiting beside the item's worker.
    #[serde(default)]
    follow_up: bool,
    at: f64,
    #[serde(skip)]
    live: bool,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Absence {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    event: Option<String>,
    generation: u64,
    since: f64,
    // Old passive reminders are not recovery attempts.
    #[serde(default)]
    wake: Option<u64>,
    #[serde(default)]
    resumed: bool,
}

struct Collecting {
    generation: u64,
    turn: u64,
    since: f64,
}

#[derive(Default, Serialize, Deserialize)]
struct Journal {
    pending: BTreeMap<String, Receipt>,
    announced: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    absences: BTreeMap<String, BTreeMap<String, Absence>>,
    /// Only the current process can have an automatic result sweep in flight.
    #[serde(skip)]
    collecting: BTreeMap<String, BTreeMap<String, Collecting>>,
    #[serde(skip)]
    check_planned: bool,
    #[serde(skip)]
    file: Option<PathBuf>,
}

impl Journal {
    fn load(control: &AgentControl) -> Self {
        let file = control
            .bot_config_dir
            .as_ref()
            .map(|p| p.with_file_name("worker-queue.json"));
        let mut saved = file
            .as_ref()
            .and_then(|path| {
                crate::disk::saves::waiting_content(path).or_else(|| std::fs::read(path).ok())
            })
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .unwrap_or_default();
        saved.file = file;
        saved
    }

    fn save(&self) {
        if let Some(file) = &self.file
            && let Err(error) = crate::agentctl::journal::write_text(
                file,
                &serde_json::to_string(self).expect("queue journal"),
                Some(0o600),
            )
        {
            eprintln!("[host-queue] cannot save queue notices: {error}");
        }
    }
}

struct Tracking {
    owner: Weak<Inner>,
    journal: Arc<Mutex<Journal>>,
}

// A service owns a profile. A weak key keeps neither its port nor its item store open.
static TRACKING: Mutex<Vec<Tracking>> = Mutex::new(Vec::new());

fn journal(control: &AgentControl) -> Arc<Mutex<Journal>> {
    let owner = Arc::downgrade(&control.0);
    let mut entries = TRACKING.relock();
    entries.retain(|entry| entry.owner.strong_count() != 0);
    if let Some(entry) = entries.iter().find(|entry| entry.owner.ptr_eq(&owner)) {
        return entry.journal.clone();
    }
    let journal = Arc::new(Mutex::new(Journal::load(control)));
    entries.push(Tracking {
        owner,
        journal: journal.clone(),
    });
    journal
}

/// Bot contexts are made under the item lock. Read live receipts by host
/// lane (bot id) without acquiring the scheduler lock or looking up tabs.
pub(in crate::agentctl::service) fn queued_items(bot: &str) -> HashSet<String> {
    let journals: Vec<_> = TRACKING
        .relock()
        .iter()
        .filter(|entry| entry.owner.strong_count() != 0)
        .map(|entry| entry.journal.clone())
        .collect();
    let mut ids = HashSet::new();
    for ledger in journals {
        ids.extend(
            ledger
                .relock()
                .pending
                .values()
                .filter(|r| r.live && r.bot.as_deref() == Some(bot))
                .filter_map(|r| r.item.clone()),
        );
    }
    ids
}

/// Live receipts cover the interval before a queued worker even has a tab.
/// Once admitted the open itself takes precedence until its first prompt is sent.
pub(in crate::agentctl::service) fn item_starts(
    control: &AgentControl,
) -> BTreeMap<String, &'static str> {
    let mut starts: BTreeMap<_, _> = journal(control)
        .relock()
        .pending
        .values()
        .filter(|receipt| receipt.live)
        .filter_map(|receipt| Some((receipt.item.clone()?, "queued")))
        .collect();
    starts.extend(
        control
            .mem()
            .item_opens
            .keys()
            .cloned()
            .map(|id| (id, "starting")),
    );
    starts
}

/// Board readiness is independent of the host's current worker budget.
pub(in crate::agentctl::service) struct Planned {
    pub snoozed: bool,
    pub assigned: bool,
    pub blocked_by: Option<u32>,
    pub ready: bool,
}

pub(in crate::agentctl::service) fn planned(
    store: &Items,
    item: &ItemRecord,
    now: f64,
    queued: bool,
) -> Planned {
    let snoozed = item.snoozed(now);
    let assigned = queued || item.work.as_ref().is_some_and(|work| !work.released);
    let blocked = crate::agentctl::service::work::waits_for(store, item).is_some();
    // A deleted predecessor still blocks, even when its number is unavailable.
    let blocked_by = item
        .after
        .as_deref()
        .filter(|_| blocked)
        .and_then(|id| store.get(id))
        .map(|first| first.number);
    Planned {
        snoozed,
        assigned,
        blocked_by,
        ready: !blocked && !assigned && !snoozed,
    }
}

const START: &str = "Start all independent ready items in parallel this turn with momo_session_open { sessions: [...] }.";
const BACKLOG: &str = "For intentional backlog, set snooze_until.";

struct Ready {
    ids: Vec<String>,
    numbers: Vec<String>,
}

impl Ready {
    fn hint(&self, budget: &HostWorkerBudget) -> String {
        format!(
            "\nReady: {} · {} worker slots free. {START}",
            self.numbers.join(", "),
            budget.free()
        )
    }
}

struct Queued {
    control: AgentControl,
    caller_tab: String,
    caller_device: Option<String>,
    caller_lane: Option<String>,
    assignment: Option<(String, u64)>,
    could_manage: bool,
    ticket: String,
    receipt: Receipt,
    /// A fresh queue task loses task locals. It must not inherit a replacement chat's authority.
    plan: Option<VerifiedCaller>,
    /// Which call asked for the item, and whether it was sent again: a task local too, and what keeps a lost answer's
    /// retry from opening a second session.
    request: Option<(OpenRequest, bool)>,
    open: OpenOne,
    kind: WorkerKind,
    priority: bool,
}

/// Successors ready to start, held for their bot's chat until the host has room.
struct HeldWake {
    control: AgentControl,
    session: String,
    items: Vec<String>,
}

/// What waits in a lane: whether it is a light worker, and the item it works on.
trait Waiting {
    fn priority(&self) -> bool;
    fn kind(&self) -> WorkerKind;
    fn item(&self) -> Option<&str>;
}

impl Waiting for Queued {
    fn priority(&self) -> bool {
        self.priority
    }
    fn kind(&self) -> WorkerKind {
        self.kind
    }
    fn item(&self) -> Option<&str> {
        self.open.item.as_deref()
    }
}

struct HostQueue<Q> {
    lanes: BTreeMap<String, VecDeque<Q>>,
    /// Lanes in their turn order: the next open comes from the front one, which then goes to the back.
    turn: VecDeque<String>,
    priority_turn: VecDeque<String>,
    ordinary_due: bool,
    wakes: BTreeMap<String, HeldWake>,
    wake_turn: VecDeque<String>,
    draining: bool,
}

impl<Q> Default for HostQueue<Q> {
    fn default() -> Self {
        Self {
            lanes: BTreeMap::new(),
            turn: VecDeque::new(),
            priority_turn: VecDeque::new(),
            ordinary_due: false,
            wakes: BTreeMap::new(),
            wake_turn: VecDeque::new(),
            draining: false,
        }
    }
}

impl<Q: Waiting> HostQueue<Q> {
    fn waiting(&self) -> usize {
        self.lanes.values().map(VecDeque::len).sum()
    }

    fn push(&mut self, lane: &str, queued: Q) -> usize {
        let turn = if queued.priority() {
            &mut self.priority_turn
        } else {
            &mut self.turn
        };
        if !turn.iter().any(|held| held == lane) {
            turn.push_back(lane.to_owned());
        }
        self.lanes
            .entry(lane.to_owned())
            .or_default()
            .push_back(queued);
        self.waiting()
    }

    #[cfg(test)]
    fn pop(&mut self, budget: &HostWorkerBudget) -> Option<Q> {
        self.pop_with(|_| *budget)
    }

    // Alternate when both classes fit. Each keeps its own round robin so
    // a steady stream of reviews cannot consume another bot's ordinary turn.
    fn pop_with(&mut self, mut budget_of: impl FnMut(&Q) -> HostWorkerBudget) -> Option<Q> {
        for priority in [!self.ordinary_due, self.ordinary_due] {
            let turn = if priority {
                &mut self.priority_turn
            } else {
                &mut self.turn
            };
            for _ in 0..turn.len() {
                let lane = turn.pop_front()?;
                let Some(queue) = self.lanes.get_mut(&lane) else {
                    continue;
                };
                let matches = |q: &Q| q.priority() == priority;
                // Preserve FIFO among eligible workers, including within a single bot.
                let Some(at) = queue
                    .iter()
                    .position(|q| matches(q) && budget_of(q).admits_worker(q.kind()))
                else {
                    if queue.iter().any(matches) {
                        turn.push_back(lane);
                    }
                    continue;
                };
                let next = queue.remove(at);
                if queue.is_empty() {
                    self.lanes.remove(&lane);
                } else if queue.iter().any(matches) {
                    turn.push_back(lane);
                }
                self.ordinary_due = priority && !self.turn.is_empty();
                return next;
            }
        }
        None
    }

    fn position(&self, lane: &str, item: &str) -> Option<usize> {
        self.lanes
            .get(lane)?
            .iter()
            .position(|queued| queued.item() == Some(item))
            .map(|at| at + 1)
    }

    fn hold_wake(&mut self, control: &AgentControl, session: &str, items: &[String]) {
        let held = self
            .wakes
            .entry(session.to_owned())
            .or_insert_with(|| HeldWake {
                control: control.clone(),
                session: session.to_owned(),
                items: Vec::new(),
            });
        for id in items {
            if !held.items.contains(id) {
                held.items.push(id.clone());
            }
        }
        if !self.wake_turn.iter().any(|held| held == session) {
            self.wake_turn.push_back(session.to_owned());
        }
    }

    fn pop_wake(&mut self) -> Option<HeldWake> {
        let session = self.wake_turn.pop_front()?;
        self.wakes.remove(&session)
    }
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// A test's budget (`set_test_budget`); without one a test host has room for every open, so no test queues by the
    /// machine it runs on.
    static TEST_BUDGET: std::cell::Cell<Option<HostWorkerBudget>> = const { std::cell::Cell::new(None) };
}

#[cfg(any(test, feature = "test-support"))]
pub fn set_test_budget(budget: Option<HostWorkerBudget>) {
    TEST_BUDGET.with(|cell| cell.set(budget));
}

/// Drops any queued opens and held wakes owned by a closing `AgentControl`, so a closed instance never lingers in the
/// process-wide queue.
pub fn clear_for(control: &AgentControl) {
    TRACKING
        .relock()
        .retain(|entry| !entry.owner.ptr_eq(&Arc::downgrade(&control.0)));
    let mut guard = QUEUE.relock();
    let queue = &mut *guard;
    for items in queue.lanes.values_mut() {
        items.retain(|queued| !std::sync::Arc::ptr_eq(&queued.control.0, &control.0));
    }
    queue.lanes.retain(|_, items| !items.is_empty());
    queue.turn.retain(|lane| {
        queue
            .lanes
            .get(lane)
            .is_some_and(|q| q.iter().any(|o| !o.priority))
    });
    queue.priority_turn.retain(|lane| {
        queue
            .lanes
            .get(lane)
            .is_some_and(|q| q.iter().any(|o| o.priority))
    });
    queue.ordinary_due &= !queue.turn.is_empty();
    queue
        .wakes
        .retain(|_, wake| !std::sync::Arc::ptr_eq(&wake.control.0, &control.0));
    queue
        .wake_turn
        .retain(|session| queue.wakes.contains_key(session));
}

fn budget_with_override(base: HostWorkerBudget, override_code: Option<usize>) -> HostWorkerBudget {
    match override_code {
        Some(code) => HostWorkerBudget {
            active: base.active,
            code,
            light: code.saturating_add((code / 2).max(1)),
            pressure: MemoryPressure::Normal,
            available_bytes: base.available_bytes,
            total_bytes: base.total_bytes,
        },
        None => base,
    }
}

/// The host's budget now: the computer's memory and every worker running on it.
pub fn host_budget() -> HostWorkerBudget {
    let active = crate::agentctl::service::host_worker_load();
    #[cfg(any(test, feature = "test-support"))]
    return TEST_BUDGET
        .with(std::cell::Cell::get)
        .unwrap_or(HostWorkerBudget {
            active,
            code: usize::MAX / 2,
            light: usize::MAX / 2,
            pressure: MemoryPressure::Normal,
            available_bytes: 0,
            total_bytes: 0,
        });
    #[cfg(not(any(test, feature = "test-support")))]
    HostWorkerBudget::compute(
        momo_checks::heavy::budget_snapshot(),
        std::thread::available_parallelism().map_or(1, std::num::NonZero::get),
        active,
    )
}

fn worker_kind(open: &OpenOne) -> WorkerKind {
    if open.throwaway == Some(true) && open.item.is_none() && open.worktree.is_none() {
        WorkerKind::Light
    } else if super::open::system_task(open) {
        WorkerKind::Maintenance
    } else {
        WorkerKind::Code
    }
}

/// What an open is, in a queue line: its item, or the first words of its message.
fn what(open: &OpenOne, control: &AgentControl) -> String {
    if let Some(item) = open
        .item
        .as_deref()
        .and_then(|id| control.items().get(id).cloned())
    {
        return format!("#{} “{}”", item.number, item.title);
    }
    open.message
        .as_deref()
        .map(|message| format!("“{}”", one_line(message, 60)))
        .or_else(|| {
            open.reopen
                .as_ref()
                .map(|reopen| format!("reopen {reopen}"))
        })
        .unwrap_or_else(|| "a session".to_owned())
}

/// `workers X/Y` as the queue and the bot context say it.
fn slots_text(budget: &HostWorkerBudget) -> String {
    format!(
        "{}/{} worker slots in use on this computer (all bots), {} free",
        budget.active,
        budget.code,
        budget.free()
    )
}

/// The decision for each session of one open: a slot to start it now, or the line its queued result says.
pub(in crate::agentctl::service) enum Admission {
    /// Starts now, holding its slot (none for a paired host's) until the open made its tab.
    Now {
        slot: Option<Slot>,
    },
    Queued(String),
}

impl AgentControl {
    pub(in crate::agentctl::service) fn host_budget(&self) -> HostWorkerBudget {
        budget_with_override(host_budget(), self.tuning.worker_budget)
    }

    /// Takes a budget slot for each session of an open from `caller`, or queues it in its bot's lane. A paired host's
    /// session runs on that computer and is not this one's to budget. Once anything waits, a new open queues behind
    /// it, so no lane jumps the line.
    pub(in crate::agentctl::service) fn admit_opens(
        &self,
        caller: &ControlTab,
        opens: &[OpenOne],
    ) -> Vec<Admission> {
        let bot = self
            .bot_of_folder(&caller.cwd)
            .filter(|_| caller.device.is_none())
            .map(|bot| bot.id);
        let lane = bot
            .clone()
            .unwrap_or_else(|| format!("tab:{}", caller.tab_id));
        // Read before the queue is locked: the items lock is taken under others' (`bot_context`), never under it.
        let kinds: Vec<_> = opens.iter().map(worker_kind).collect();
        let labels: Vec<String> = opens.iter().map(|open| what(open, self)).collect();
        let could_manage = self.host.state().manage_enabled;
        let assignment = self
            .items()
            .bound_worker(Some(&caller.tab_id), caller.session_path.as_deref())
            .map(|(id, generation)| (id.to_owned(), generation));
        let priority: Vec<_> = {
            let store = self.items();
            opens
                .iter()
                .map(|open| {
                    open.model
                        .as_deref()
                        .is_some_and(|m| m.eq_ignore_ascii_case("review"))
                        || open
                            .item
                            .as_deref()
                            .zip(bot.as_deref())
                            .is_some_and(|(id, bot)| {
                                store.blocks_work(bot, id)
                                    || (super::open::follows_up(open)
                                        && store
                                            .get(id)
                                            .and_then(|row| row.work.as_ref())
                                            .is_some_and(|work| work.authorized()))
                            })
                })
                .collect()
        };
        let ledger = journal(self);
        let mut receipts = Vec::new();
        let mut queue = QUEUE.relock();
        // A batch may have only one immediate slot. Keep responses in caller order.
        let mut order: Vec<_> = (0..opens.len()).collect();
        order.sort_by_key(|&at| !priority[at]);
        let mut admit = |at: usize| {
            let open = &opens[at];
            let label = &labels[at];
            let priority = priority[at];
            if open
                .device
                .as_deref()
                .is_some_and(|name| !local_device(name))
            {
                return Admission::Now { slot: None };
            }
            if let Some(item) = open.item.as_deref()
                && let Some(at) = queue.position(&lane, item)
            {
                return Admission::Queued(format!(
                    "{label} is already queued ({at} in its bot's line): Momo starts it when a worker slot frees."
                ));
            }
            let budget = self.host_budget();
            let kind = kinds[at];
            if queue.waiting() == 0 && budget.admits_worker(kind) {
                return Admission::Now {
                    slot: Some(take_slot()),
                };
            }
            let receipt = Receipt {
                origin: open.group_origin.clone(),
                bot: bot.clone(),
                session: caller.session_path.clone(),
                item: open.item.clone(),
                follow_up: super::open::follows_up(open),
                at: self.now(),
                live: true,
            };
            let ticket = Self::queue_notice_id("queued-open");
            receipts.push((ticket.clone(), receipt.clone()));
            let waiting = queue.push(
                &lane,
                Queued {
                    control: self.clone(),
                    caller_tab: caller.tab_id.clone(),
                    caller_device: caller.device.clone(),
                    caller_lane: caller.lane_tab.clone(),
                    assignment: assignment.clone(),
                    could_manage,
                    ticket,
                    plan: ptc::queued_caller(),
                    request: ITEM_OPEN_REQUEST.try_with(Clone::clone).ok(),
                    open: open.clone(),
                    priority,
                    kind,
                    receipt,
                },
            );
            Admission::Queued(format!(
                "Queued {label}: {}{}; {waiting} open{} wait{} in the host queue (round robin across bots). Momo starts it by itself when a slot frees and mails you how it opened; do not open it again.",
                slots_text(&budget),
                pressure_note(budget.pressure),
                if waiting == 1 { "" } else { "s" },
                if waiting == 1 { "s" } else { "" },
            ))
        };
        let mut admissions: Vec<_> = order.into_iter().map(|at| (at, admit(at))).collect();
        admissions.sort_by_key(|(at, _)| *at);
        if !receipts.is_empty() {
            let has_items = receipts.iter().any(|(_, receipt)| receipt.item.is_some());
            // Take this lock only after the budget has consulted the host.
            // A chat reading the journal can already hold the items lock.
            let mut book = ledger.relock();
            book.pending.extend(receipts);
            ensure_draining(&mut queue);
            drop(queue);
            book.save();
            drop(book);
            if has_items {
                self.items_v2_changed(true, true);
            }
            if bot.is_some() {
                self.schedule_bots_tick();
            }
        }
        admissions
            .into_iter()
            .map(|(_, admission)| admission)
            .collect()
    }

    /// Read the open index, not archived history. The journal includes opens
    /// admitted from the queue whose item reservation has not landed yet.
    fn ready_plan(&self, bot: &str) -> Ready {
        let now = self.now();
        let queued = queued_items(bot);
        let store = self.items();
        let (ids, numbers) = store
            .bot_open(bot)
            .filter(|item| {
                item.status == "planned"
                    && planned(&store, item, now, queued.contains(&item.id)).ready
            })
            .map(|item| (item.id.clone(), format!("#{}", item.number)))
            .unzip();
        Ready { ids, numbers }
    }

    pub(in crate::agentctl::service) fn parallel_hint(
        &self,
        caller: &ControlTab,
        added: Option<&str>,
    ) -> String {
        let Some(bot) = self
            .bot_of_folder(&caller.cwd)
            .filter(|bot| self.item_assigner(caller, &bot.id))
        else {
            return String::new();
        };
        let ready = self.ready_plan(&bot.id);
        if ready.ids.is_empty() || added.is_some_and(|id| !ready.ids.iter().any(|i| i == id)) {
            return String::new();
        }
        let budget = self.host_budget();
        if budget.free() == 0 || budget.pressure != MemoryPressure::Normal {
            return String::new();
        }
        ready.hint(&budget)
    }

    /// A pass handing out a new item's context may already be running when
    /// the idle edge arrives. Carry its request through the coalesced pass.
    pub(in crate::agentctl::service) fn request_plan_check(&self) {
        journal(self).relock().check_planned = true;
    }

    /// Activity (including a worker leaving) and the regular pass (including
    /// snooze expiry) share this check. Let any busy chat finish its batch first.
    pub(in crate::agentctl::service) async fn nudge_planned(&self) {
        let state = self.host.state();
        let ledger = journal(self);
        if !state.enabled || !std::mem::take(&mut ledger.relock().check_planned) {
            return;
        }
        let homes: Vec<_> = self
            .bots()
            .all()
            .iter()
            .filter(|bot| !bot.paused && bot.moving.is_none())
            .map(|bot| (bot.id.clone(), bot.home.clone()))
            .collect();
        let mut budget = None;
        for (bot, home) in homes {
            let private = home.is_some();
            let home = home.unwrap_or_else(|| format!("group:{bot}"));
            let held = !private
                || state.tabs.iter().any(|tab| {
                    tab.device.is_none()
                        && tab.session_path.as_deref() == Some(&home)
                        && (tab.busy
                            || tab.recovering()
                            || !tab.asks.is_empty()
                            || tab.drafting
                            || !matches!(tab.status, TabStatus::Ready | TabStatus::Asleep)
                            || tab.last_run.as_ref().is_some_and(|run| {
                                matches!(run.stop_reason.as_str(), "aborted" | "error")
                            }))
                });
            self.nudge_work(&bot, &home, held).await;
            let ready = self.ready_plan(&bot);
            if ready.ids.is_empty() {
                let mut book = ledger.relock();
                if book.announced.remove(&bot).is_some() {
                    book.save();
                }
                continue;
            }
            if ledger.relock().announced.get(&bot) == Some(&ready.ids) {
                continue;
            }
            let budget = budget.get_or_insert_with(|| self.host_budget());
            if budget.free() == 0
                || budget.pressure != MemoryPressure::Normal
                || QUEUE.relock().waiting() != 0
            {
                continue;
            }
            self.mail_ready_inner(&home, &ready.ids, budget, held).await;
        }
    }

    // No free worker slot is needed to collect an existing result. Reuse
    // the ready-set journal, keeping receipts only for open assignments.
    async fn nudge_work(&self, bot: &str, home: &str, held: bool) {
        let state = self.host.state();
        let ledger = journal(self);
        let starts = item_starts(self);
        let home_turn = state
            .tabs
            .iter()
            .find(|tab| tab.device.is_none() && tab.session_path.as_deref() == Some(home))
            .and_then(|tab| tab.last_run.as_ref()?.id);
        // Take no room or bot lock while the item journal is held. An unrelated
        // Home turn cannot consume a group's absence receipt.
        let prior = ledger
            .relock()
            .absences
            .get(bot)
            .cloned()
            .unwrap_or_default();
        let events: Vec<_> = self
            .items()
            .bot_open(bot)
            .filter_map(|row| {
                Some((
                    row.group_origin()?.clone(),
                    prior.get(&row.id)?.event.clone()?,
                ))
            })
            .collect();
        let completed: HashSet<_> = events
            .into_iter()
            .filter(|(origin, event)| self.group_completed(origin, event))
            .map(|(_, event)| event)
            .collect();
        let origins: HashSet<_> = self
            .items()
            .bot_open(bot)
            .filter_map(|item| item.group_origin().cloned())
            .collect();
        let turns: BTreeMap<_, _> = origins
            .into_iter()
            .filter(|origin| self.group_valid(origin))
            .map(|origin| {
                let chat = self.group_chat(&origin);
                let tab = state
                    .tabs
                    .iter()
                    .find(|tab| tab.device.is_none() && chat.is_some() && tab.session_path == chat);
                let held = tab.is_some_and(|tab| {
                    tab.busy
                        || tab.recovering()
                        || tab.drafting
                        || !tab.asks.is_empty()
                        || !matches!(tab.status, TabStatus::Ready | TabStatus::Asleep)
                        || tab.last_run.as_ref().is_some_and(|run| {
                            matches!(run.stop_reason.as_str(), "aborted" | "error")
                        })
                });
                (
                    origin,
                    (held, tab.and_then(|tab| tab.last_run.as_ref()?.id)),
                )
            })
            .collect();
        let mut notices = Vec::new();
        let mut recovery = Vec::new();
        let mut changes = Vec::new();
        let refresh;
        {
            let mut store = self.items();
            let now = self.now();
            let mut book = ledger.relock();
            let key = format!("finish/{bot}");
            let mut announced = book.announced.get(&key).cloned().unwrap_or_default();
            let mut live = HashSet::new();
            let mut collecting = book.collecting.remove(bot).unwrap_or_default();
            let mut pending = BTreeMap::new();
            let previous = book.absences.get(bot);
            let mut absences = BTreeMap::new();
            let mut missing = BTreeMap::<Option<GroupOrigin>, (String, Vec<String>)>::new();
            for row in store.bot_open(bot) {
                let origin = row.group_origin().filter(|o| turns.contains_key(*o));
                let (held, home_turn) = origin
                    .and_then(|o| turns.get(o))
                    .copied()
                    .unwrap_or((held, home_turn));
                let id = format!("finish-{}-{}", row.id, row.evidence_generation());
                live.insert(id.clone());
                let activity = if starts.contains_key(&row.id) {
                    None
                } else {
                    row.recovery_activity(&state, &store, now)
                };
                if !held && activity == Some(false) && row.uncollected_result() {
                    let mut item = row.clone();
                    item.reconcile_worker(now, None);
                    changes.push(item);
                    continue;
                }
                if let Some(text) = row.finish_notice(&state, now) {
                    if !held && !announced.contains(&id) {
                        announced.push(id.clone());
                        let mut notice =
                            Mail::new(&id, "momo", "Momo", "", MailKind::Note, &text, now);
                        notice.group_origin = origin.cloned();
                        notices.push(notice);
                    }
                    continue;
                }
                if row.bot_status() != "working" {
                    continue;
                }
                let generation = row.evidence_generation();
                let prior = previous
                    .and_then(|rows| rows.get(&row.id))
                    .filter(|old| old.generation == generation);
                const COOLDOWN_MS: f64 = 30_000.0;
                // A launch, answer or automatic report already has a delivery path.
                // Repeated observations of the same idle turn never extend its window.
                if activity == Some(false) {
                    let result = row.collecting_turn(&state).map(|turn| {
                        let entry = collecting
                            .remove(&row.id)
                            .filter(|old| old.generation == generation && old.turn == turn)
                            .unwrap_or(Collecting {
                                generation,
                                turn,
                                since: now,
                            });
                        let since = entry.since;
                        pending.insert(row.id.clone(), entry);
                        since
                    });
                    if result
                        .into_iter()
                        .chain(row.work_handoff(&store))
                        .any(|at| (0.0..COOLDOWN_MS).contains(&(now - at)))
                    {
                        if let Some(old) = prior {
                            absences.insert(row.id.clone(), old.clone());
                        }
                        continue;
                    }
                }
                // A worker flapping on the same assignment can wake at most once per 30s.
                if let Some(old) = prior.filter(|old| old.wake.is_some()) {
                    let mut receipt = old.clone();
                    receipt.resumed |= activity == Some(true);
                    if !receipt.resumed || now - receipt.since < COOLDOWN_MS {
                        if !held
                            && activity == Some(false)
                            && !receipt.resumed
                            && receipt
                                .event
                                .as_ref()
                                .map_or(home_turn > receipt.wake, |event| completed.contains(event))
                            && row.touched <= receipt.since
                        {
                            let mut item = row.clone();
                            item.reconcile_worker(now, Some("Recovery ended without a running worker. Check the saved work before retrying."));
                            changes.push(item);
                        } else {
                            absences.insert(row.id.clone(), receipt);
                        }
                        continue;
                    }
                }
                if !held && activity == Some(false) {
                    let (event, numbers) = missing
                        .entry(origin.cloned())
                        .or_insert_with(|| (Self::queue_notice_id("missing-worker"), Vec::new()));
                    numbers.push(format!("#{}", row.number));
                    absences.insert(
                        row.id.clone(),
                        Absence {
                            event: origin.map(|_| event.clone()),
                            generation,
                            since: now,
                            wake: Some(home_turn.unwrap_or_default()),
                            resumed: false,
                        },
                    );
                }
            }
            for (origin, (event, missing)) in missing {
                let text = format!(
                    "Resume interrupted work now: {}. Read each item again with momo_item show. Skip paused, snoozed, waiting, needs_you, changed or already active work. For working items, check the saved result and resume the assigned worker with momo_session_send, or dispatch once if unassigned. Before yielding, verify it is running or set review, merge, waiting with the blocker, or done as appropriate.",
                    missing.join(", ")
                );
                let mut mail = Mail::new(&event, "momo", "Momo", "", MailKind::Blocked, &text, now);
                mail.group_origin = origin;
                recovery.push((home.to_owned(), mail));
            }
            refresh = !changes.is_empty();
            // The item outbox survives a missing Home or a failed delivery.
            if (!recovery.is_empty() || refresh)
                && let Err(error) =
                    store.commit_owner_scoped(changes, None, None, &recovery, &[], &[])
            {
                eprintln!("[items] recovery not saved: {error}");
                return;
            }
            let changed = previous.map_or(!absences.is_empty(), |old| old != &absences);
            if !pending.is_empty() {
                book.collecting.insert(bot.into(), pending);
            }
            if changed {
                if absences.is_empty() {
                    book.absences.remove(bot);
                } else {
                    book.absences.insert(bot.into(), absences);
                }
            }
            let old = announced.len();
            announced.retain(|id| live.contains(id));
            if changed || !notices.is_empty() || announced.len() != old {
                book.announced.insert(key, announced);
                book.save();
            }
        }
        if refresh {
            self.items_changed(true);
        }
        if !recovery.is_empty() {
            self.deliver_item_mail(home).await;
        }
        for mail in notices {
            self.mail_session(home, mail, true).await;
        }
    }

    /// Successors whose predecessors are done, per bot chat (`session`): one mail now when the host has a slot free
    /// and its memory is not pressed, else held until it has.
    pub(in crate::agentctl::service) async fn wake_ready(&self, session: &str, items: Vec<String>) {
        let budget = self.host_budget();
        let now = {
            let mut queue = QUEUE.relock();
            let free = budget.free() > 0
                && budget.pressure == MemoryPressure::Normal
                && queue.waiting() == 0
                && !queue.wakes.contains_key(session);
            if !free {
                queue.hold_wake(self, session, &items);
                ensure_draining(&mut queue);
            }
            free
        };
        if now {
            self.mail_ready(session, &items, &budget).await;
        }
    }

    /// The mail that wakes a bot for its ready items, the ones still ready (open, unassigned, waiting on nothing).
    async fn mail_ready(&self, session: &str, items: &[String], budget: &HostWorkerBudget) {
        self.mail_ready_inner(session, items, budget, false).await;
    }

    async fn mail_ready_inner(
        &self,
        session: &str,
        items: &[String],
        budget: &HostWorkerBudget,
        held: bool,
    ) {
        let bot = {
            let bots = self.bots();
            bots.of_session(session)
                .or_else(|| {
                    let id = session.strip_prefix("group:")?;
                    bots.all()
                        .iter()
                        .find(|bot| bot.id == id && bot.home.is_none())
                })
                .cloned()
        };
        let Some(bot) = bot else { return };
        if bot.paused
            || bot.moving.is_some()
            || self.host.port().is_closed()
            || budget.free() == 0
            || budget.pressure != MemoryPressure::Normal
        {
            return;
        }
        // Check here for all three paths: idle passes, a predecessor finishing,
        // and a held wake reaching the front of the host queue.
        let busy = self.host.state().tabs.iter().any(|tab| {
            tab.device.is_none()
                && (tab.busy || tab.status == TabStatus::Running)
                && (tab.cwd == bot.folder
                    || tab
                        .session_path
                        .as_deref()
                        .is_some_and(|s| bot.has_session(s)))
        });
        let plan = self.ready_plan(&bot.id);
        let planned = items.iter().any(|id| plan.ids.contains(id));
        let mut batches = BTreeMap::<Option<GroupOrigin>, (Vec<String>, Vec<String>)>::new();
        let mut ready_ids = Vec::new();
        {
            let store = self.items();
            // Preserve the existing notice for non-planned successors too.
            let other = items.iter().filter(|id| {
                store.get(id).is_some_and(|item| {
                    item.status != "planned" && item.is_open() && item.after.is_some()
                })
            });
            if busy {
                // The idle pass recomputes planned work. Only other successors
                // need to keep their place, since that pass won't see them.
                let deferred: Vec<_> = other.cloned().collect();
                drop(store);
                if !deferred.is_empty() {
                    let mut queue = QUEUE.relock();
                    queue.hold_wake(self, session, &deferred);
                    ensure_draining(&mut queue);
                }
                return;
            }
            let batch = plan.ids.iter().filter(|_| planned);
            for id in batch.chain(other) {
                let Some(item) = store.get(id) else { continue };
                if item.bot != bot.id
                    || !item.is_open()
                    || item.snoozed(self.now())
                    || item.work.as_ref().is_some_and(|work| !work.released)
                    || crate::agentctl::service::work::waits_for(&store, item).is_some()
                {
                    continue;
                }
                let origin = item.group_origin().cloned();
                if origin.is_none() && (held || bot.home.is_none() && bot.is_room_chat(session)) {
                    continue;
                }
                if item.status == "planned" {
                    ready_ids.push(id.clone());
                }
                let (dependencies, lines) = batches.entry(origin.clone()).or_default();
                if let Some(first) = item
                    .after
                    .as_deref()
                    .and_then(|first| store.get(first))
                    .filter(|first| first.group_origin() == origin.as_ref())
                {
                    dependencies.push(format!("{}-{}", item.id, first.id));
                    lines.push(format!(
                        "- #{} “{}” (after #{} “{}”, done)",
                        item.number, item.title, first.number, first.title
                    ));
                } else {
                    lines.push(format!("- #{} “{}”", item.number, item.title));
                }
            }
        }
        if batches.is_empty() {
            return;
        }
        if planned {
            let ledger = journal(self);
            let mut book = ledger.relock();
            if book.announced.get(&bot.id) == Some(&plan.ids)
                || book
                    .pending
                    .values()
                    .any(|p| p.item.as_ref().is_some_and(|id| plan.ids.contains(id)))
            {
                return;
            }
            if book.announced.get(&bot.id) == Some(&ready_ids) {
                return;
            }
            book.announced.insert(bot.id.clone(), ready_ids);
            book.save();
        }
        for (origin, (mut dependencies, lines)) in batches {
            let text = format!(
                "{} can start now:\n{}\nHost: {}.",
                if lines.len() == 1 { "An item" } else { "Items" },
                lines.join("\n"),
                slots_text(budget)
            );
            // Preserve the original successor mail identity. An independent item
            // can become ready again (e.g. after a snooze), with a new mail id.
            let id = if dependencies.len() == lines.len() {
                dependencies.sort_unstable();
                format!("item-ready-{}", dependencies.join("-"))
            } else {
                Self::queue_notice_id("planned")
            };
            let mut mail = Mail::new(&id, "momo", "Momo", "", MailKind::Note, &text, self.now());
            mail.instruction = Some(format!("{START} {BACKLOG}"));
            mail.group_origin = origin;
            let recipient = if bot.is_room_chat(session) {
                bot.home.as_deref().unwrap_or(session)
            } else {
                session
            };
            self.mail_session(recipient, mail, true).await;
        }
    }

    /// The bot pass is serialized, including at startup. After a restart
    /// never replay an old permission. Transfer the notice to the mail outbox
    /// under the same ticket before removing it from the queue journal.
    pub(in crate::agentctl::service) async fn recover_queue(&self) {
        let ledger = journal(self);
        let lost: Vec<_> = ledger
            .relock()
            .pending
            .iter()
            .filter(|(_, r)| !r.live)
            .map(|(key, r)| (key.clone(), r.clone()))
            .collect();
        if lost.is_empty() {
            return;
        }
        for (key, receipt) in &lost {
            if receipt.at + MAIL_OUTBOX_TTL_MS >= self.now() {
                self.interrupted(
                    key,
                    receipt,
                    "Momo restarted before the queue confirmed this open",
                    true,
                )
                .await;
            }
        }
        if self.host.port().is_closed() {
            return;
        }
        let mut book = ledger.relock();
        for (key, _) in lost {
            book.pending.remove(&key);
        }
        book.save();
    }

    async fn interrupted(&self, key: &str, receipt: &Receipt, reason: &str, restart: bool) {
        // A tab id can already belong to somebody else. Follow the original
        // session across tabs before considering the bot's current home.
        let state = self.host.state();
        let valid = |s: &String| {
            !s.is_empty()
                && state.deleted_at_path(s, None).is_none()
                && !crate::sessions::deleted::has(s, None)
        };
        let original = receipt.session.as_ref().filter(|s| valid(s));
        let held = original.is_some_and(|s| {
            state
                .tabs
                .iter()
                .any(|tab| tab.device.is_none() && tab.session_path.as_ref() == Some(s))
        });
        let session = match &receipt.bot {
            Some(id) if !held => self
                .bots()
                .find(id)
                .filter(|bot| bot.id == *id)
                .and_then(|bot| {
                    bot.home
                        .as_ref()
                        .filter(|s| valid(s))
                        .or_else(|| original.filter(|s| bot.has_session(s)))
                        .cloned()
                }),
            _ => original.cloned(),
        };
        let Some(session) =
            session.or_else(|| receipt.origin.as_ref().map(|o| format!("group:{}", o.bot)))
        else {
            eprintln!("[host-queue] {key}: {reason}, no saved recipient");
            return;
        };
        let label = if let Some(id) = &receipt.item {
            let store = self.items();
            let Some(item) = store
                .get(id)
                .filter(|i| Some(&i.bot) == receipt.bot.as_ref())
            else {
                return;
            };
            if restart
                && (!item.is_open()
                    || (!receipt.follow_up && item.work.as_ref().is_some_and(|w| !w.released)))
            {
                return;
            }
            let kind = if receipt.follow_up {
                " (review or one-off check)"
            } else {
                ""
            };
            format!(" for #{}{kind}", item.number)
        } else {
            String::new()
        };
        let text = format!(
            "Queued open{label} stopped because {reason}. Check the current work and retry with momo_session_open if still needed."
        );
        let mut mail = Mail::new(key, "momo", "Momo", "", MailKind::Note, &text, self.now());
        mail.group_origin = receipt.origin.clone();
        self.mail_session(&session, mail, receipt.bot.is_some())
            .await;
    }

    async fn start_queued(self, queued: Queued, slot: Slot) {
        let ledger = journal(&self);
        self.try_queued(&queued, slot).await;
        if !self.host.port().is_closed() {
            {
                let mut book = ledger.relock();
                book.pending.remove(&queued.ticket);
                book.save();
            }
            if queued.receipt.item.is_some() {
                self.items_v2_changed(true, true);
            }
            self.schedule_bots_tick();
        }
    }

    /// Refresh after the wait. Direct opens have no plan lease, so check
    /// their turn scope and worker assignment here too.
    async fn queued_caller(
        &self,
        queued: &Queued,
    ) -> Result<(ControlTab, Vec<ControlTab>), &'static str> {
        let state = self
            .host
            .fresh()
            .await
            .map_err(|_| "the caller's permission could not be verified")?;
        let tabs = state.tabs(&queued.caller_tab).unwrap_or_default();
        let caller = tabs
            .iter()
            .find(|tab| tab.tab_id == queued.caller_tab)
            .ok_or("the caller tab is gone")?;
        if caller.session_path != queued.receipt.session || caller.device != queued.caller_device {
            return Err("the caller session changed");
        }
        // Ordinary opens also work with management off. Invalidate an
        // admission if management was withdrawn while the request waited.
        if !state.enabled
            || (queued.could_manage && !state.manage_enabled)
            || caller.viewing
            || caller.session_moved
            || caller.lane_tab != queued.caller_lane
            || self.worker_revoked(caller)
            || self
                .scope_refusal(caller, Tool::Open, &serde_json::Value::Null)
                .is_some()
            || queued
                .plan
                .as_ref()
                .is_some_and(|plan| plan.check(self).is_err())
            || queued
                .assignment
                .as_ref()
                .is_some_and(|(id, generation)| !self.holds_item(caller, id, *generation))
        {
            return Err("the caller's permission is no longer valid");
        }
        if let Some(bot) = &queued.receipt.bot
            && (self
                .bots()
                .of_folder(&caller.cwd)
                .is_none_or(|b| b.id != *bot || b.paused || b.moving.is_some())
                || (queued.open.item.is_some() && !self.item_assigner(caller, bot)))
        {
            return Err("the bot chat no longer has permission to open this worker");
        }
        Ok((caller.clone(), tabs))
    }

    async fn try_queued(&self, queued: &Queued, slot: Slot) {
        let (caller, tabs) = match self.queued_caller(queued).await {
            Ok(verified) => verified,
            Err(reason) => {
                drop(slot);
                self.interrupted(&queued.ticket, &queued.receipt, reason, false)
                    .await;
                return;
            }
        };
        let what = what(&queued.open, self);
        let open = self.open_many(&caller, &tabs, vec![(&queued.open, Some(slot))], None);
        let open = async {
            match &queued.plan {
                Some(plan) => ptc::resume_queued(plan, open).await,
                None => open.await,
            }
        };
        let results = match queued.request.clone() {
            Some(request) => ITEM_OPEN_REQUEST.scope(request, open).await,
            None => open.await,
        };
        let wake = queued.receipt.bot.is_some()
            && !results
                .as_ref()
                .is_ok_and(|rows| rows.iter().all(|r| r.error.is_none()));
        let text = match results {
            Ok(mut results) => {
                if let Some(result) = results.first_mut()
                    && let Err(error) =
                        self.link_result(&caller, queued.open.item.as_deref(), result)
                {
                    result
                        .notes
                        .push(format!("item link failed: {}", error.message()));
                }
                Self::open_text(&results)
            }
            Err(error) => format!("Could not open a session: {}", error.message()),
        };
        let fallback = queued.receipt.bot.as_deref().and_then(|id| {
            self.bots()
                .find(id)
                .filter(|b| b.id == id)
                .and_then(|b| b.home.clone())
        });
        let Some(session) = caller
            .session_path
            .as_deref()
            .filter(|path| !path.is_empty())
            .or(fallback.as_deref())
        else {
            eprintln!(
                "[host-queue] {} has no session to tell: {text}",
                caller.tab_id
            );
            return;
        };
        let mut mail = Mail::new(
            &queued.ticket,
            "momo",
            "Momo",
            "",
            MailKind::Note,
            &format!("Your queued open of {what} reached a free worker slot.\n{text}"),
            self.now(),
        );
        mail.instruction = Some(
            "Nothing to do unless it failed: the worker reports back with momo_report.".to_owned(),
        );
        mail.group_origin = queued.receipt.origin.clone();
        self.mail_session(session, mail, wake).await;
    }
}

fn pressure_note(pressure: MemoryPressure) -> &'static str {
    match pressure {
        MemoryPressure::Normal => "",
        MemoryPressure::Warn => " (memory pressure: warn)",
        MemoryPressure::Critical => " (memory pressure: critical)",
    }
}

/// Starts the one drain task when none runs.
fn ensure_draining(queue: &mut HostQueue<Queued>) {
    if queue.draining {
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    queue.draining = true;
    runtime.spawn(drain());
}

/// What waits starts as the budget lets it: queued opens first, fairly, then held wakes, at most one per free slot
/// at a time. Ends when nothing waits.
async fn drain() {
    loop {
        let (opens, wakes) = {
            let mut queue = QUEUE.relock();
            // Serialize the snapshot with immediate admissions taking the last slot.
            let base = host_budget();
            let mut opens = Vec::new();
            let mut admitted = 0usize;
            while let Some(next) = queue.pop_with(|queued| {
                let mut budget = budget_with_override(base, queued.control.tuning.worker_budget);
                budget.active = budget.active.saturating_add(admitted);
                budget
            }) {
                opens.push(next);
                admitted += 1;
            }
            let mut wakes = Vec::new();
            if queue.waiting() == 0 {
                let mut wake_count = 0usize;
                while let Some(front_session) = queue.wake_turn.front() {
                    let Some(wake) = queue.wakes.get(front_session) else {
                        queue.wake_turn.pop_front();
                        continue;
                    };
                    let mut budget = budget_with_override(base, wake.control.tuning.worker_budget);
                    budget.active = budget.active.saturating_add(admitted + wake_count);
                    if budget.pressure != MemoryPressure::Normal || budget.free() == 0 {
                        break;
                    }
                    if let Some(wake) = queue.pop_wake() {
                        wakes.push(wake);
                        wake_count += 1;
                    }
                }
            }
            if opens.is_empty()
                && wakes.is_empty()
                && queue.waiting() == 0
                && queue.wakes.is_empty()
            {
                queue.draining = false;
                return;
            }
            (
                opens
                    .into_iter()
                    .map(|q| (q, take_slot()))
                    .collect::<Vec<_>>(),
                wakes,
            )
        };
        for (queued, slot) in opens {
            let control = queued.control.clone();
            tokio::spawn(control.start_queued(queued, slot));
        }
        for wake in wakes {
            tokio::spawn(async move {
                let budget = wake.control.host_budget();
                wake.control
                    .mail_ready(&wake.session, &wake.items, &budget)
                    .await;
            });
        }
        let _ = tokio::time::timeout(RECHECK, KICK.notified()).await;
    }
}

static HOST_LINE: Mutex<Option<(Instant, String)>> = Mutex::new(None);

/// `Host: active workers X/Y (all bots) · RAM normal (free/total GB) · heavy slots A/B`, the line a bot's context and
/// turn digest carry (`bot_context`), as `refresh_host_line` last read it. Takes no lock but its own: `bot_context`
/// runs under the items lock.
pub fn host_line() -> String {
    HOST_LINE
        .relock()
        .as_ref()
        .map(|(_, line)| line.clone())
        .unwrap_or_default()
}

/// Reads the host line again when it is older than `HOST_LINE_TTL` (the heavy pool's status reads files and disks).
/// Called with no lock held, before a bot pass hands out contexts.
pub fn refresh_host_line() {
    if HOST_LINE
        .relock()
        .as_ref()
        .is_some_and(|(at, _)| at.elapsed() < HOST_LINE_TTL)
    {
        return;
    }
    let budget = host_budget();
    let (held, size) = momo_checks::heavy::Pool::machine(&|key| std::env::var(key).ok())
        .map(|pool| {
            let status = pool.status();
            let held = status
                .slots
                .iter()
                .filter(|slot| slot.held || slot.owner.is_some())
                .count();
            (held, status.size)
        })
        .unwrap_or((0, 0));
    let queued = QUEUE.relock().waiting();
    let line = render_host_line(&budget, queued, held, size);
    *HOST_LINE.relock() = Some((Instant::now(), line));
}

fn render_host_line(budget: &HostWorkerBudget, queued: usize, held: usize, size: usize) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let pressure = match budget.pressure {
        MemoryPressure::Normal => "normal",
        MemoryPressure::Warn => "warn",
        MemoryPressure::Critical => "critical",
    };
    format!(
        "active workers {}/{} (all bots){} · RAM {pressure} ({:.0}/{:.0} GB free) · heavy slots {held}/{size}",
        budget.active,
        budget.code,
        if queued > 0 {
            format!(", {queued} queued")
        } else {
            String::new()
        },
        budget.available_bytes as f64 / GB,
        budget.total_bytes as f64 / GB,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn budget(active: usize, code: usize, light: usize) -> HostWorkerBudget {
        HostWorkerBudget {
            active,
            code,
            light,
            pressure: MemoryPressure::Normal,
            available_bytes: 8 << 30,
            total_bytes: 16 << 30,
        }
    }

    struct Open(&'static str, WorkerKind);

    impl Waiting for Open {
        fn priority(&self) -> bool {
            self.0.starts_with("review")
        }
        fn kind(&self) -> WorkerKind {
            self.1
        }
        fn item(&self) -> Option<&str> {
            Some(self.0)
        }
    }

    #[test]
    fn ram_relief_passes_a_blocked_build_in_the_same_lane() {
        use crate::agentctl::service::desktop::args::parse;
        use serde_json::json;

        let folder = tempfile::tempdir().unwrap();
        let request = |args: serde_json::Value| {
            let reply = parse(&json!({"tool": "momo_session_open", "args": args}));
            assert_eq!(reply["ok"], true, "{reply}");
            reply["args"].clone()
        };
        let cleanup: OpenOne = serde_json::from_value(request(json!({
            "item": "441", "folder": folder.path(), "worktree": false, "memory_relief": true
        })))
        .unwrap();
        let batch = request(json!({"sessions": [{
            "item": "443", "folder": folder.path(), "throwaway": true, "memory_relief": true,
            "device": "local"
        }]}));
        let inspection: OpenOne = serde_json::from_value(batch["sessions"][0].clone()).unwrap();
        let mut queue = HostQueue::default();
        let build = OpenOne {
            memory_relief: None,
            ..cleanup.clone()
        };
        queue.push("bot", Open("build", worker_kind(&build)));
        queue.push("bot", Open("cleanup", worker_kind(&cleanup)));
        let full = HostWorkerBudget::compute(
            momo_checks::heavy::BudgetSnapshot {
                jobs: 1,
                critical: true,
                warning: true,
                available_bytes: 11 << 30,
                total_bytes: 63 << 30,
            },
            8,
            1,
        );
        assert_eq!((full.active, full.code, full.free()), (1, 1, 0));
        queue.push("bot", Open("inspect", worker_kind(&inspection)));
        assert!(
            queue
                .pop(&HostWorkerBudget {
                    available_bytes: 9 << 30,
                    ..full
                })
                .is_none()
        );
        assert!(!full.admits_worker(WorkerKind::Light));
        assert_eq!(queue.pop(&full).map(|q| q.0), Some("cleanup"));
        // Both the same drain pass and a new pressure snapshot count the extra worker.
        assert!(queue.pop(&HostWorkerBudget { active: 2, ..full }).is_none());
        assert!(
            queue
                .pop(&HostWorkerBudget {
                    active: 2,
                    code: 2,
                    light: 3,
                    pressure: MemoryPressure::Warn,
                    ..full
                })
                .is_none()
        );
        assert_eq!(queue.pop(&full).map(|q| q.0), Some("inspect"));
        assert_eq!(
            worker_kind(&OpenOne {
                reopen: Some("saved".into()),
                ..cleanup.clone()
            }),
            WorkerKind::Code
        );
        std::fs::create_dir(folder.path().join(".git")).unwrap();
        assert_eq!(worker_kind(&cleanup), WorkerKind::Code);
        assert_eq!(worker_kind(&inspection), WorkerKind::Code);
        assert!(queue.pop(&full).is_none());
        assert_eq!(queue.pop(&budget(0, 1, 1)).map(|q| q.0), Some("build"));
    }

    #[test]
    fn the_queue_takes_bots_in_turn_and_lets_a_light_open_pass_a_coding_one_that_does_not_fit() {
        let mut queue = HostQueue::default();
        for (lane, open) in [
            ("a", "a1"),
            ("a", "a2"),
            ("a", "a3"),
            ("b", "b1"),
            ("c", "c1"),
        ] {
            queue.push(lane, Open(open, WorkerKind::Code));
        }
        assert_eq!(queue.position("a", "a3"), Some(3));
        let room = budget(0, 9, 12);
        let order: Vec<&str> = std::iter::from_fn(|| queue.pop(&room).map(|open| open.0)).collect();
        // One busy bot never starves the others: a, b, c, then the rest of a.
        assert_eq!(order, ["a1", "b1", "c1", "a2", "a3"]);
        assert_eq!(queue.waiting(), 0);

        queue.push("a", Open("code", WorkerKind::Code));
        queue.push("b", Open("light", WorkerKind::Light));
        // Coding slots full, light room left: the light open goes, the coding one keeps its place.
        let full = budget(4, 4, 6);
        assert_eq!(queue.pop(&full).map(|open| open.0), Some("light"));
        assert!(queue.pop(&full).is_none());
        assert_eq!(queue.pop(&budget(3, 4, 6)).map(|open| open.0), Some("code"));
    }

    #[test]
    fn reviews_go_first_but_keep_ordinary_workers_and_other_bots_moving() {
        let mut queue = HostQueue::default();
        let room = budget(0, 2, 3);
        for (lane, name) in [
            ("a", "a1"),
            ("b", "b1"),
            ("b", "review1"),
            ("b", "review2"),
            ("c", "review3"),
            ("b", "review4"),
        ] {
            queue.push(lane, Open(name, WorkerKind::Code));
        }
        let order: Vec<_> = std::iter::from_fn(|| queue.pop(&room).map(|q| q.0)).collect();
        assert_eq!(
            order,
            ["review1", "a1", "review3", "b1", "review2", "review4"]
        );
    }

    #[test]
    fn slot_counts_include_light_workers_above_the_code_budget() {
        let snap = momo_checks::heavy::BudgetSnapshot {
            jobs: 1,
            available_bytes: 2 << 30,
            total_bytes: 8 << 30,
            warning: true,
            critical: false,
        };
        let first = HostWorkerBudget::compute(snap, 1, 1);
        assert!(first.admits_worker(WorkerKind::Light));
        let full = HostWorkerBudget::compute(snap, 1, 2);
        assert!(render_host_line(&full, 1, 0, 1).contains("2/1"));
        assert_eq!(
            slots_text(&full),
            "2/1 worker slots in use on this computer (all bots), 0 free"
        );
    }

    #[test]
    fn the_host_line_names_workers_pressure_ram_and_heavy_slots() {
        assert_eq!(
            render_host_line(&budget(3, 6, 9), 2, 1, 4),
            "active workers 3/6 (all bots), 2 queued · RAM normal (8/16 GB free) · heavy slots 1/4"
        );
    }

    #[test]
    fn worker_budget_override_replaces_capacity_and_pressure_while_preserving_active() {
        let pressed = HostWorkerBudget {
            active: 2,
            code: 2,
            light: 2,
            pressure: MemoryPressure::Critical,
            available_bytes: 1 << 30,
            total_bytes: 16 << 30,
        };
        assert_eq!(budget_with_override(pressed, None), pressed);
        let overridden = budget_with_override(pressed, Some(10));
        assert_eq!(overridden.active, 2);
        assert_eq!(overridden.code, 10);
        assert_eq!(overridden.light, 15);
        assert_eq!(overridden.pressure, MemoryPressure::Normal);
        assert!(overridden.admits(false));
    }
}
