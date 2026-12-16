//! The host's worker budget at work: `momo_session_open` past the budget waits in one queue for the whole computer,
//! taken round robin across bots (each bot, or each chat that is no bot's, is one lane), and starts by itself when a
//! worker finishes or memory pressure eases; `after` successors whose predecessor finished wake their bot in one mail
//! per bot, held while the host has no slot free. The budget itself is `resources::HostWorkerBudget`.

use crate::relock::Relock;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use momo_checks::heavy::MemoryPressure;

use crate::agentctl::journal::items::OpenRequest;
use crate::agentctl::resources::HostWorkerBudget;
use crate::agentctl::rules::mail::{Mail, MailKind};
use crate::agentctl::service::js::one_line;
use crate::agentctl::service::ptc::{self, VerifiedCaller};
use crate::agentctl::service::types::{ControlTab, OpenOne};
use crate::agentctl::service::{AgentControl, ITEM_OPEN_REQUEST};

/// How often a waiting queue looks at the host again when nothing woke it sooner (a worker settling wakes it at once).
const RECHECK: Duration = Duration::from_secs(3);
/// How long the host line of a bot's context is reused: the heavy pool's status reads files and the disks.
const HOST_LINE_TTL: Duration = Duration::from_secs(5);

/// Opens admitted past the budget check that are not a tab yet: counted as running so two opens at once never both
/// take the last slot.
static INFLIGHT: AtomicUsize = AtomicUsize::new(0);
static QUEUE: LazyLock<Mutex<HostQueue<Queued>>> = LazyLock::new(Default::default);
static KICK: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);

/// A place taken in the budget until the open it admitted made its tab (or failed).
pub(in crate::agentctl::service) struct Slot(());

impl Drop for Slot {
    fn drop(&mut self) {
        INFLIGHT.fetch_sub(1, Ordering::AcqRel);
        KICK.notify_one();
    }
}

fn take_slot() -> Slot {
    INFLIGHT.fetch_add(1, Ordering::AcqRel);
    Slot(())
}

pub fn inflight() -> usize {
    INFLIGHT.load(Ordering::Acquire)
}

/// Something settled (a worker reported, closed, or an open finished): the queue looks at the host now.
pub fn kick() {
    KICK.notify_one();
}

struct Queued {
    control: AgentControl,
    caller_tab: String,
    /// A fresh queue task loses task locals. It must not inherit a replacement chat's authority.
    plan: Option<VerifiedCaller>,
    /// Which call asked for the item, and whether it was sent again: a task local too, and what keeps a lost answer's
    /// retry from opening a second session.
    request: Option<(OpenRequest, bool)>,
    open: OpenOne,
    light: bool,
}

/// Successors ready to start, held for their bot's chat until the host has room.
struct HeldWake {
    control: AgentControl,
    session: String,
    items: Vec<String>,
}

/// What waits in a lane: whether it is a light worker, and the item it works on.
trait Waiting {
    fn light(&self) -> bool;
    fn item(&self) -> Option<&str>;
}

impl Waiting for Queued {
    fn light(&self) -> bool {
        self.light
    }
    fn item(&self) -> Option<&str> {
        self.open.item.as_deref()
    }
}

struct HostQueue<Q> {
    lanes: BTreeMap<String, VecDeque<Q>>,
    /// Lanes in their turn order: the next open comes from the front one, which then goes to the back.
    turn: VecDeque<String>,
    wakes: BTreeMap<String, HeldWake>,
    wake_turn: VecDeque<String>,
    draining: bool,
}

impl<Q> Default for HostQueue<Q> {
    fn default() -> Self {
        Self {
            lanes: BTreeMap::new(),
            turn: VecDeque::new(),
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
        if !self.turn.iter().any(|held| held == lane) {
            self.turn.push_back(lane.to_owned());
        }
        self.lanes
            .entry(lane.to_owned())
            .or_default()
            .push_back(queued);
        self.waiting()
    }

    /// The next open the budget admits, fairly: lanes in turn, each lane's oldest first; a lane whose oldest does not
    /// fit (a coding worker while only light room is left) lets the next lane's go.
    #[cfg(test)]
    fn pop(&mut self, budget: &HostWorkerBudget) -> Option<Q> {
        self.pop_with(|_| *budget)
    }

    fn pop_with(&mut self, mut budget_of: impl FnMut(&Q) -> HostWorkerBudget) -> Option<Q> {
        for _ in 0..self.turn.len() {
            let lane = self.turn.pop_front()?;
            let Some(queue) = self.lanes.get_mut(&lane) else {
                continue;
            };
            if queue
                .front()
                .is_some_and(|next| budget_of(next).admits(next.light()))
            {
                let next = queue.pop_front();
                if queue.is_empty() {
                    self.lanes.remove(&lane);
                } else {
                    self.turn.push_back(lane);
                }
                return next;
            }
            self.turn.push_back(lane);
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
    let mut guard = QUEUE.relock();
    let queue = &mut *guard;
    for items in queue.lanes.values_mut() {
        items.retain(|queued| !std::sync::Arc::ptr_eq(&queued.control.0, &control.0));
    }
    queue.lanes.retain(|_, items| !items.is_empty());
    queue.turn.retain(|lane| queue.lanes.contains_key(lane));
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

/// Whether a session counts as a light worker: a throwaway question that makes no worktree and works no item.
pub(in crate::agentctl::service) fn light(open: &OpenOne) -> bool {
    open.throwaway == Some(true) && open.item.is_none() && open.worktree.is_none()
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
        budget.active.min(budget.code),
        budget.code,
        budget.free()
    )
}

/// The decision for each session of one open: a slot to start it now, or the line its queued result says.
pub(in crate::agentctl::service) enum Admission {
    /// Starts now, holding its slot (none for a paired host's) until the open made its tab.
    Now {
        _slot: Option<Slot>,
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
        let lane = self
            .bot_of_folder(&caller.cwd)
            .filter(|_| caller.device.is_none())
            .map_or_else(|| format!("tab:{}", caller.tab_id), |bot| bot.id);
        // Read before the queue is locked: the items lock is taken under others' (`bot_context`), never under it.
        let labels: Vec<String> = opens.iter().map(|open| what(open, self)).collect();
        let mut queue = QUEUE.relock();
        let mut queued_any = false;
        let admissions = opens
            .iter()
            .zip(labels)
            .map(|(open, label)| {
                if open.device.is_some() {
                    return Admission::Now { _slot: None };
                }
                if let Some(item) = open.item.as_deref()
                    && let Some(at) = queue.position(&lane, item)
                {
                    return Admission::Queued(format!(
                        "{label} is already queued ({at} in its bot's line): Momo starts it when a worker slot frees."
                    ));
                }
                let budget = self.host_budget();
                let light = light(open);
                if queue.waiting() == 0 && budget.admits(light) {
                    return Admission::Now {
                        _slot: Some(take_slot()),
                    };
                }
                let waiting = queue.push(
                    &lane,
                    Queued {
                        control: self.clone(),
                        caller_tab: caller.tab_id.clone(),
                        plan: ptc::queued_caller(),
                        request: ITEM_OPEN_REQUEST.try_with(Clone::clone).ok(),
                        open: open.clone(),
                        light,
                    },
                );
                queued_any = true;
                Admission::Queued(format!(
                    "Queued {label}: {}{}; {waiting} open{} wait{} in the host queue (round robin across bots). Momo starts it by itself when a slot frees and mails you how it opened; do not open it again.",
                    slots_text(&budget),
                    pressure_note(budget.pressure),
                    if waiting == 1 { "" } else { "s" },
                    if waiting == 1 { "s" } else { "" },
                ))
            })
            .collect();
        if queued_any {
            ensure_draining(&mut queue);
        }
        admissions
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
        // Its id is each item with its predecessor (`item-ready-<item>-<after>`), so a repeat of the same wake is one mail.
        let lines: Vec<(String, String)> = {
            let store = self.items();
            items
                .iter()
                .filter_map(|id| {
                    let item = store.get(id)?;
                    let idle = item.is_open()
                        && item.work.as_ref().is_none_or(|work| work.released)
                        && crate::agentctl::service::work::waits_for(&store, item).is_none();
                    let after = item.after.as_deref().and_then(|first| store.get(first));
                    idle.then(|| {
                        (
                            match after {
                                Some(first) => format!("{}-{}", item.id, first.id),
                                None => item.id.clone(),
                            },
                            match after {
                                Some(first) => format!(
                                    "- #{} “{}” (after #{} “{}”, done)",
                                    item.number, item.title, first.number, first.title
                                ),
                                None => format!("- #{} “{}”", item.number, item.title),
                            },
                        )
                    })
                })
                .collect()
        };
        if lines.is_empty() {
            return;
        }
        let mut ids: Vec<&str> = lines.iter().map(|(id, _)| id.as_str()).collect();
        ids.sort_unstable();
        let text = format!(
            "{} can start now:\n{}\nHost: {}.",
            if lines.len() == 1 { "An item" } else { "Items" },
            lines
                .iter()
                .map(|(_, line)| line.as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            slots_text(budget)
        );
        let mut mail = Mail::new(
            &format!("item-ready-{}", ids.join("-")),
            "momo",
            "Momo",
            "",
            MailKind::Note,
            &text,
            self.now(),
        );
        mail.instruction = Some(
            "Start them now if nothing else holds them: one momo_session_open with an entry per item in sessions. What does not fit the host's free slots is queued and starts by itself.".to_owned(),
        );
        self.mail_session(session, mail, true).await;
    }

    /// A queued open whose turn came: opened as `momo_session_open` would have, and its result mailed to the chat that
    /// asked. A chat that is gone has nobody to start it for.
    async fn start_queued(self, queued: Queued, slot: Slot) {
        let Some(tabs) = self.host.state().tabs(&queued.caller_tab) else {
            return;
        };
        let Some(caller) = tabs
            .iter()
            .find(|tab| tab.tab_id == queued.caller_tab)
            .cloned()
        else {
            return;
        };
        if queued
            .plan
            .as_ref()
            .is_some_and(|plan| plan.check(&self).is_err())
        {
            return;
        }
        let what = what(&queued.open, &self);
        let open = self.open_many(
            &caller,
            &tabs,
            std::slice::from_ref(&queued.open),
            None,
            None,
        );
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
        drop(slot);
        let text = match results {
            Ok(mut results) => {
                if let Some(result) = results.first_mut()
                    && let Err(error) =
                        self.link_result(&caller, queued.open.item.as_deref(), result)
                {
                    eprintln!("[host-queue] item link failed: {}", error.message());
                }
                Self::open_text(&results)
            }
            Err(error) => format!("Could not open a session: {}", error.message()),
        };
        let Some(session) = caller
            .session_path
            .as_deref()
            .filter(|path| !path.is_empty())
        else {
            eprintln!(
                "[host-queue] {} has no session to tell: {text}",
                caller.tab_id
            );
            return;
        };
        let mut mail = Mail::new(
            &format!("queued-open-{}-{}", caller.tab_id, self.now()),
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
        self.mail_session(session, mail, false).await;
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
        let base = host_budget();
        let (opens, wakes) = {
            let mut queue = QUEUE.relock();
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

    struct Open(&'static str, bool);

    impl Waiting for Open {
        fn light(&self) -> bool {
            self.1
        }
        fn item(&self) -> Option<&str> {
            Some(self.0)
        }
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
            queue.push(lane, Open(open, false));
        }
        assert_eq!(queue.position("a", "a3"), Some(3));
        let room = budget(0, 9, 12);
        let order: Vec<&str> = std::iter::from_fn(|| queue.pop(&room).map(|open| open.0)).collect();
        // One busy bot never starves the others: a, b, c, then the rest of a.
        assert_eq!(order, ["a1", "b1", "c1", "a2", "a3"]);
        assert_eq!(queue.waiting(), 0);

        queue.push("a", Open("code", false));
        queue.push("b", Open("light", true));
        // Coding slots full, light room left: the light open goes, the coding one keeps its place.
        let full = budget(4, 4, 6);
        assert_eq!(queue.pop(&full).map(|open| open.0), Some("light"));
        assert!(queue.pop(&full).is_none());
        assert_eq!(queue.pop(&budget(3, 4, 6)).map(|open| open.0), Some("code"));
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
