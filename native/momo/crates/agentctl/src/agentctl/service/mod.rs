//! The agent-control service (`momo_*` tools; was `src/main/agent-control/service.ts`, class `AgentControl`): batch
//! H3/H4a, the skeleton (9h). Built, not yet called: the TypeScript service still answers until the cutover.
//!
//! Layout:
//! - `mod`: `AgentControl`, its shared state, the wire (`agentControl.open|call|close`) and the call pipeline (`run`,
//!   `outcome`, `reconcile`, `dispatch`).
//! - `host`: the seam to main (`HostState` snapshot, asks and tells over one `Port`); `tuning`: every wait.
//! - `resolve`: how a name finds a session (`find`, `fate_of`, `stored_session`, `resolve_any`, `open`, devices and
//!   links); `state`: a session's state line, pickup, names; `schedules`: the `ScheduleSource` over main's two asks.
//! - `sessions`, `messages`, `work`: the tool bodies, one file per family worker (each file's header lists the
//!   TypeScript methods it owns; every body answers `not_ported` until that worker ports it).
//! - `text`, `wrap`, `js`, `types`, `fail`, `util`: the pure functions of `service.ts`, the shapes of the seam, the
//!   failures a call can end in and small tools.
//!
//! How a call is told apart from the TypeScript: it is a `Result<_, Fail>` (a `ToolError` is `Fail::Tool`), a
//! `ControlTab` is an owned value (`tabs` is the caller's snapshot of them, renamed titles included), the recorded
//! call scope is the task-local `CALL_KEY`, and a `Promise.all` is `util::join::all` on the calling task (never
//! `tokio::spawn`, which would drop the scope).

pub mod a2ui;
pub mod attach;
#[path = "work/continuation.rs"]
mod continuation;
pub mod desktop;
pub mod fail;
mod gui_tools;
pub mod home_repo;
pub mod host;
pub mod js;
pub mod messages;
pub mod pace;
pub mod paired_artifacts;
pub mod paired_item;
mod ptc;
mod recall;
pub mod resolve;
pub mod route;
pub mod schedules;
pub mod sessions;
pub mod state;
pub mod text;
pub mod tuning;
pub mod turn_scope;
pub mod types;
pub mod util;
pub mod work;
pub mod wrap;

#[cfg(test)]
mod tests;

use crate::relock::{Relock, RelockRw};
use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, RwLock};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use self::fail::{Fail, R, fail, outcome_of};
pub use self::gui_tools::{available_gui_tools, gui_host, run_caller_gui_tool};
use self::host::{Caps, Deadline, Host, HostState};
use self::text::{call_intent, mutates, saved_id_of_path, stored_title};
use self::tuning::Tuning;
use self::types::{
    AgentMessage, ControlTab, CostSplit, HostBotCall, ReleasedSession, StoredSession, Target, Tool,
    ToolOutcome,
};
use self::util::{Flight, OrderedMap};
use crate::agentctl::journal::attachments::AttachmentStore;
use crate::agentctl::journal::bots::{BotRecord, Bots};
use crate::agentctl::journal::call_journal::{CallBegin, CallJournal, CallRecord, CallResult};
use crate::agentctl::journal::connector_replies::ReplyReceipts as ConnectorReplies;
use crate::agentctl::journal::items::{Items, Revocations};
use crate::agentctl::journal::mail_outbox::MailOutbox;
use crate::agentctl::journal::pending_cleanups::PendingCleanups;
use crate::agentctl::journal::rooms::Rooms;
use crate::agentctl::journal::send_outbox::SendOutbox;
use crate::agentctl::journal::session_fates::{FatedSession, SessionFates, fate_by};
use crate::agentctl::journal::{Clock, system_clock};
use crate::agentctl::rules::mail::{
    Deliver, DeliveryFailure, Mail, Mailbox, delivery_for, mail_details, mail_text,
};
use crate::agentctl::trace::{Decision, DecisionTrace, Record};
use crate::ports::Port;
use crate::server::{Call, Fault, Registry, Reply};

tokio::task_local! {
    /// The recorded call a piece of work belongs to (`#callScope`): an open notes each tab it makes under this key.
    static CALL_KEY: String;
}

tokio::task_local! {
    static ITEM_OPEN_REQUEST: (crate::agentctl::journal::items::OpenRequest, bool);
}

tokio::task_local! {
    static ITEM_MAIL_RESENT: bool;
}

/// The key of the recorded call the running work belongs to, if any.
pub fn call_key() -> Option<String> {
    CALL_KEY.try_with(Clone::clone).ok()
}

/// A session's last read cost and split, which stand while its omp cannot answer.
#[derive(Clone, Debug)]
pub struct Spend {
    pub cost: f64,
    pub split: Option<CostSplit>,
}

/// A shared result of one background piece of work (a `Promise` kept in a map).
pub type Shared<T> = Flight<Result<T, Fail>>;

/// Everything the TypeScript class held in fields, but the journals (their own fields of `Inner`). One lock: take it,
/// read or change, drop it, never across an `await`.
/// A child's finishing report its opener could not act on yet: the child's turn still ran when it was sent, or the
/// opener's `momo_merge` was refused because it did (#447). The child's real idle wakes the opener once more.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettleOwed {
    /// The opener told.
    pub opener: String,
    /// The dispatch the report answered.
    pub dispatch: Option<String>,
    /// The opener's last ended turn (`lastRun.id`) when the report was sent: an opener that has ended a turn since
    /// read the report and rested.
    pub opener_run: Option<u64>,
    /// The opener tried to collect it (a `momo_merge`) and was refused while the child worked.
    pub refused: bool,
}

pub(super) const CLOSED_OPENERS_KEPT: usize = 1000;
pub(super) const CLOSED_TURNS_KEPT: usize = 128;

impl ControlTab {
    // Core recovery restores liveId and liveOpener together. The pool then knows
    // the parent, but the new control service has no in-memory delivery history.
    fn recovered_live_worker(&self) -> bool {
        self.agent_worker
            && self.status == types::TabStatus::Ready
            && self.former_ids.first() == Some(&self.tab_id)
            && self.close_turn.as_ref().is_some_and(|turn| turn.turn == 0)
    }

    // Compare only local file spellings. Never resolve links or probe paths
    // while checking the queue, and keep native conversation ids opaque.
    fn report_opener(&self, parent: &ControlTab) -> bool {
        let (Some(saved), Some(current)) = (
            self.opened_by_session.as_deref(),
            parent.session_path.as_deref(),
        ) else {
            return false;
        };
        // Core initializes the session generation to the entry sequence and
        // advances it when the tab leaves the conversation, even if it returns
        // to the same file. A later sweep must not re-pin the old delivery.
        if [self, parent].iter().any(|tab| {
            tab.session_moved
                || matches!((&tab.close_turn, tab.session_generation),
                (Some(turn), Some(generation)) if turn.entry != generation)
        }) {
            return false;
        }
        if saved == current {
            return !saved.is_empty();
        }
        if !saved.ends_with(".jsonl") || !current.ends_with(".jsonl") {
            return false;
        }
        let path = std::path::Path::new(saved);
        (path.is_absolute() && path == std::path::Path::new(current))
            || host::windows_session_path(saved)
                .is_some_and(|a| host::windows_session_path(current).as_ref() == Some(&a))
    }
}

// A verified report from before the relaunch. This is only a settlement
// receipt: it must not re-post mail or authorize collection or deletion.
struct RestoredReport {
    worker: host::SessionPin,
    opener: host::SessionPin,
    turn: Option<crate::close_turn::AutoCloseTurn>,
}

#[derive(Default)]
pub struct Mem {
    restored_reports: HashMap<String, RestoredReport>,
    ptc_sessions: HashMap<String, ptc::Entry>,
    ptc_running: HashSet<String>,
    pub role_slots: HashMap<(Option<String>, String), u32>,
    /// Tabs each calling tab opened, for the "opened by you" marks (`#opened`).
    pub opened: HashMap<String, Vec<String>>,
    /// Views a calling tab's current call joined to reach a session held elsewhere, closed when it ends.
    pub joined: HashMap<String, Vec<String>>,
    /// Tabs whose stop or close is in flight (`#closing`).
    pub closing: work::Closing,
    /// Children whose review item the person settled (`#reviewed`).
    pub reviewed: HashMap<String, Option<crate::close_turn::AutoCloseTurn>>,
    /// Files a child's last merge conflicted in, until it merges (`#conflicts`).
    pub conflicts: HashMap<String, Vec<String>>,
    /// Opened sessions whose answer the opener read since they last ran (`#collected`).
    pub collected: HashSet<String>,
    /// Callers whose `autoClose` pass is in flight (`#sweeping`).
    pub sweeping: HashSet<String>,
    /// A `retire_stored_workers` pass is in flight, and whether another was asked for meanwhile.
    pub retiring_stored: (bool, bool),
    /// Next periodic archive scan. Item completion and tab release bypass this delay.
    pub archive_after: f64,
    /// A sweep's `retire_unparented` pass is in flight: the next sweep's skips it.
    pub retiring_unparented: bool,
    /// Finished items' worker sessions (`device`, session) a stored pass or an orphan's retirement judged, and when
    /// (epoch ms) to judge each again: never for one deleted, hidden or typed into; later for one an unlanded worktree,
    /// an unread transcript or a list that did not show it kept (`work/retire.rs`).
    pub stored_judged: HashMap<(Option<String>, String), f64>,
    /// Checkouts of finished items' workers that stay, by path: the turn their worker had ended when their build output
    /// was asked for, and when (epoch ms) to ask again after that turn: never once it went (`work/retire.rs`
    /// `reclaim_checkout`).
    pub reclaim_after: HashMap<String, (Option<crate::close_turn::AutoCloseTurn>, f64)>,
    /// Per child tab, the dispatch and ended turn whose `done` report or fallback wakeup main sent for it
    /// (`#autoDoneFor`): `dN#turn`.
    pub auto_done_for: HashMap<String, String>,
    /// Openers due a pass after the current sweep.
    finish_resweep: HashSet<String>,
    /// Per child tab, a `done`/`review` report it sent its opener while its turn still ran (or a `momo_merge` the
    /// opener was refused while it worked): the opener is woken once more when that turn really ends (#447).
    pub settle_owed: HashMap<String, SettleOwed>,
    /// Per child tab, the turn (`lastRun.id`) it had last ended when its opener handed it its current dispatch: that
    /// ending belongs to an earlier dispatch, and is never told as this one's.
    pub dispatch_turn: HashMap<String, u64>,
    /// Saved sessions the last stored lists showed, by stock id (`#stored`).
    pub stored: OrderedMap<StoredSession>,
    /// Tabs eligible for auto-close without a verdict (`throwaway: true`); this launch only (`#throwaway`).
    pub throwaway: HashSet<String>,
    /// The tab that opened each session closed this launch, by `device\npath` (`#closedOpeners`): the newest
    /// `CLOSED_OPENERS_KEPT`. `fates` answers for an older one.
    pub closed_openers: OrderedMap<String>,
    /// App actions each caller has running (`#appRuns`).
    pub app_runs: HashMap<String, usize>,
    /// The background sessions a caller's running app actions opened on other computers, by computer (`#utilityTabs`).
    pub utility_tabs: HashMap<String, work::UtilityTabs>,
    /// Receipts of `momo_session_send` by `caller|target|request_id` (`#receipts`).
    pub receipts: HashMap<String, String>,
    /// How many messages (a steer, a report, a child's card, a prompt of the person's) reached each session, by tab id
    /// (`#arrivals`): a blocking wait of that session returns when its count grows.
    pub arrivals: HashMap<String, u64>,
    /// How many blocking waits main owns each session is inside right now (`#blocked`).
    pub blocked: HashMap<String, usize>,
    /// Recorded calls still running in this process, by key: the same call made again joins it (`#calling`).
    pub calling: HashMap<String, Flight<ToolOutcome>>,
    pub item_opens: HashMap<String, Flight<()>>,
    /// One local termination attempt per worker generation.
    pub item_stops: HashMap<(String, u64), Flight<()>>,
    /// Sessions (`device\npath`) whose saved name `name_untitled` already looked up (`#namesSought`).
    pub names_sought: HashSet<String>,
    /// Sends with a request id still on their way (`#inflight`).
    pub inflight: HashMap<String, Shared<String>>,
    /// The question cards of each child its opener was already told of (`#cardsTold`).
    pub cards_told: HashMap<String, HashSet<String>>,
    /// The question cards of each tab routed to the bot whose request its run served (`route.rs`), by request id.
    pub routes: HashMap<String, HashMap<String, route::Route>>,
    /// Each session's last read cost and split (`#lastSpend`).
    pub last_spend: HashMap<String, Spend>,
    /// Closed children's last turns (`familyEdits`), by device, session file and close (`#closedTurns`): the newest
    /// `CLOSED_TURNS_KEPT` and those being read, whose edits they hold whole. An older one is read from its file again.
    pub closed_turns: OrderedMap<Shared<Value>>,
    /// What each opened child's opener was told beyond the child's own reports (`rules::child_watch`).
    pub watched: HashMap<String, crate::agentctl::rules::child_watch::ChildWatch>,
    /// Each running tab's last step (its turn's start, a tool call started or ended, a reply written), `Date.now()`
    /// ms, from the pool's activity (`note_step`): how long a running child has shown nothing (`Tell::Stalled`).
    pub stepped_at: HashMap<String, f64>,
    /// Tabs a control tool is closing right now (`close_tab`): their release is no close by the person.
    pub tool_closing: HashSet<String>,
    /// Main tracks v1 subscribers separately from v2 readers.
    legacy_bot_audience: (bool, bool),
    /// A model switch keeps the tab but replaces its adapter. The new lane
    /// needs the bot context even when its contents stayed identical.
    pub bot_sent: HashMap<String, (Option<String>, String)>,
    /// How each bot chat took its last changed bot context (`work/bots.rs` `instruction_adoption`): `applied_live`, or
    /// `pending_next_session` where the conversation keeps the rules it started with.
    pub bot_instructions: HashMap<String, &'static str>,
    /// Bot chats whose bridge has no `agent_control.bot` (an older omp or bridge): logged once each.
    pub bot_unsupported: HashSet<String>,
    /// First-run home chats (`bot_first_run.rs`) by the last finished turn they were asked after (`lastRun.id`); one
    /// absent is asked again at the next bot pass.
    pub bot_first_asked: HashMap<String, Option<u64>>,
    /// Chats (by session file) whose current turn the core holds to a scope (`turn_scope.rs`): a bot's memory upkeep.
    pub turn_scopes: HashMap<String, turn_scope::ScopedTurn>,
    /// Scopes whose run ended, held until their tab's boundary released them (`turn_scope.rs`).
    pub scope_releases: HashMap<String, turn_scope::ScopeRelease>,
    /// The scope questions asked again until answered (`turn_scope.rs` `reconcile_scope`), each woken early by its key.
    pub scope_probes: HashMap<String, Arc<tokio::sync::Notify>>,
    /// `<bot id>\n<folder>` moves whose directory rename failed this launch (`bot_move.rs`): tried again next launch.
    pub folder_unmoved: HashSet<String>,
    /// Last diagnostic per bot, independent of whether the next pass may retry the move.
    pub folder_deferrals: HashMap<String, &'static str>,
    /// Each bot chat's last finished turn (`lastRun.id`) whose memory changes were taken (`work/bot_memory.rs`).
    pub memory_runs: HashMap<String, Option<u64>>,
    /// Each bot's MEMORY.md as this launch last knew it, in the process only (Orca keeps its record text there; no
    /// copy goes to disk), what a turn end compares with.
    pub memory_known: HashMap<String, String>,
    /// Last successful, masked recall query per bot for the owner's settings. Never keep result snippets.
    pub bot_recall: HashMap<String, String>,
    /// Test seam: a tidy-up stops before this many of its file writes (`work/bot_memory.rs`), as a quit would.
    #[cfg(any(test, feature = "test-support"))]
    pub memory_tidy_cut: Option<usize>,
    /// Test seam: MEMORY.md is written with this text once, right before a tidy-up writes it (an edit meanwhile).
    #[cfg(any(test, feature = "test-support"))]
    pub memory_tidy_race: Option<(std::path::PathBuf, String)>,
    /// A bot pass runs; another asked meanwhile runs once more when it ends.
    pub bot_ticking: bool,
    /// The bot groups' questions being answered in this launch (`work/room_runs.rs`).
    pub room_runs: work::room_runs::RoomRuns,
    pub bot_tick_again: bool,
    /// A mail outbox pass runs (the timer's, a resumed bot's); another asked meanwhile runs once more after it.
    pub redelivering: bool,
    pub redeliver_again: bool,
}

/// A session inside a blocking wait main owns; counted until this drops, however the wait ends.
pub struct Blocked<'a>(&'a AgentControl, String);

impl Drop for Blocked<'_> {
    fn drop(&mut self) {
        let mut mem = self.0.mem();
        if let Some(count) = mem.blocked.get_mut(&self.1) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                mem.blocked.remove(&self.1);
            }
        }
    }
}

/// The service's shared state; reach it through `AgentControl`, which derefs to it.
pub struct Inner {
    native_tools: std::sync::OnceLock<Vec<crate::agent::ToolSchema>>,
    /// The GUI tools main runs for a tab (`gui_tools.rs`).
    gui_tools: std::sync::OnceLock<Vec<crate::agent::ToolSchema>>,
    pub host: Host,
    pub tuning: Tuning,
    pub clock: Clock,
    mem: Mutex<Mem>,
    decisions: std::sync::OnceLock<Mutex<DecisionTrace>>,
    /// Acquired last, after Mem or Items. Never consult a store or the host
    /// while holding this lock. A writer can revoke a queued lane ticket
    /// before releasing Items without taking Mem.
    continuations: Mutex<continuation::Mailbox>,
    /// Woken at every arrival (`arrive`), so a blocking wait notices at once.
    pub arrived: tokio::sync::Notify,
    fates: Mutex<SessionFates>,
    cleanups: Mutex<PendingCleanups>,
    calls: Option<Mutex<CallJournal>>,
    plans: Mutex<crate::agentctl::journal::ptc::Journal>,
    home: home_repo::State,
    /// Take `bots` before the items store when both are held.
    bots: Mutex<Bots>,
    /// The owner's rename and a bot pass may try to move the same directory concurrently.
    bot_moves: tokio::sync::RwLock<()>,
    /// One change of a bot's memory files at a time (Orca's per-bot queue): a tidy-up, a turn end's guard and the
    /// owner's write never interleave. Taken before `items`; never held across an await.
    pub memory_queue: Mutex<()>,
    builtin_skills: work::skills::Builtins,
    skills: Mutex<work::skills::Store>,
    items: Mutex<Items>,
    revocations: Revocations,
    peer_receipts: Mutex<paired_item::Receipts>,
    /// Result artifacts recalled from paired execution hosts (`paired-artifacts.json` beside `items.json`); taken
    /// after `items`, never before.
    artifacts: Mutex<paired_artifacts::Ledger>,
    items_feed: Mutex<work::items_feed::Views>,
    item_delivery: tokio::sync::Mutex<()>,
    /// The bot groups and their rooms (`rooms.json` beside `items.json`); never held with `bots` or `items`.
    rooms: Mutex<Rooms>,
    transfers: work::room_transfer::Transfers,
    /// What this computer shares of its bots with paired devices, and its hosts' bots as last heard (`bots_share`);
    /// never held with `bots`, `items` or `rooms`.
    across: Mutex<work::bots_share::Across>,
    /// What bots posted through their connectors (`connector-replies.json` beside `items.json`), so a reply posts at
    /// most once; never held across a post or with another lock.
    pub replies: Mutex<ConnectorReplies>,
    /// Where a new bot's folder goes (`~/.momo/bots`, `paths::bots_root`; the legacy `~/.omp/bots` beside it stays
    /// managed); None: a bot needs its folder named.
    pub bots_root: Option<PathBuf>,
    /// The home folder whose `momo/workspaces` and `.omp/wt` hold the worktrees Momo made (`paths::momo_home`): the
    /// only ones a retired worker's saved session may take with it (#602).
    pub momo_home: PathBuf,
    /// Where each bot's launch settings overlay goes (`bot-config/<id>.yml` beside `items.json`); None: none is kept.
    pub bot_config_dir: Option<PathBuf>,
    /// The send outbox, or None where main keeps none (a queued message then lives only in its omp).
    pub send_outbox: Option<SendOutbox>,
    /// Reports between sessions: dispatch ids, coalescing, the last report of each child (`#mailbox`).
    pub mailbox: Mailbox,
    /// `momo_app`'s control, built at its first use over this service's own ports (`work`'s `ServicePorts`).
    pub app: std::sync::OnceLock<crate::agentctl::app::AppControl<work::ServicePorts>>,
}

/// The agent-control service of one app: cheap to clone, every clone is the same service.
#[derive(Clone)]
pub struct AgentControl(Arc<Inner>);

#[cfg(test)]
thread_local! {
    static BEFORE_BOTS: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    static BEFORE_ITEMS: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}

impl Deref for AgentControl {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl Inner {
    /// The maps of `Mem`.
    pub fn mem(&self) -> MutexGuard<'_, Mem> {
        self.mem.relock()
    }

    /// `#fates`.
    pub fn fates(&self) -> MutexGuard<'_, SessionFates> {
        self.fates.relock()
    }

    /// `#cleanups`.
    pub fn cleanups(&self) -> MutexGuard<'_, PendingCleanups> {
        self.cleanups.relock()
    }

    /// `host.calls`: None where main records no calls.
    pub fn calls(&self) -> Option<MutexGuard<'_, CallJournal>> {
        self.calls.as_ref().map(Relock::relock)
    }

    /// The bots.
    pub fn bots(&self) -> MutexGuard<'_, Bots> {
        #[cfg(test)]
        if let Some(check) = BEFORE_BOTS.take() {
            check();
        }
        self.bots.relock()
    }

    /// The items.
    pub fn items(&self) -> continuation::ItemsGuard<'_> {
        #[cfg(test)]
        if let Some(check) = BEFORE_ITEMS.take() {
            check();
        }
        continuation::ItemsGuard::new(self.items.relock(), &self.continuations)
    }

    fn continuations(&self) -> MutexGuard<'_, continuation::Mailbox> {
        self.continuations.relock()
    }

    /// The bot groups and their rooms.
    pub fn rooms(&self) -> MutexGuard<'_, Rooms> {
        self.rooms.relock()
    }

    /// The bots shared with paired devices and the paired hosts' copies.
    pub fn across(&self) -> MutexGuard<'_, work::bots_share::Across> {
        self.across.relock()
    }

    /// `Date.now()`.
    pub fn now(&self) -> f64 {
        (self.clock)()
    }
}

/// A journal file the open request names; `file: null` keeps it in memory only.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct JournalFile {
    #[serde(default)]
    pub file: Option<PathBuf>,
}

// A present null selects an in-memory journal. An absent key leaves that journal disabled.
// Also accept the {file} shape used by an earlier host.
fn journal_file<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<JournalFile>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum File {
        Wrapped(JournalFile),
        Path(Option<PathBuf>),
    }
    Ok(Some(match File::deserialize(d)? {
        File::Wrapped(journal) => journal,
        File::Path(file) => JournalFile { file },
    }))
}

fn optional_path<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<PathBuf>, D::Error> {
    Ok(Option::<PathBuf>::deserialize(d)?.filter(|p| !p.as_os_str().is_empty()))
}

/// The files the journals live in (`<userData>/agent-*.json`): absent `fates` and `cleanups` mean memory only, as the
/// TypeScript's `new SessionFates(null)`; absent `calls` and `sendOutbox` mean main keeps none.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Files {
    #[serde(deserialize_with = "optional_path")]
    pub fates: Option<PathBuf>,
    #[serde(deserialize_with = "optional_path")]
    pub cleanups: Option<PathBuf>,
    #[serde(deserialize_with = "journal_file")]
    pub calls: Option<JournalFile>,
    #[serde(deserialize_with = "journal_file")]
    pub send_outbox: Option<JournalFile>,
    /// Where accepted reports wait for their receiver's journal (`mail-outbox.json`); absent: none are kept.
    #[serde(deserialize_with = "journal_file")]
    pub mail_outbox: Option<JournalFile>,
    /// Where the bytes of the attachments an outbox entry still owes are kept, by content; absent: in memory only.
    #[serde(deserialize_with = "optional_path")]
    pub attachments: Option<PathBuf>,
    /// The bots registry and the legacy items import path; absent: in memory only.
    #[serde(deserialize_with = "optional_path")]
    pub bots: Option<PathBuf>,
    #[serde(deserialize_with = "optional_path")]
    pub items: Option<PathBuf>,
    /// Where a new bot's folder goes (`~/.momo/bots`, `paths::bots_root`).
    #[serde(deserialize_with = "optional_path")]
    pub bots_root: Option<PathBuf>,
    /// The home folder Momo's worktree folders are below; absent: `paths::momo_home()`.
    #[serde(deserialize_with = "optional_path")]
    pub momo_home: Option<PathBuf>,
}

impl AgentControl {
    /// Opens the service over `port`. `clock` is `Date.now` (a test fixes it).
    pub fn new(
        port: Arc<Port<HostState>>,
        caps: Caps,
        files: &Files,
        tuning: Tuning,
        clock: Clock,
    ) -> std::io::Result<AgentControl> {
        let items = Items::new(files.items.clone())?;
        let mut host = Host::new(port, caps)
            .with_clock(clock.clone())
            .with_attachments(Arc::new(AttachmentStore::with_clock(
                files.attachments.clone(),
                clock.clone(),
            )));
        if let Some(outbox) = &files.mail_outbox {
            host = host.with_outbox(
                Arc::new(MailOutbox::with_clock(outbox.file.clone(), clock.clone())),
                clock.clone(),
            );
        }
        let deliver_host = host.clone();
        let coalesce = Duration::from_millis(tuning.mail_coalesce_ms);
        let control = AgentControl(Arc::new_cyclic(|service| Inner {
            native_tools: Default::default(),
            gui_tools: Default::default(),
            host,
            tuning,
            fates: Mutex::new(SessionFates::with_clock(files.fates.clone(), clock.clone())),
            cleanups: Mutex::new(PendingCleanups::new(files.cleanups.clone())),
            plans: Mutex::new(crate::agentctl::journal::ptc::Journal::new(
                files.calls.as_ref().and_then(|j| j.file.as_deref()),
            )),
            home: Default::default(),
            calls: files.calls.as_ref().map(|journal| {
                Mutex::new(CallJournal::with_clock(journal.file.clone(), clock.clone()))
            }),
            send_outbox: files
                .send_outbox
                .as_ref()
                .map(|outbox| SendOutbox::with_clock(outbox.file.clone(), clock.clone())),
            mailbox: Mailbox::with_coalesce(
                Self::report_delivery(deliver_host, service.clone()),
                coalesce,
            ),
            bots: Mutex::new(Bots::new(files.bots.clone())),
            bot_moves: Default::default(),
            memory_queue: Mutex::new(()),
            builtin_skills: Default::default(),
            skills: Mutex::new(work::skills::Store::new(files.items.as_deref())),
            revocations: items.revocations.clone(),
            items: Mutex::new(items),
            peer_receipts: Mutex::new(paired_item::Receipts::new(files.items.as_deref())),
            artifacts: Mutex::new(paired_artifacts::Ledger::new(files.items.as_deref())),
            items_feed: Default::default(),
            item_delivery: Default::default(),
            transfers: work::room_transfer::Transfers::new(files.items.as_deref()),
            rooms: Mutex::new(Rooms::at(
                files
                    .items
                    .as_ref()
                    .map(|items| items.with_file_name("rooms.json")),
                clock(),
            )),
            across: Mutex::new(work::bots_share::Across::started(
                files
                    .items
                    .as_ref()
                    .map(|items| items.with_file_name("bots-remote.json")),
                clock.clone(),
            )),
            replies: Mutex::new(ConnectorReplies::with_clock(
                files
                    .items
                    .as_ref()
                    .map(|items| items.with_file_name("connector-replies.json")),
                clock.clone(),
            )),
            bots_root: files.bots_root.clone(),
            momo_home: files
                .momo_home
                .clone()
                .unwrap_or_else(crate::paths::momo_home),
            bot_config_dir: files
                .items
                .as_ref()
                .map(|items| items.with_file_name("bot-config")),
            clock,
            mem: Mutex::new(Mem::default()),
            decisions: Default::default(),
            continuations: Default::default(),
            arrived: tokio::sync::Notify::new(),
            app: std::sync::OnceLock::new(),
        }));
        control.hold_paused();
        control.settle_moves();
        Ok(control)
    }

    /// Mailbox dispatch and duplicate checks must precede both ordinary and group delivery.
    /// A pending coalescing timer must not keep a stopped service alive.
    fn report_delivery(host: Host, service: std::sync::Weak<Inner>) -> Deliver {
        Arc::new(move |mail: Mail| {
            let host = host.clone();
            let service = service.clone();
            Box::pin(async move {
                let (target, pin) = if let Some(origin) = &mail.group_origin {
                    let control = service
                        .upgrade()
                        .map(AgentControl)
                        .ok_or_else(|| "The reporting service stopped.".to_owned())?;
                    if delivery_for(mail.kind).trigger_turn
                        && let Some(duplicate) = control
                            .hold_group_report(origin, &mail)
                            .map_err(|e| e.message())?
                    {
                        return Ok(duplicate);
                    }
                    if !delivery_for(mail.kind).trigger_turn && control.group_valid(origin) {
                        let chat = control
                            .group_chat(origin)
                            .ok_or_else(|| "The group chat is unavailable.".to_owned())?;
                        control.mail_session(&chat, mail, false).await;
                        return Ok(false);
                    }
                    let Some(home) = control
                        .group_mail_home(&mail)
                        .await
                        .map_err(|e| e.message())?
                    else {
                        return Ok(false);
                    };
                    let target = host
                        .reach(&home)
                        .await
                        .map_err(|e| e.message())?
                        .ok_or_else(|| "The bot's home chat is unavailable.".to_owned())?;
                    let pin = host.pin_at(&target, &home, None);
                    (target, Some(pin))
                } else {
                    (mail.to.clone(), None)
                };
                let text = mail_text(&mail);
                let details = mail_details(&mail);
                let send = host.mail_held(
                    &target,
                    &text,
                    &details,
                    delivery_for(mail.kind),
                    mail.attachments.as_ref(),
                    mail.report_key.as_deref(),
                );
                let held = match pin {
                    Some(pin) => host::for_session(pin, send).await,
                    None => send.await,
                }
                .map_err(|failure| DeliveryFailure {
                    error: failure.error.message(),
                    kept: failure.kept,
                })?;
                host.review_changed(&target);
                Ok(held)
            })
        })
    }

    /// Opt this service into in-memory diagnostics for its remaining lifetime.
    pub fn enable_decision_trace(&self) {
        self.decisions.get_or_init(Default::default);
    }

    /// Compute even the static prefix digest only on demand and outside the trace lock.
    pub(crate) fn trace_decision(&self, make: impl FnOnce() -> Decision) {
        if let Some(trace) = self.decisions.get() {
            let decision = make();
            trace.relock().record(decision);
        }
    }

    /// Return an owned snapshot so readers cannot retain a guard across an await.
    pub fn decision_trace_since(&self, after: u64) -> Vec<Record> {
        self.decisions.get().map_or_else(Vec::new, |trace| {
            trace.relock().since(after).cloned().collect()
        })
    }

    /// `tab_id`'s running turn showed a sign of life now (`running`), or its turn ended or its tab went (`!running`).
    pub fn note_step(&self, tab_id: &str, running: bool) {
        let now = self.now();
        let mut mem = self.mem();
        if running {
            mem.stepped_at.insert(tab_id.to_owned(), now);
        } else {
            mem.stepped_at.remove(tab_id);
        }
    }

    /// A message reached `tab_id`: a blocking wait of its own ends (`#arrived`).
    pub fn arrive(&self, tab_id: &str) {
        {
            let mut mem = self.mem();
            self.continuations().interrupt(tab_id);
            *mem.arrivals.entry(tab_id.to_owned()).or_default() += 1;
        }
        self.arrived.notify_waiters();
    }

    /// How many messages reached `tab_id` so far.
    pub fn arrivals(&self, tab_id: &str) -> u64 {
        self.mem().arrivals.get(tab_id).copied().unwrap_or(0)
    }

    /// `tab_id` stands inside a blocking tool call main owns until the guard drops (`#whileBlocked`).
    pub fn block(&self, tab_id: &str) -> Blocked<'_> {
        *self.mem().blocked.entry(tab_id.to_owned()).or_default() += 1;
        Blocked(self, tab_id.to_owned())
    }

    /// Whether `tab_id` is inside a blocking wait of main's.
    pub fn is_blocked(&self, tab_id: &str) -> bool {
        self.mem().blocked.get(tab_id).is_some_and(|n| *n > 0)
    }

    // ---- public methods of the TypeScript class ---------------------------------------------------------------------

    /// `childrenOf`: live tabs `caller_tab_id` opened.
    pub fn children_of(&self, caller_tab_id: &str) -> Vec<String> {
        let state = self.host.state();
        let Some(tabs) = state.tabs(caller_tab_id) else {
            return Vec::new();
        };
        self.opened_by(&state, caller_tab_id, &tabs)
            .into_iter()
            .filter(|id| !id.starts_with("pending:"))
            .collect()
    }

    pub fn dispatches_settled(&self, tab: &str, worker: bool) -> bool {
        let state = self.host.state();
        let finished = |child: &str, parent: &str| {
            self.mailbox.dispatch_finished(child, parent)
                || self.restored_report_matches(&state, child, parent)
        };
        if !state
            .parent_of(tab)
            .map_or(!worker, |parent| finished(tab, parent))
        {
            return false;
        }
        let pending_open = self
            .mem()
            .opened
            .get(tab)
            .is_some_and(|ids| ids.iter().any(|id| id.starts_with("pending:")));
        !pending_open
            && !self.is_blocked(tab)
            && state
                .parents
                .iter()
                .filter(|(_, parent)| parent.caller_tab_id == tab)
                .all(|(child, _)| finished(child, tab))
    }

    fn restored_report_matches(&self, state: &HostState, child: &str, parent: &str) -> bool {
        let mem = self.mem();
        let Some(saved) = mem.restored_reports.get(child) else {
            return false;
        };
        let Some(tab) = state.tabs.iter().find(|t| t.tab_id == child) else {
            return false;
        };
        let matches = (tab.restored || tab.recovered_live_worker())
            && matches!(
                tab.status,
                types::TabStatus::Ready | types::TabStatus::Asleep
            )
            && tab.last_run.is_none()
            && tab.close_turn == saved.turn
            && !text::waits(tab)
            && !tab.busy
            && !tab.setup_pending
            && !tab.session_moved
            && !tab.user_touched
            && !tab.recovering()
            && tab.pin() == saved.worker
            && state
                .tabs
                .iter()
                .any(|t| t.tab_id == parent && t.pin() == saved.opener && tab.report_opener(t));
        drop(mem);
        // Once a new dispatch is issued, only its live receipt can settle it.
        matches
            && !self.worker_revoked(tab)
            && !self.mailbox.knows(child)
            && self.mailbox.state(child, parent).is_none()
    }

    /// `released`: a tab closed. `session`: the saved session it held, when nobody closed it through the control tools
    /// (those record who did): its ids keep naming that session (`fates`). Returns the note to its opener, when the
    /// person or its window closed an agent's child, so a caller that wants it told can wait for it.
    pub fn released(
        &self,
        tab_id: &str,
        session: Option<&ReleasedSession>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let closing = {
            let mut mem = self.mem();
            mem.ptc_sessions.remove(tab_id);
            self.continuations().interrupt(tab_id);
            mem.closing.contains(tab_id)
        };
        if let Some(session) = session
            && !closing
        {
            let mut ids = vec![tab_id.to_owned()];
            ids.extend(session.former_ids.iter().cloned());
            ids.extend(saved_id_of_path(Some(&session.path)));
            self.fates().closed(
                FatedSession {
                    native_handle: None,
                    ids,
                    path: Some(session.path.clone()),
                    device: session.device.clone().filter(|device| !device.is_empty()),
                    title: if session.hidden {
                        String::new()
                    } else {
                        session.title.clone()
                    },
                    hidden: session.hidden,
                    cwd: session.cwd.clone(),
                    opened_by_session: session
                        .opened_by_session
                        .clone()
                        .filter(|opened| !opened.is_empty()),
                    opened_by_device: session.opened_by_device.clone(),
                },
                fate_by::PERSON,
            );
        }
        // A child closed by the person or its window (no tool closed it, no quit, which names no session) tells the
        // session that opened it, which would otherwise wait for a report that never comes (after Orca's gone report,
        // `workers/lifecycle/worker-exit-observation.ts`, MIT).
        let by_tool = closing || self.mem().tool_closing.contains(tab_id);
        let told = match session {
            Some(session) if !by_tool && session.tell_opener && !session.hidden => {
                self.tell_closed(tab_id, session)
            }
            _ => None,
        };
        self.app_released(tab_id);
        let checked = {
            let mut mem = self.mem();
            mem.opened.remove(tab_id);
            mem.collected.remove(tab_id);
            mem.sweeping.remove(tab_id);
            mem.throwaway.remove(tab_id);
            mem.auto_done_for.remove(tab_id);
            mem.restored_reports.remove(tab_id);
            mem.settle_owed.remove(tab_id);
            mem.dispatch_turn.remove(tab_id);
            mem.closing.remove(tab_id);
            mem.reviewed.remove(tab_id);
            mem.conflicts.remove(tab_id);
            mem.cards_told.remove(tab_id);
            mem.routes.remove(tab_id);
            mem.last_spend.remove(tab_id);
            mem.watched.remove(tab_id);
            mem.arrivals.remove(tab_id);
            mem.finish_resweep.remove(tab_id);
            mem.bot_unsupported.remove(tab_id);
            mem.memory_runs.remove(tab_id);
            self.continuations().release(tab_id)
        };
        self.mailbox.forget(tab_id);
        if checked {
            self.arrived.notify_waiters();
        }
        let Some(session) = session else {
            return told;
        };
        if session.device.is_some() {
            self.reconcile_remote_workers(Some((tab_id, session)), None);
            return told;
        }
        let state = self.host.state();
        if state.tabs.iter().any(|t| {
            t.tab_id != tab_id
                && t.device.is_none()
                && !t.viewing
                && t.session_path.as_deref() == Some(&session.path)
        }) {
            return told;
        }
        let closing_tag = state
            .tabs
            .iter()
            .find(|t| {
                t.tab_id == tab_id
                    && t.device.is_none()
                    && !t.viewing
                    && t.session_path.as_deref() == Some(&session.path)
            })
            .and_then(|t| t.process_tag.clone());
        let stop = {
            let mut store = self.items();
            store
                .bound_worker(None, Some(&session.path))
                .map(|(id, _)| id.to_owned())
                .and_then(|id| {
                    let mut work = store.get(&id)?.work.clone()?;
                    let accepted = work.accepted_tab.as_ref()?;
                    if accepted != tab_id && !session.former_ids.contains(accepted) {
                        return None;
                    }
                    if !work.revoked || work.process_tag.is_none() && closing_tag.is_some() {
                        work.revoked = true;
                        work.process_tag = work.process_tag.or(closing_tag);
                        if let Err(error) = store.commit_work(&id, work.clone()) {
                            eprintln!("[items] closed worker revocation not saved: {error}");
                            return None;
                        }
                    }
                    // Register before dropping the journal lock. A bot pass can
                    // see the closed session before the exit task gets polled.
                    self.start_worker_stop(&id, &work, Some(tab_id))
                })
        };
        let Some(stop) = stop else {
            return told;
        };
        Some(tokio::spawn(async move {
            stop.wait().await;
            if let Some(told) = told {
                let _ = told.await;
            }
        }))
    }

    /// `openTarget`: the open session `session` names for `caller_tab_id`, by the tools' own name rules, refused when
    /// hidden from agents (the control socket's waits).
    pub async fn open_target(&self, caller_tab_id: &str, session: &str) -> R<crate::control::View> {
        let state = self.host.state();
        if !state.enabled {
            return fail(TURNED_OFF);
        }
        let Some(tabs) = state.tabs(caller_tab_id) else {
            return fail(TAB_GONE);
        };
        let Some(caller) = self.caller_of(&state, caller_tab_id, &tabs) else {
            return fail(TAB_GONE);
        };
        let target = self
            .open(
                &tabs,
                session,
                &caller,
                "wait for",
                resolve::OpenOptions::default(),
            )
            .await?;
        self.refuse_hidden(&target, &caller)?;
        Ok(target.into())
    }

    /// `lookupTarget`: what the control socket may say of `session` for an outside caller, read only (nothing is
    /// opened, joined or reached): the open tab that holds it and its device, or that only a saved session matches.
    /// No `session`: only whether the tools are on. The tools turned off, a name that matches nothing, a session
    /// hidden from agents (on a paired host, as that host says now) come back as `refused`.
    pub async fn lookup_target(&self, caller_tab_id: &str, session: Option<&str>) -> R<Value> {
        let refused =
            |code: &str, message: &str| json!({ "refused": { "code": code, "message": message } });
        let state = self.host.state();
        if !state.enabled {
            return Ok(refused("control_off", TURNED_OFF));
        }
        let Some(session) = session else {
            return Ok(json!({}));
        };
        let Some(tabs) = state.tabs(caller_tab_id) else {
            return fail(TAB_GONE);
        };
        let Some(caller) = self.caller_of(&state, caller_tab_id, &tabs) else {
            return fail(TAB_GONE);
        };
        let found = match self.find(&tabs, session, None).await {
            Ok(found) => found,
            Err(error) => return Ok(refused("session_not_found", &error.message())),
        };
        match found.target {
            Some(Target::Tab(tab)) => {
                if let Err(error) = self.refuse_hidden(&tab, &caller) {
                    return Ok(refused("session_not_found", &error.message()));
                }
                if let Err(error) = self.host_shows(&tab).await {
                    return Ok(refused("session_not_found", &error.message()));
                }
                Ok(json!({ "tab": tab.tab_id, "device": tab.device }))
            }
            // A remembered row (a tab that closed) says only what was true then: its computer's index says now.
            Some(Target::Stored(row)) => match self.stored_shows(&row).await {
                Ok(()) if !row.hidden => Ok(json!({ "device": row.device })),
                Ok(()) => Ok(refused(
                    "session_not_found",
                    "The user hid this session from other agents.",
                )),
                Err(error) => Ok(refused("session_not_found", &error.message())),
            },
            None => Ok(refused(
                "session_not_found",
                &format!("No session named \"{session}\"."),
            )),
        }
    }

    /// `run`: one control-tool call. `call` is the host tool call: its id (stock's, the same when a paired host
    /// re-sends the call after this computer relaunched) and whether the host says it re-sends one it had handed a
    /// connection before (`resent`). A call that changes something is recorded under the caller's session file and
    /// that id, so it runs at most once; a re-sent one this computer has no record of is reconciled like a pending
    /// one and never run blindly.
    pub fn run(
        &self,
        caller_tab_id: &str,
        tool: &str,
        args: Value,
        call: Option<CallId>,
    ) -> impl Future<Output = ToolOutcome> {
        // A caller may join several calls. Keep only a pointer per call on its stack.
        Box::pin(self.run_call(caller_tab_id, tool, args, call))
    }

    async fn run_call(
        &self,
        caller_tab_id: &str,
        tool: &str,
        args: Value,
        call: Option<CallId>,
    ) -> ToolOutcome {
        let Some(known_tool) = Tool::from_name(tool) else {
            return ToolOutcome {
                text: format!("{tool} failed: no such control tool"),
                is_error: true,
            };
        };
        let tool = known_tool.name();
        let mut tabs = {
            let step = async {
                let state = self.host.state();
                if !state.enabled {
                    return fail(TURNED_OFF);
                }
                let Some(tabs) = state.tabs(caller_tab_id) else {
                    return fail(TAB_GONE);
                };
                if let Some(tab) = tabs.iter().find(|tab| tab.tab_id == caller_tab_id)
                    && self.worker_revoked(tab)
                {
                    return fail("This worker assignment was revoked.");
                }
                Ok(tabs)
            };
            match step.await {
                Ok(tabs) => tabs,
                Err(error) => return outcome_of(tool, &error),
            }
        };
        // Only the calling tab on this host-tool event gets provenance, never an outside caller or a
        // synthetic send on a bot's behalf. A folder or display name alone does not identify a bot chat.
        if matches!(known_tool, Tool::Open | Tool::Send | Tool::Answer)
            && let Some(path) = call.as_ref().and_then(|call| call.local_session.as_deref())
            && let Some(tab) = tabs.iter_mut().find(|tab| {
                tab.tab_id == caller_tab_id
                    && tab.device.is_none()
                    && !tab.viewing
                    && tab.status.is_up()
                    && tab.session_path.as_deref() == Some(path)
            })
        {
            let bots = self.bots();
            let mut matches = bots
                .all()
                .iter()
                .filter(|bot| bot.folder == tab.cwd && bot.has_session(path))
                .filter(|bot| match tab.backend {
                    None | Some(crate::agent::BackendId::Omp) => text::saved_id(path).is_some(),
                    Some(backend) => bot.home_handle.as_ref().is_some_and(|handle| {
                        handle.backend == backend && handle.native_id == path
                    }),
                });
            if let (Some(bot), None) = (matches.next(), matches.next()) {
                let id = bot.id.clone();
                tab.host_bot_call = Some(if known_tool == Tool::Answer {
                    HostBotCall::Answer(id)
                } else {
                    HostBotCall::Message(id)
                });
            }
        }
        // A turn the core scoped (a bot's memory upkeep) runs only what its scope allows, whatever the chat's own
        // permissions are: checked before anything else of the call, its replay included.
        if let Some(reason) = tabs
            .iter()
            .find(|tab| tab.tab_id == caller_tab_id)
            .and_then(|caller| self.scope_refusal(caller, known_tool, &args))
        {
            return ToolOutcome {
                text: format!("{tool} failed: {reason}"),
                is_error: true,
            };
        }
        if known_tool == Tool::Ptc {
            return ptc::run(self, caller_tab_id, args, call).await;
        }
        if known_tool == Tool::A2ui {
            return self.run_a2ui(caller_tab_id, &tabs, args, call).await;
        }
        // The private inbox owns deduplication. A replay must recheck the
        // current binding and evidence before it can see a receipt.
        if matches!(
            known_tool,
            Tool::HomeSearch | Tool::HomeRead | Tool::HomeLinks | Tool::HomePropose
        ) || (known_tool == Tool::Recall && args.get("include_home").is_some())
        {
            if let Some(path) = call.as_ref().and_then(|c| c.local_session.as_deref())
                && !tabs
                    .iter()
                    .any(|t| t.tab_id == caller_tab_id && t.session_path.as_deref() == Some(path))
            {
                return outcome_of(tool, &Fail::Tool(TAB_GONE.into()));
            }
            return self.outcome(caller_tab_id, &tabs, known_tool, args).await;
        }
        self.name_untitled(&mut tabs).await;
        self.title_bot_homes(&mut tabs);
        let caller = tabs.iter().find(|tab| tab.tab_id == caller_tab_id).cloned();
        // Item mail reconciles its own durable intent and checks current authorization even on replay.
        if known_tool == Tool::Send && args.get("item").is_some() {
            return ITEM_MAIL_RESENT
                .scope(
                    call.is_some_and(|c| c.resent),
                    self.outcome(caller_tab_id, &tabs, known_tool, args),
                )
                .await;
        }
        if known_tool == Tool::Open
            && (args.get("item").is_some()
                || args["sessions"]
                    .as_array()
                    .is_some_and(|batch| batch.iter().any(|one| one.get("item").is_some())))
        {
            if args["sessions"]
                .as_array()
                .is_some_and(|batch| batch.iter().any(|one| one.get("item").is_none()))
            {
                return outcome_of(
                    tool,
                    &Fail::Tool(
                        "Open managed items and ordinary sessions in separate calls.".into(),
                    ),
                );
            }
            return if let Some(call) = call {
                let mut args = args;
                args.sort_all_objects();
                let request = crate::agentctl::journal::items::OpenRequest {
                    id: call.id,
                    fingerprint: crate::agentctl::journal::attachments::sha256_hex(
                        args.to_string().as_bytes(),
                    ),
                };
                ITEM_OPEN_REQUEST
                    .scope(
                        (request, call.resent),
                        self.outcome(caller_tab_id, &tabs, known_tool, args),
                    )
                    .await
            } else {
                self.outcome(caller_tab_id, &tabs, known_tool, args).await
            };
        }
        let key = match (&call, &caller) {
            (Some(call), Some(caller))
                if self.calls.is_some()
                    && caller
                        .session_path
                        .as_deref()
                        .is_some_and(|path| !path.is_empty())
                    && mutates(known_tool, &args) =>
            {
                Some((
                    format!(
                        "{}\n{}\n{}",
                        caller.device.as_deref().unwrap_or(""),
                        caller.session_path.as_deref().unwrap_or(""),
                        call.id
                    ),
                    call.resent,
                    caller.clone(),
                ))
            }
            _ => None,
        };
        let Some((key, resent, caller)) = key else {
            return self.outcome(caller_tab_id, &tabs, known_tool, args).await;
        };
        let joined = self.mem().calling.get(&key).cloned();
        if let Some(joined) = joined {
            return joined.wait().await.unwrap_or_else(|| ToolOutcome {
                text: format!("{tool} failed: the call this one joined ended without an answer"),
                is_error: true,
            });
        }
        let known = self.calls().and_then(|journal| journal.get(&key));
        if let Some(result) = known.as_ref().and_then(|record| record.result.clone()) {
            return ToolOutcome {
                text: result.text,
                is_error: result.is_error,
            };
        }
        let begin = |intent| CallBegin {
            key: key.clone(),
            tool: tool.to_owned(),
            caller_tab_id: caller_tab_id.to_owned(),
            intent,
            opened: None,
        };
        let mut record = known;
        if record.is_none() && resent {
            self.begin_call(begin(call_intent(known_tool, &args, &caller)));
            record = self.calls().and_then(|journal| journal.get(&key));
        }
        let flight = Flight::new();
        let guard = flight.guard();
        // A deadline can drop this future while a confirmation is outstanding.
        // Only the owner may remove its flight, never a caller joining it.
        struct Calling<'a>(&'a AgentControl, &'a str);
        impl Drop for Calling<'_> {
            fn drop(&mut self) {
                self.0.mem().calling.remove(self.1);
            }
        }
        self.mem().calling.insert(key.clone(), flight.clone());
        let _calling = Calling(self, &key);
        let outcome = match record {
            Some(record) => self.reconcile(&record, &caller, &tabs).await,
            None => {
                self.begin_call(begin(call_intent(known_tool, &args, &caller)));
                CALL_KEY
                    .scope(
                        key.clone(),
                        self.outcome(caller_tab_id, &tabs, known_tool, args),
                    )
                    .await
            }
        };
        if let Some(mut journal) = self.calls()
            && let Err(error) = journal.finish(
                &key,
                CallResult {
                    text: outcome.text.clone(),
                    is_error: outcome.is_error,
                },
            )
        {
            eprintln!("[call-journal] result not saved: {error}");
        }
        flight.settle(outcome.clone());
        drop(guard);
        outcome
    }

    fn begin_call(&self, call: CallBegin) {
        if let Some(mut journal) = self.calls()
            && let Err(error) = journal.begin(call)
        {
            eprintln!("[call-journal] call not saved: {error}");
        }
    }

    async fn outcome(
        &self,
        caller_tab_id: &str,
        tabs: &[ControlTab],
        tool: Tool,
        args: Value,
    ) -> ToolOutcome {
        // Dispatch reserves room for the largest tool future. Keep it out of every
        // task-local scope in run and out of callers that join several calls on one stack.
        let outcome = match Box::pin(self.dispatch(caller_tab_id, tabs, tool, args)).await {
            Ok(text) => ToolOutcome {
                text,
                is_error: false,
            },
            Err(error) => outcome_of(tool.name(), &error),
        };
        if !ptc::active() {
            self.let_go_joined(caller_tab_id).await;
        }
        outcome
    }

    /// The views this call joined only to reach a session held elsewhere (`join_stored`) close as it ends: the
    /// session's own tab keeps its omp, and a view nobody asked to see would otherwise stay in the caller's window.
    async fn let_go_joined(&self, caller_tab_id: &str) {
        let joined = self.mem().joined.remove(caller_tab_id).unwrap_or_default();
        self.release_views(caller_tab_id, joined).await;
    }

    async fn release_views(&self, caller_tab_id: &str, joined: Vec<String>) {
        for tab_id in joined {
            let how = sessions::CloseHow {
                auto: true,
                expected_turn: None,
                wait_ms: self.tuning.close_wait_ms,
                cleared: true,
            };
            let _ = self.close_tab(caller_tab_id, &tab_id, how).await;
        }
    }

    /// A call recorded as begun before this computer restarted, with no result: its effect may have happened. What the
    /// app holds now decides (the sessions it opened, the schedule it saved); it is never run a second time, and a
    /// call whose effect cannot be found answers that its outcome is unknown.
    async fn reconcile(
        &self,
        record: &CallRecord,
        caller: &ControlTab,
        tabs: &[ControlTab],
    ) -> ToolOutcome {
        let already = "This call had already run before Momo restarted; it was not run again.";
        let unknown = |hint: &str| ToolOutcome {
            text: format!(
                "This {} call was started before Momo restarted, and its outcome is unknown after Momo restarted: it was not run again. {hint}",
                record.tool
            ),
            is_error: true,
        };
        if let Some(open) = record
            .intent
            .as_ref()
            .and_then(|intent| intent.open.as_ref())
        {
            let ids: HashSet<&str> = record.opened.iter().flatten().map(String::as_str).collect();
            let mut titles: Vec<&String> = open.iter().collect();
            let state = self.host.state();
            let mut found: Vec<&ControlTab> = Vec::new();
            for tab in tabs {
                if tab.tab_id == caller.tab_id {
                    continue;
                }
                if ids.contains(tab.tab_id.as_str())
                    || tab.former_ids.iter().any(|id| ids.contains(id.as_str()))
                {
                    found.push(tab);
                    continue;
                }
                // Opened but not noted yet (the app died in between): the caller's child opened for one of its tasks.
                let Some(task) = tab.task.as_ref().filter(|task| !task.is_empty()) else {
                    continue;
                };
                let Some(at) = titles.iter().position(|title| *title == task) else {
                    continue;
                };
                if state.parent_of(&tab.tab_id) != Some(caller.tab_id.as_str()) {
                    continue;
                }
                titles.remove(at);
                found.push(tab);
            }
            let check =
                "Check momo_sessions {\"mine\":true} before opening it again with a new call.";
            if found.is_empty() {
                return unknown(check);
            }
            let mut lines: Vec<String> = found
                .iter()
                .map(|tab| {
                    format!(
                        "Opened session {} in {}{}. {already}",
                        tab.tab_id,
                        tab.cwd,
                        tab.device_name
                            .as_deref()
                            .filter(|name| !name.is_empty())
                            .map_or_else(String::new, |name| format!(" on {name}"))
                    )
                })
                .collect();
            if found.len() < open.len() {
                lines.push(format!(
                    "Whether the other {} opened is unknown after Momo restarted. {check}",
                    open.len() - found.len()
                ));
            }
            return ToolOutcome {
                text: lines.join("\n"),
                is_error: false,
            };
        }
        if let Some(schedule) = record
            .intent
            .as_ref()
            .and_then(|intent| intent.schedule.as_ref())
        {
            let check = "Check momo_schedule {\"action\":\"list\"} before creating it again.";
            let found = async {
                let device = match &schedule.device {
                    None => None,
                    Some(name) => self.device(name)?,
                };
                let rows =
                    match self.schedule_source(device.as_ref().map(|device| device.id.as_str())) {
                        Some(source) => source.list().await?,
                        None => Vec::new(),
                    };
                Ok::<_, Fail>(rows.into_iter().rev().find(|row| row.name == schedule.name))
            };
            return match found.await {
                Ok(Some(row)) => ToolOutcome {
                    text: format!(
                        "Scheduled “{}” {} in {}; id {}. {already}",
                        row.name,
                        wrap::describe_frequency(&row.frequency),
                        row.cwd,
                        row.id
                    ),
                    is_error: false,
                },
                _ => unknown(check),
            };
        }
        unknown("Check what it was meant to change before trying again with a new call.")
    }

    /// `#stopping`: a stop of the caller's work is in flight; nothing new may start.
    pub fn stopping(&self, caller_tab_id: &str) -> bool {
        self.mem().closing.contains(caller_tab_id)
    }

    /// A tab with neither a title nor a task (restored by a relaunch, or reopened) reads as its saved session's name,
    /// else the task of its first message, from the session index of the computer it runs on. Looked up once per
    /// session and handed to main (`setTask`), so the sidebar, the board and every later call have it too. A tool
    /// call waits for the lookup at most `name_lookup_ms`; a later answer still reaches main.
    pub async fn name_untitled(&self, tabs: &mut [ControlTab]) {
        let key = |tab: &ControlTab| {
            format!(
                "{}\n{}",
                tab.device.as_deref().unwrap_or(""),
                tab.session_path.as_deref().unwrap_or("")
            )
        };
        let nameless: Vec<usize> = {
            let state = self.host.state();
            let mem = self.mem();
            tabs.iter()
                .enumerate()
                .filter(|(_, tab)| {
                    tab.title.is_empty()
                        && tab.task.as_deref().is_none_or(str::is_empty)
                        && !tab.hidden
                        && tab
                            .session_path
                            .as_deref()
                            .is_some_and(|path| !path.is_empty())
                        && state.down_link(tab).is_none()
                        && !mem.names_sought.contains(&key(tab))
                })
                .map(|(index, _)| index)
                .collect()
        };
        if nameless.is_empty() {
            return;
        }
        let wanted: Vec<(String, String, Option<String>, String)> = nameless
            .iter()
            .map(|index| {
                let tab = &tabs[*index];
                (
                    tab.tab_id.clone(),
                    tab.session_path.clone().unwrap_or_default(),
                    tab.device.clone(),
                    key(tab),
                )
            })
            .collect();
        {
            let open: HashSet<String> = self.host.state().tabs.iter().map(&key).collect();
            let mut mem = self.mem();
            // Only an open tab is asked about: a closed one's mark would stay for the launch.
            mem.names_sought.retain(|sought| open.contains(sought));
            for (_, _, _, key) in &wanted {
                mem.names_sought.insert(key.clone());
            }
        }
        let names: Arc<Mutex<HashMap<String, String>>> = Arc::default();
        let mut devices: Vec<Option<String>> = Vec::new();
        for (_, _, device, _) in &wanted {
            if !devices.contains(device) {
                devices.push(device.clone());
            }
        }
        let mut lookups = Vec::new();
        for device in devices {
            let host = self.host.clone();
            let names = names.clone();
            let wanted = wanted.clone();
            lookups.push(tokio::spawn(async move {
                let rows = host
                    .stored(device.as_deref(), None)
                    .await
                    .unwrap_or_default();
                for (tab_id, path, tab_device, key) in &wanted {
                    let Some(row) = rows
                        .iter()
                        .find(|row| row.path == *path && row.device == *tab_device)
                    else {
                        continue;
                    };
                    let name = if row.title.is_empty() {
                        wrap::agent_task_title(&row.first_message).unwrap_or_default()
                    } else {
                        row.title.clone()
                    };
                    if name.is_empty() {
                        continue;
                    }
                    names.relock().insert(key.clone(), name.clone());
                    host.set_task(tab_id, &name);
                }
            }));
        }
        let all = async {
            for lookup in lookups {
                let _ = lookup.await;
            }
        };
        let _ = tokio::time::timeout(Duration::from_millis(self.tuning.name_lookup_ms), all).await;
        let names = names.relock().clone();
        for index in nameless {
            if let Some(name) = names.get(&key(&tabs[index])) {
                tabs[index].title = name.clone();
                tabs[index].task = Some(name.clone());
            }
        }
    }

    /// Validate before resolving the caller, then move the parsed arguments to their tool body.
    async fn dispatch(
        &self,
        caller_tab_id: &str,
        tabs: &[ControlTab],
        tool: Tool,
        given: Value,
    ) -> R<String> {
        let parsed = self.host.parse_args(tool, &given, !ptc::active()).await?;
        ptc::check_write(self)?;
        let state = self.host.state();
        let Some(caller) = self.caller_of(&state, caller_tab_id, tabs) else {
            return fail(TAB_GONE);
        };
        if self.worker_revoked(&caller) {
            return fail("This worker assignment was revoked.");
        }
        fn typed<T: serde::de::DeserializeOwned>(value: Value, tool: Tool) -> R<T> {
            serde_json::from_value(value).map_err(|error| {
                Fail::other(format!(
                    "{}: arguments as validated could not be read: {error}",
                    tool.name()
                ))
            })
        }
        match tool {
            Tool::Find => ptc::find(self, &caller, &parsed)
                .await
                .map(|result| result.to_string()),
            Tool::Ptc => fail("PTC plans require a verified parent call"),
            Tool::List => self.list(&caller, tabs, typed(parsed, tool)?).await,
            Tool::Open => self.open_tool(&caller, tabs, typed(parsed, tool)?).await,
            Tool::Send => {
                let args: types::SendArgs = typed(parsed, tool)?;
                if let Some(address) = &args.item {
                    return self.send_item_mail(&caller, address, &args).await;
                }
                match &args.sessions {
                    Some(names) => self.send_group(&caller, tabs, names, &args).await,
                    None => {
                        // `bot:<name>[@<device>]`: the bot's home chat, by its name.
                        let target = match args.session.strip_prefix("bot:") {
                            Some(name) => self.bot_target(&caller, tabs, name).await?,
                            None => self.send_target(&caller, tabs, &args.session).await?,
                        };
                        self.send(&caller, &target, &args).await
                    }
                }
            }
            Tool::Result => {
                let args: types::ResultArgs = typed(parsed, tool)?;
                let several = args.sessions.is_some();
                let ids: Vec<String> = match (&args.sessions, &args.session) {
                    (Some(sessions), _) => sessions.clone(),
                    (None, Some(session)) => vec![session.clone()],
                    (None, None) => Vec::new(),
                };
                let caller_ref = &caller;
                let targets = util::join::all(
                    ids.iter()
                        .map(|id| {
                            util::join::boxed(self.resolve_any(tabs, id, caller_ref, "read", None))
                        })
                        .collect(),
                )
                .await
                .into_iter()
                .collect::<R<Vec<Target>>>()?;
                self.result(&caller, targets, args, several).await
            }
            Tool::Read => {
                let args: types::ReadArgs = typed(parsed, tool)?;
                // A forward read of a paired tab whose computer is away answers `disconnected` without waiting for it.
                if let Some(page) = self.away_page(tabs, &args, &caller).await? {
                    Ok(page)
                } else {
                    match self
                        .resolve_any(tabs, &args.session, &caller, "read", None)
                        .await?
                    {
                        Target::Tab(tab) => self.read(&tab, &args).await,
                        Target::Stored(row) => self.read_stored(&row, &args).await,
                    }
                }
            }
            Tool::Answer => {
                let args: types::AnswerArgs = typed(parsed, tool)?;
                let target = self
                    .open(
                        tabs,
                        &args.session,
                        &caller,
                        "answer",
                        resolve::OpenOptions::default(),
                    )
                    .await?;
                self.answer(&caller, &target, &args).await
            }
            Tool::Focus => {
                let args: types::FocusArgs = typed(parsed, tool)?;
                let options = resolve::OpenOptions {
                    allow_self: true,
                    reach: false,
                };
                let target = self
                    .open(tabs, &args.session, &caller, "show", options)
                    .await?;
                self.refuse_hidden(&target, &caller)?;
                let how = args.how.as_deref().unwrap_or("focus");
                self.host.view(&caller.tab_id, &target.tab_id, how);
                Ok(format!("Showing {} ({how}).", text::label(&target)))
            }
            Tool::GenerateImage | Tool::GenerateSound => {
                let cwd = std::path::Path::new(&caller.cwd);
                if caller.device.is_some() || !cwd.is_absolute() {
                    return fail("Generate media in a session with a local working folder.");
                }
                let registry = crate::accounts::shared_registry();
                if tool == Tool::GenerateSound {
                    crate::agent::sound_generation::generate(
                        &registry,
                        cwd,
                        caller.process_tag.as_deref(),
                        typed(parsed, tool)?,
                    )
                    .await
                } else {
                    crate::agent::image_generation::generate(&registry, cwd, typed(parsed, tool)?)
                        .await
                }
                .map_err(Fail::Tool)
            }
            Tool::Stop => {
                let args: types::StopArgs = typed(parsed, tool)?;
                let device = match &args.device {
                    None => None,
                    Some(wanted) => Some(self.device(wanted)?),
                };
                let target = match self
                    .resolve_any(tabs, &args.session, &caller, "stop", device)
                    .await
                {
                    Ok(target) => target,
                    // A second delete of what is already gone: nothing to do, and no error for the agent to read.
                    Err(Fail::Deleted { fate, .. }) if args.delete == Some(true) => {
                        if ptc::active() {
                            ptc::emit(
                                json!({"status":"deleted","session":args.session,"deleted":true,"closed":true,"stopped":true}),
                                ptc::OpStatus::Succeeded,
                            );
                        }
                        return Ok(format!(
                            "\"{}\" is already deleted{}: nothing to do.",
                            text::unquoted(&args.session),
                            crate::agentctl::journal::session_fates::fate_when(fate.at, &fate.by)
                        ));
                    }
                    Err(error) => return Err(error),
                };
                match target {
                    Target::Tab(tab) => self.stop(&caller, tabs, &tab, &args).await,
                    // Open in a tab no window of this app holds (a paired host's, or one this computer runs for a
                    // paired device): stopped or closed through that tab, never answered as open nowhere.
                    Target::Stored(row) if args.delete != Some(true) && row.elsewhere.is_some() => {
                        match self.rejoin(&caller, &row).await? {
                            resolve::Rejoined::Held(tab) => {
                                self.stop(&caller, tabs, &tab, &args).await
                            }
                            resolve::Rejoined::Joined(tab) => {
                                self.stop_joined(&caller, tabs, &tab, &row, &args).await
                            }
                            resolve::Rejoined::Nowhere(now) => {
                                self.stop_stored(&caller, &now, &args).await
                            }
                        }
                    }
                    Target::Stored(row) => self.stop_stored(&caller, &row, &args).await,
                }
            }
            Tool::Compare => {
                let args: types::CompareArgs = typed(parsed, tool)?;
                self.compare(&caller, tabs, args.sessions, args.criteria)
                    .await
            }
            Tool::Report => {
                // MCP and CLI both enter here on the computer running the worker.
                // Its opener's computer owns the dispatch cursor and mailbox.
                let remote: Option<ToolOutcome> = if self.host.caps().services
                    == host::Services::Desktop
                    && caller.device.is_none()
                    && state.parent_of(caller_tab_id).is_none()
                    && parsed["to"].is_null()
                {
                    self.host
                        .ask("workerReport", json!({"tabId":caller_tab_id,"args":parsed}))
                        .await?
                } else {
                    None
                };
                let reported = match remote {
                    Some(reply) if reply.is_error => fail(reply.text),
                    Some(reply) => Ok(reply.text),
                    None => self.report(&caller, tabs, typed(parsed, tool)?).await,
                };
                // A worker that reported may have freed a host worker slot.
                sessions::queue::kick();
                reported
            }
            Tool::Merge => {
                let args: types::MergeArgs = typed(parsed, tool)?;
                let target = self
                    .open(
                        tabs,
                        &args.session,
                        &caller,
                        "merge",
                        resolve::OpenOptions::default(),
                    )
                    .await?;
                self.merge(&caller, &target).await
            }
            Tool::Schedule => self.schedule(&caller, typed(parsed, tool)?).await,
            Tool::AppList => self.app_list(typed(parsed, tool)?).await,
            Tool::App => self.app(&caller, typed(parsed, tool)?).await,
            Tool::Bot => self.bot_tool(&caller, tabs, typed(parsed, tool)?).await,
            Tool::Item => self.item_tool(&caller, typed(parsed, tool)?).await,
            Tool::Memory => self.memory_tool(&caller, typed(parsed, tool)?),
            Tool::Recall => self.recall_tool(&caller, typed(parsed, tool)?).await,
            Tool::HomeSearch | Tool::HomeRead | Tool::HomeLinks | Tool::HomePropose => {
                if tool == Tool::HomePropose
                    && (ptc::active()
                        || work::capabilities::approval(self, &caller).await
                            == crate::agent::ApprovalMode::ReadOnly)
                {
                    return fail("Submit Home proposals directly from a writable turn.");
                }
                let raw = self
                    .home_tool(&caller, tool, &parsed)
                    .await
                    .map_err(|error| Fail::Tool(home_repo::failure(error)))?;
                if ptc::active() {
                    Ok(raw)
                } else {
                    ptc::home_response(raw)
                }
            }
            Tool::Skill if parsed["action"] == "match" => ptc::skills(self, &caller, &parsed)
                .await
                .map(|result| result.to_string()),
            Tool::Skill => {
                if parsed["action"] == "record_outcome" {
                    ptc::writing(self)?;
                }
                self.skill_tool(&caller, typed(parsed, tool)?).await
            }
            Tool::Room => self.room_tool(&caller, typed(parsed, tool)?).await,
            Tool::A2ui => fail("momo_ui is handled directly by run_a2ui"),
        }
    }

    /// The tool calls recorded by this chat, including their results, without loading saved pictures.
    async fn ui_transcript(&self, tab: &ControlTab, deadline: Deadline) -> Vec<Value> {
        let command = json!({"type":"get_messages"});
        let read = self.host.command(&tab.tab_id, &command, deadline);
        let Ok(response) = host::for_session(tab.pin(), read).await else {
            return Vec::new();
        };
        match response.data.filter(|_| response.success) {
            Some(Value::Array(messages)) => messages,
            Some(Value::Object(mut data)) => match data.remove("messages") {
                Some(Value::Array(messages)) => messages,
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// Executes `momo_ui` for non-OMP sessions (MCP + Direct API): validates against Momo's A2UI
    /// catalog and §4 caps, rejects outside/worker sessions, returns display-only immediately, and
    /// routes interactive surfaces through the tab's `extension_ui_request { method: "form" }` channel.
    async fn run_a2ui(
        &self,
        caller_tab_id: &str,
        tabs: &[ControlTab],
        args: Value,
        call: Option<CallId>,
    ) -> ToolOutcome {
        let refused = |errors: Vec<a2ui::A2uiError>| ToolOutcome {
            text: a2ui::a2ui_error_text(&errors),
            is_error: true,
        };
        if crate::agentctl::runtime::is_outside(caller_tab_id) {
            return refused(vec![a2ui::A2uiError {
                code: "VALIDATION_FAILED".to_owned(),
                surface_id: None,
                path: "/messages".to_owned(),
                message: "momo_ui can only be called from an active Momo chat session.".to_owned(),
            }]);
        }
        let state = self.host.state();
        let Some(caller) = tabs.iter().find(|tab| tab.tab_id == caller_tab_id) else {
            return ToolOutcome {
                text: TAB_GONE.to_owned(),
                is_error: true,
            };
        };
        // Worker / subagent sessions have no person watching their transcript; allow main sessions
        // and bot home/regular chats opened for the owner.
        if caller.opened_by_session.is_some()
            || state.parent_of(&caller.tab_id).is_some()
            || self.native_worker(caller)
        {
            return refused(vec![a2ui::A2uiError {
                code: "VALIDATION_FAILED".to_owned(),
                surface_id: None,
                path: "/messages".to_owned(),
                message: "Only main chats and bot chats can show cards. Worker sessions cannot call momo_ui."
                    .to_owned(),
            }]);
        }
        let prior_messages = self.ui_transcript(caller, Deadline::Default).await;
        // Only treat `call.id` as the transcript call id when it actually appears in the transcript
        // (Direct API passes the real call id; MCP `runSocketCaller` generates a random UUID).
        let raw_call_id = call.as_ref().map(|c| c.id.as_str());
        let known_call_id = raw_call_id.filter(|cid| {
            prior_messages.iter().any(|msg| {
                msg.get("content")
                    .and_then(Value::as_array)
                    .is_some_and(|blocks| {
                        blocks.iter().any(|b| {
                            b.get("type").and_then(Value::as_str) == Some("toolCall")
                                && b.get("id").and_then(Value::as_str) == Some(*cid)
                        })
                    })
            })
        });
        let prior = a2ui::prior_calls_from_messages(&prior_messages, known_call_id);
        let check = a2ui::check_a2ui_call(args.get("messages"), &prior);
        if !check.errors.is_empty() {
            return refused(check.errors);
        }
        let has_window = state
            .window_of
            .get(&caller.tab_id)
            .is_some_and(|w| !w.is_empty());
        if check.interactive && !has_window {
            return refused(vec![a2ui::a2ui_no_window()]);
        }
        let prepared = match self
            .prepare_ui_images(caller, args["messages"].clone())
            .await
        {
            Ok(prepared) => prepared,
            Err(error) => return refused(vec![error]),
        };
        let display = (!check.interactive).then(|| {
            let shown = if check.touched.is_empty() {
                "nothing left".to_owned()
            } else {
                check.touched.join(", ")
            };
            prepared.result(format!("Shown to the person: {shown}. It needs no answer."))
        });
        // ACP may announce the MCP tool by title alone. Supply the validated input while
        // the call is still open, before reporting success or asking for an answer.
        if caller
            .backend
            .or_else(|| caller.native_handle.as_ref().map(|h| h.backend))
            == Some(crate::agent::BackendId::ProviderCli(
                crate::agent::ProviderCliKind::Antigravity,
            ))
        {
            let cmd = json!({
                "type": "agent_control_a2ui_call",
                "messages": args["messages"],
                "display": display,
            });
            if !self
                .host
                .command(&caller.tab_id, &cmd, Deadline::Default)
                .await
                .is_ok_and(|resp| resp.success)
            {
                return refused(vec![a2ui::A2uiError {
                    code: "INTEGRITY_ERROR".into(),
                    surface_id: None,
                    path: "/messages".into(),
                    message: "The calling chat could not record the view.".into(),
                }]);
            }
        }
        if let Some(text) = display {
            self.remember_room_ui(
                caller,
                &prior_messages,
                &args["messages"],
                &prepared.messages,
            );
            return ToolOutcome {
                text,
                is_error: false,
            };
        }
        let mut cmd = json!({
            "type": "agent_control_a2ui_form",
            "surfaceIds": check.touched,
        });
        if let Some(cid) = raw_call_id.filter(|s| !s.is_empty()) {
            cmd["toolCallId"] = json!(cid);
        }
        let response = match self
            .host
            .command(&caller.tab_id, &cmd, Deadline::None)
            .await
        {
            Ok(resp) => resp,
            Err(_) => return refused(vec![a2ui::a2ui_no_window()]),
        };
        if !response.success {
            let err_text = response.error.as_deref().unwrap_or("");
            if err_text.contains("session is gone")
                || err_text.contains("no Momo window")
                || err_text.contains("unsupported")
            {
                return refused(vec![a2ui::a2ui_no_window()]);
            }
            return ToolOutcome {
                text: if err_text.is_empty() {
                    "Stopped before the person answered.".to_owned()
                } else {
                    err_text.to_owned()
                },
                is_error: true,
            };
        }
        let data = response.data.as_ref();
        if data.and_then(|d| d.get("aborted")).and_then(Value::as_bool) == Some(true) {
            return ToolOutcome {
                text: "Stopped before the person answered.".to_owned(),
                is_error: true,
            };
        }
        self.remember_room_ui(
            caller,
            &prior_messages,
            &args["messages"],
            &prepared.messages,
        );
        if data
            .and_then(|d| d.get("cancelled"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            return ToolOutcome {
                text: prepared
                    .result("The person dismissed the surface without acting.".to_owned()),
                is_error: false,
            };
        }
        let raw_answer = data
            .and_then(|d| d.get("data"))
            .and_then(|d| d.get(a2ui::A2UI_ANSWER_FIELD))
            .and_then(Value::as_str);
        ToolOutcome {
            text: prepared.result(a2ui::a2ui_answer_text(raw_answer)),
            is_error: false,
        }
    }

    /// `#callerOf`: the calling tab, or the process outside Momo that calls over the control socket.
    pub fn caller_of(
        &self,
        state: &HostState,
        caller_tab_id: &str,
        tabs: &[ControlTab],
    ) -> Option<ControlTab> {
        tabs.iter()
            .find(|tab| tab.tab_id == caller_tab_id)
            .cloned()
            .or_else(|| state.outside_caller(caller_tab_id))
    }

    /// `#storedTitleOf`: the name a saved session goes by in a text.
    pub fn title_of(row: &StoredSession) -> String {
        stored_title(row)
    }
}

/// A host tool call's identity.
#[derive(Clone, Debug, Deserialize)]
pub struct CallId {
    pub id: String,
    #[serde(default)]
    pub resent: bool,
    /// Saved file of the live local sidecar that emitted this call, captured by main outside the tool arguments.
    #[serde(default, rename = "localSession")]
    pub local_session: Option<String>,
}

pub const TURNED_OFF: &str = "Momo control tools are turned off (Settings › Tools & extensions). Ask the user to turn them on.";
pub const TAB_GONE: &str = "This session's tab is gone.";

// ---- the wire ----------------------------------------------------------------------------------------------------

static INSTANCES: LazyLock<Mutex<Instances>> = LazyLock::new(Default::default);

// The service registry can itself wait on the item store during a worker lookup. Mirror only
// the live snapshot handles so even a request on an unrelated connection can always check.
static LIVE_REVOCATIONS: RwLock<Vec<Revocations>> = RwLock::new(Vec::new());

#[derive(Default)]
struct Instances(HashMap<u64, AgentControl>);

impl Deref for Instances {
    type Target = HashMap<u64, AgentControl>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Instances {
    fn publish(&self) {
        *LIVE_REVOCATIONS.rewrite() = self.values().map(|ctl| ctl.revocations.clone()).collect();
    }

    fn insert(&mut self, id: u64, control: AgentControl) {
        self.0.insert(id, control);
        self.publish();
    }

    fn remove(&mut self, id: &u64) -> Option<AgentControl> {
        let control = self.0.remove(id);
        self.publish();
        control
    }

    fn remove_closed(&mut self, id: u64, owner: &std::sync::Weak<Inner>) -> Option<AgentControl> {
        // Test and remove under the same registry lock. A close callback can
        // outlive even the port that superseded it.
        if Arc::as_ptr(&self.get(&id)?.0) != owner.as_ptr() {
            return None;
        }
        self.remove(&id)
    }
}

/// Resolves the actual running local conversation. The provider never supplies the lane or conversation.
pub fn native_host(
    lane: &str,
    backend: crate::agent::BackendId,
    session: &str,
) -> Option<(AgentControl, String)> {
    native_lane(lane, backend, Some(session)).map(|(control, tab)| (control, tab.tab_id))
}

/// MCP discovery can run while the provider is opening the session, before it has a conversation id: the control
/// tools while their switch is on, and the GUI tools always (`gui_tools.rs`).
pub fn available_host_tools() -> Vec<crate::agent::ToolSchema> {
    let mut tools = INSTANCES
        .relock()
        .values()
        .find(|ctl| ctl.host.state().enabled && !ctl.native_tools().is_empty())
        .map_or_else(Vec::new, |ctl| ctl.native_tools().to_vec());
    tools.extend(available_gui_tools());
    tools
}

pub fn native_lane(
    lane: &str,
    backend: crate::agent::BackendId,
    session: Option<&str>,
) -> Option<(AgentControl, ControlTab)> {
    let instances = INSTANCES.relock();
    let mut owners = instances.values().flat_map(|control| {
        let state = control.host.state();
        state
            .tabs
            .iter()
            .filter(|tab| {
                state.enabled
                    && !tab.viewing
                    && tab.device.is_none()
                    && tab.status.is_up()
                    && tab.backend.unwrap_or(crate::agent::BackendId::Omp) == backend
                    && tab.lane_tab.as_deref() == Some(lane)
                    && tab
                        .session_path
                        .as_deref()
                        .is_some_and(|path| session.is_none_or(|wanted| wanted == path))
            })
            .map(|tab| (control.clone(), tab.clone()))
            .collect::<Vec<_>>()
    });
    let owner = owners.next()?;
    owners.next().is_none().then_some(owner)
}

impl AgentControl {
    /// Recovered display-only relationships for local, visible session holders.
    pub(crate) fn restored_sidebar_families(&self) -> Vec<(String, Option<String>)> {
        let state = self.host.state();
        let calls = self.calls();
        let openers = calls
            .as_deref()
            .map(CallJournal::local_tab_openers)
            .unwrap_or_default();
        state
            .tabs
            .iter()
            .filter(|tab| tab.device.is_none() && !tab.viewing && !tab.hidden)
            .filter_map(|tab| {
                let path = tab.session_path.as_deref()?;
                let parent = if tab.opened_by_session.is_none()
                    && !tab.session_moved
                    && state.parent_of(&tab.tab_id).is_none()
                {
                    super::journal::call_journal::recorded_opener(
                        &openers,
                        std::iter::once(tab.tab_id.as_str())
                            .chain(tab.former_ids.iter().map(String::as_str)),
                    )
                    .filter(|parent| *parent != path)
                } else {
                    None
                };
                Some((path.to_owned(), parent.map(str::to_owned)))
            })
            .collect()
    }

    pub fn native_worker(&self, tab: &ControlTab) -> bool {
        let assignment = self
            .items()
            .bound_worker(Some(&tab.tab_id), tab.session_path.as_deref())
            .map(|(id, generation)| (id.to_owned(), generation));
        assignment.is_some_and(|(id, generation)| self.holds_item(tab, &id, generation))
    }

    pub fn worker_revoked(&self, tab: &ControlTab) -> bool {
        self.revoked(tab, tab.session_path.as_deref())
    }

    fn revoked(&self, tab: &ControlTab, session: Option<&str>) -> bool {
        self.revocations
            .contains(tab.device.as_deref(), &tab.tab_id, session)
    }

    pub fn native_tools(&self) -> &[crate::agent::ToolSchema] {
        self.native_tools.get().map_or(&[], Vec::as_slice)
    }

    pub async fn native_tool(
        &self,
        tab: &str,
        lane: &str,
        session: &str,
        call: &crate::agent::ToolInvocation,
    ) -> ToolOutcome {
        let state = match self.host.fresh().await {
            Ok(state) => state,
            Err(error) => return outcome_of(&call.name, &error),
        };
        if !state.tabs.iter().any(|t| {
            t.tab_id == tab
                && t.device.is_none()
                && !t.viewing
                && t.status.is_up()
                && t.lane_tab.as_deref() == Some(lane)
                && t.session_path.as_deref() == Some(session)
        }) {
            return outcome_of(&call.name, &Fail::Tool(TAB_GONE.to_owned()));
        }
        self.run(
            tab,
            &call.name,
            call.arguments.clone(),
            Some(CallId {
                id: call.call_id.clone(),
                resent: false,
                local_session: Some(session.to_owned()),
            }),
        )
        .await
    }
}

/// The live service that owns this profile's item journal, including its bots and paired-host views.
pub(crate) fn for_items_file(file: &std::path::Path) -> Option<AgentControl> {
    let controls: Vec<_> = INSTANCES.relock().values().cloned().collect();
    controls
        .into_iter()
        .find(|control| control.items().stored_at(file))
}

pub fn instance(port: u64) -> Result<AgentControl, Fault> {
    INSTANCES.relock().get(&port).cloned().ok_or_else(|| {
        Fault::new(
            "no_instance",
            format!("no agent-control service on port {port}"),
        )
    })
}

#[cfg(any(test, feature = "test-support"))]
pub fn test_register(port: u64, control: AgentControl) {
    INSTANCES.relock().insert(port, control);
}

#[cfg(any(test, feature = "test-support"))]
pub fn test_unregister(port: u64) {
    INSTANCES.relock().remove(&port);
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Audience {
    local: bool,
    peer: bool,
}

/// The control tools (behind their switch) and the GUI tools (always offered) a service serves. `momo_ui` goes with
/// the GUI tools whatever list main named it in: an inline card is the chat's own UI on every backend, not a control
/// action, so turning the control tools off must not take it away (`gui_tools.rs`).
fn split_host_tools(
    host_tools: Vec<crate::agent::ToolSchema>,
    gui_tools: Vec<crate::agent::ToolSchema>,
) -> (Vec<crate::agent::ToolSchema>, Vec<crate::agent::ToolSchema>) {
    // An older host may supply the former name in either list. Advertise only the local, current schema.
    let is_a2ui = |tool: &crate::agent::ToolSchema| crate::agent::tools::is_momo_ui(&tool.name);
    let host: Vec<_> = host_tools
        .into_iter()
        .filter(|tool| !is_a2ui(tool))
        .collect();
    let mut gui: Vec<_> = gui_tools
        .into_iter()
        .filter(|tool| !is_a2ui(tool))
        .collect();
    gui.push(a2ui::a2ui_tool_schema());
    (host, gui)
}

#[derive(Deserialize)]
struct OpenParams {
    #[serde(default, rename = "itemsAudience")]
    items_audience: Audience,
    #[serde(default, rename = "hostTools")]
    host_tools: Vec<crate::agent::ToolSchema>,
    #[serde(default, rename = "guiTools")]
    gui_tools: Vec<crate::agent::ToolSchema>,
    port: u64,
    state: Box<serde_json::value::RawValue>,
    #[serde(default)]
    files: Files,
    #[serde(default)]
    caps: Caps,
    #[serde(default)]
    tuning: Tuning,
    /// Main's own runtime (the sweep of the opened sessions, review pushes, redelivery); a bare service has none.
    #[serde(default)]
    runtime: Option<crate::agentctl::runtime::RuntimeConfig>,
}

async fn open(call: Call) -> Result<Reply, Fault> {
    let mut params: OpenParams = call.params()?;
    if params.runtime.is_some() {
        params
            .files
            .mail_outbox
            .get_or_insert_with(JournalFile::default);
    }
    crate::server::on_pool(
        move || {
            let port = Port::<HostState>::open_raw(&call.events, params.port, &params.state)?;
            start(params, port, None)
        },
        "Cannot open agent control",
    )
    .await??;
    Reply::json(&())
}

// Serialize the ownership handoff for each port without holding INSTANCES
// during SQLite close or open. Control requests never acquire these locks.
fn lifecycle(id: u64) -> MutexGuard<'static, ()> {
    static PORTS: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];
    PORTS[id as usize % PORTS.len()].relock()
}

fn retire(control: &AgentControl) -> Result<(), Fault> {
    control.host.port().close();
    sessions::queue::clear_for(control);
    control
        .items()
        .retire()
        .map_err(|error| Fault::new("items_store", error.to_string()))
}

/// Both desktop owners use one set of journals, hooks, tool filters and shutdown rules.
fn start(
    params: OpenParams,
    port: Arc<Port<HostState>>,
    invoke: Option<desktop::Invoke>,
) -> Result<(), Fault> {
    let _handoff = lifecycle(params.port);
    if port.is_closed() {
        return Err(Fault::new(
            "superseded",
            "Agent control port already closed",
        ));
    }
    // Port::open has verified the connection and closed the previous port.
    // Its until_closed callback deliberately leaves a superseded entry alone.
    let previous = INSTANCES.relock().get(&params.port).cloned();
    if let Some(previous) = previous
        && let Err(error) = retire(&previous)
    {
        port.close();
        INSTANCES.relock().remove(&params.port);
        return Err(error);
    }
    let control = AgentControl::new(
        port.clone(),
        params.caps,
        &params.files,
        params.tuning,
        system_clock(),
    )
    .map_err(|error| {
        port.close();
        INSTANCES.relock().remove(&params.port);
        Fault::new(
            "items_store",
            format!("Could not open the items store: {error}"),
        )
    })?;
    if let Some(invoke) = invoke {
        control.host.port().attach(invoke);
    }
    control.items_legacy_audience(params.items_audience.local, params.items_audience.peer);
    let (host_tools, gui_tools) = split_host_tools(params.host_tools, params.gui_tools);
    let _ = control.native_tools.set(host_tools);
    let _ = control.gui_tools.set(gui_tools);
    let resume_rooms = params.runtime.is_some();
    if let Some(config) = params.runtime {
        let invalidate = || -> Box<dyn Fn() + Send + Sync> {
            let port = control.host.port().clone();
            Box::new(move || port.tell("sessionFatesChanged", &()))
        };
        control.fates().changed = Some(invalidate());
        if let Some(mut calls) = control.calls() {
            calls.pruned = Some(invalidate());
        }
        crate::agentctl::runtime::start(control.clone(), params.port, config);
    }
    let owner = Arc::downgrade(&control.0);
    INSTANCES.relock().insert(params.port, control.clone());
    if resume_rooms {
        // Recover even when the layout has no open tab and no new post arrives.
        control.schedule_rooms_settle();
    }
    let id = params.port;
    tokio::spawn(async move {
        port.until_closed().await;
        let release = move || {
            let _handoff = lifecycle(id);
            if port.is_superseded() {
                return false;
            }
            let control = INSTANCES.relock().remove_closed(id, &owner);
            if let Some(control) = control {
                let _ = retire(&control);
                return true;
            }
            false
        };
        let closed = if params.files.items.is_some() {
            tokio::task::spawn_blocking(release).await.unwrap_or(false)
        } else {
            release()
        };
        if closed {
            let _ = flush_usage().await;
        }
    });
    Ok(())
}

#[derive(Deserialize)]
struct PortParams {
    port: u64,
}

async fn flush_usage() -> Result<(), Fault> {
    tokio::task::spawn_blocking(momo_agent::usage::book::flush)
        .await
        .map_err(|err| Fault::new("usage_flush", err.to_string()))?
}

async fn close(call: Call) -> Result<Reply, Fault> {
    let params: PortParams = call.params()?;
    let retired = crate::server::on_pool(
        move || {
            let _handoff = lifecycle(params.port);
            let control = INSTANCES.relock().remove(&params.port);
            if let Some(control) = control {
                retire(&control)?;
            }
            Ok::<_, Fault>(())
        },
        "Cannot close agent control",
    )
    .await?;
    // The automatic close can already have taken the entry and still be saving.
    retired.and(flush_usage().await)?;
    Reply::json(&())
}

/// A failure as the request's fault: `tool_error` is a `ToolError` (the message is the agent's own), `folder_missing`
/// a `SessionFolderMissing`; any other keeps main's code, else `error`.
pub fn fault_of(error: &Fail) -> Fault {
    match error {
        Fail::Tool(_) | Fail::Deleted { .. } => Fault::new("tool_error", error.message()),
        Fail::FolderMissing { .. } => Fault::new("folder_missing", error.message()),
        Fail::Other { code, message } => Fault::new(
            code.clone().unwrap_or_else(|| "error".into()),
            message.clone(),
        ),
    }
}

#[derive(Deserialize)]
struct CallParams {
    port: u64,
    method: String,
    #[serde(default)]
    args: Value,
}

fn args_of<T: serde::de::DeserializeOwned>(value: Value, method: &str) -> Result<T, Fault> {
    serde_json::from_value(value)
        .map_err(|error| Fault::new("invalid_params", format!("{method}: {error}")))
}

fn text_arg(value: &Value, key: &str, method: &str) -> Result<String, Fault> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| Fault::new("invalid_params", format!("{method}: {key} is required")))
}

fn reply<T: serde::Serialize>(result: R<T>) -> Result<Reply, Fault> {
    match result {
        Ok(value) => Reply::json(&value),
        Err(error) => Err(fault_of(&error)),
    }
}

/// `agentControl.call {port, method, args}`: a public method of the TypeScript class by its name.
async fn call_method(call: Call) -> Result<Reply, Fault> {
    let params: CallParams = call.params()?;
    let control = instance(params.port)?;
    let (method, args) = (params.method.as_str(), params.args);
    match method {
        "run" => {
            let caller = text_arg(&args, "callerTabId", method)?;
            let tool = text_arg(&args, "tool", method)?;
            let call_id: Option<CallId> = match args.get("call") {
                Some(Value::Null) | None => None,
                Some(value) => Some(args_of(value.clone(), method)?),
            };
            let given = args.get("args").cloned().unwrap_or(Value::Null);
            Reply::json(&control.run(&caller, &tool, given, call_id).await)
        }
        "peerItemReceipt" => {
            let peer = text_arg(&args, "peer", method)?;
            let tab = text_arg(&args, "tab", method)?;
            reply(control.peer_receipt(&peer, &tab, args_of(args["step"].clone(), method)?))
        }
        // The execution host reads a file of a peer's managed worker for the item owner (`host.item.artifact`).
        "pairedArtifactExport" => {
            let peer = text_arg(&args, "peer", method)?;
            let tab = text_arg(&args, "tab", method)?;
            let path = text_arg(&args, "path", method)?;
            let offset = args["offset"].as_u64().unwrap_or(0);
            let length = args["length"]
                .as_u64()
                .unwrap_or(crate::remotebytes::artifact::ARTIFACT_CHUNK_BYTES);
            let authorized = || {
                let state = control.host.state();
                if !state.enabled {
                    return fail("Agent control is disabled.");
                }
                control
                    .peer_receipts
                    .relock()
                    .artifact_root(&peer, &tab, |p| paired_item::tombstoned(&state, p, None))
            };
            let (_, root) = authorized().map_err(|e| fault_of(&e))?;
            let read = tokio::task::spawn_blocking(move || {
                crate::remotebytes::artifact::export(&root, &path, offset, length)
            })
            .await
            .map_err(|error| Fault::new("internal", error.to_string()))?;
            // Deletion or retirement during the blocking read also revokes access.
            let (effect, _) = authorized().map_err(|e| fault_of(&e))?;
            reply(read.map_err(paired_artifacts::refused).map(|read| {
                use base64::Engine;
                json!({
                    "item": effect.item, "generation": effect.generation, "effectKey": effect.effect_key,
                    "size": read.size, "sha256": read.sha256, "offset": read.offset,
                    "dataBase64": base64::engine::general_purpose::STANDARD.encode(read.bytes),
                })
            }))
        }
        // A paired device reads an artifact this computer shared with it (`host.artifacts.read`).
        "pairedArtifactRead" => reply(control.read_shared_artifact(
            &text_arg(&args, "device", method)?,
            &text_arg(&args, "id", method)?,
        )),
        "ownerGrantsPeerItem" => {
            let check: paired_item::Check = args_of(args["check"].clone(), method)?;
            let allowed = control.owner_grants(
                &text_arg(&args, "device", method)?,
                &text_arg(&args, "tab", method)?,
                &check,
            );
            Reply::json(
                &json!({"allowed":allowed,"mailKey":check.mail.filter(|_| allowed).map(|m| m.key)}),
            )
        }
        "acceptItemOpen" => reply(control.accept_item_open(
            &text_arg(&args, "callerTabId", method)?,
            &args_of(args["effect"].clone(), method)?,
            &text_arg(&args, "tabId", method)?,
        )),
        "personClosedChildren" => {
            let fates = control.fates();
            let calls = control.calls();
            Reply::json(&fates.person_closed_children(calls.as_deref()))
        }
        "restoredSidebarFamilies" => Reply::json(&control.restored_sidebar_families()),
        "childAsked" => reply(
            control
                .child_asked(
                    &text_arg(&args, "openerTabId", method)?,
                    &text_arg(&args, "childTabId", method)?,
                    &text_arg(&args, "requestId", method)?,
                )
                .await,
        ),
        "released" => {
            let session: Option<ReleasedSession> = match args.get("session") {
                Some(Value::Null) | None => None,
                Some(value) => Some(args_of(value.clone(), method)?),
            };
            // The note to its opener, when there is one, reaches main before the call answers.
            if let Some(told) =
                control.released(&text_arg(&args, "tabId", method)?, session.as_ref())
            {
                let _ = told.await;
            }
            Reply::json(&())
        }
        "childAskClosed" => {
            control
                .child_ask_closed(
                    &text_arg(&args, "openerTabId", method)?,
                    &text_arg(&args, "childTabId", method)?,
                    &text_arg(&args, "requestId", method)?,
                    args.get("choice").and_then(Value::as_str),
                )
                .await;
            Reply::json(&())
        }
        "lookupTarget" => reply(
            control
                .lookup_target(
                    &text_arg(&args, "callerTabId", method)?,
                    args.get("session").and_then(Value::as_str),
                )
                .await,
        ),
        "openTarget" => reply(
            control
                .open_target(
                    &text_arg(&args, "callerTabId", method)?,
                    &text_arg(&args, "session", method)?,
                )
                .await,
        ),
        "personTyped" => {
            // The note this may send reaches main before the call answers (main does not wait on it).
            if let Some(told) = control.person_typed(&text_arg(&args, "tabId", method)?) {
                let _ = told.await;
            }
            Reply::json(&())
        }
        "redeliverSends" => reply(control.redeliver_sends().await),
        "reviewItems" => reply(
            control
                .review_items(&text_arg(&args, "callerTabId", method)?)
                .await,
        ),
        "review" => reply(
            control
                .review(&text_arg(&args, "callerTabId", method)?)
                .await,
        ),
        "familyEdits" => reply(
            control
                .family_edits(
                    &text_arg(&args, "callerTabId", method)?,
                    args.get("since").and_then(Value::as_f64),
                )
                .await,
        ),
        "liveReview" => {
            let only: Option<Vec<String>> = match args.get("only") {
                Some(Value::Null) | None => None,
                Some(value) => Some(args_of(value.clone(), method)?),
            };
            reply(
                control
                    .live_review(
                        &text_arg(&args, "callerTabId", method)?,
                        args.get("last").cloned().unwrap_or(Value::Null),
                        only,
                    )
                    .await,
            )
        }
        // A quiet note into a session file on this computer (a schedule's result, a bot's notice): one per text.
        "noteSession" => {
            control
                .note_session(
                    &text_arg(&args, "sessionPath", method)?,
                    &text_arg(&args, "text", method)?,
                )
                .await;
            Reply::json(&())
        }
        // The owner's own change to the bots or their items (`BotsRequest`, Settings and the Bots page): the state after.
        "bots" => reply(control.bots_command(args).await),
        "botLaunchFor" => Reply::json(&control.bot_launch_for(&text_arg(&args, "cwd", method)?)),
        "botsCached" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Cached {
                device: String,
                #[serde(default)]
                legacy: bool,
            }
            let Cached { device, legacy } = args_of(args, method)?;
            Reply::json(&control.across().copies.cached(&device, legacy))
        }
        "itemsLegacyAudience" => {
            let Audience { local, peer } = args_of(args, method)?;
            control.items_legacy_audience(local, peer);
            Reply::json(&serde_json::json!({}))
        }
        "itemsChange" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Change {
                device: Value,
                request: Value,
            }
            let Change { device, request } = args_of(args, method)?;
            reply(control.items_change(device, request).await)
        }
        "itemsChangeFrom" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Change {
                request: Value,
            }
            let Change { request } = args_of(args, method)?;
            reply(control.items_change_from(&request).await)
        }
        "itemsQuery" | "itemsQueryFrom" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Read {
                request: Value,
            }
            let Read { request } = args_of(args, method)?;
            if method == "itemsQueryFrom" {
                reply(control.items_answer_from(&request).await)
            } else {
                reply(control.items_query(request).await)
            }
        }
        // A paired device asks for a bot's home chat by name (`host.bots.home`).
        "botHome" => reply(
            control
                .message_bot_home(
                    &text_arg(&args, "name", method)?,
                    &text_arg(&args, "device", method)?,
                    args.get("deviceName").and_then(Value::as_str),
                    args.get("fromBot").and_then(Value::as_bool) == Some(true),
                )
                .await,
        ),
        // A paired device's change to one of this computer's bots (`host.bots.command`): this computer's copy after it.
        "botsFrom" => reply(
            control
                .bots_from(
                    args.get("request").cloned().unwrap_or(Value::Null),
                    args.get("device").and_then(Value::as_str).unwrap_or(""),
                    args.get("deviceName")
                        .and_then(Value::as_str)
                        .unwrap_or("A paired computer"),
                    args.get("createKey").and_then(Value::as_str),
                )
                .await,
        ),
        "botPeerCreated" => reply(
            control
                .bots()
                .peer_created(
                    &text_arg(&args, "device", method)?,
                    &text_arg(&args, "createKey", method)?,
                )
                .map_err(fail::Fail::Tool),
        ),
        "botPeerCandidate" => Reply::json(&control.peer_home_candidate(&args_of(args, method)?)),
        "botPeerObserve" => reply(control.observe_peer_home(&args_of(args, method)?)),
        "botPeerReceipt" | "botPeerLimited" => {
            let limited = method == "botPeerLimited";
            let journaled =
                !limited && args.get("journaled").and_then(Value::as_bool) == Some(true);
            let id = text_arg(&args, "id", method)?;
            reply(control.settle_peer_home(&args_of(args, method)?, &id, journaled, limited))
        }
        // This computer's bots as its paired devices get them (`host.bots.list`).
        "botsShare" => Reply::json(&control.bots_share()),
        // What main heard of a paired host's bots: a copy, a change of it, its link, or that it is no longer paired.
        "botsRemote" => Reply::json(&control.bots_remote(&args)),
        // A paired host's bot posted in one of this computer's groups (`host.bots.roomPost`).
        "botsRoomPost" => reply(control.bots_room_post(&args).await),
        "autoClose" => reply(
            control
                .auto_close(&text_arg(&args, "callerTabId", method)?)
                .await,
        ),
        other => Err(Fault::new(
            "no_method",
            format!("agentControl.call: no method {other}"),
        )),
    }
}

pub fn register(registry: &mut Registry) {
    registry.add("agentControl.open", |call| Box::pin(open(call)));
    registry.add("agentControl.call", |call| Box::pin(call_method(call)));
    registry.add("agentControl.close", |call| Box::pin(close(call)));
}

#[cfg(test)]
#[tokio::test]
async fn decision_trace_is_lazy_and_shared_only_by_clones_of_one_service() {
    let create = || {
        let (port, _) = tests::port_for(json!({}));
        AgentControl::new(
            port,
            Caps::default(),
            &Files::default(),
            Tuning::default(),
            system_clock(),
        )
        .unwrap()
    };
    let control = create();
    let worker = control.clone();
    worker.trace_decision(|| panic!("disabled trace must skip the producer"));
    assert!(control.decision_trace_since(0).is_empty());
    control.enable_decision_trace();
    for _ in 0..257 {
        worker.trace_decision(|| Decision::Memory { distilled: false });
    }
    worker.enable_decision_trace();
    let rows = control.decision_trace_since(0);
    assert_eq!(rows.len(), 256);
    assert_eq!(rows[0].sequence, 2);
    assert_eq!(control.decision_trace_since(256)[0].sequence, 257);
    assert!(worker.decision_trace_since(257).is_empty());
    let other = create();
    other.enable_decision_trace();
    assert!(other.decision_trace_since(0).is_empty());
    other.host.port().close();
    control.host.port().close();
}

#[cfg(test)]
#[test]
fn closing_the_service_drains_the_hubs_pending_book() {
    use momo_agent::usage::book::{BOOK_FILE, book_for_dir};
    let dir = tempfile::tempdir().unwrap();
    let hub = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let core = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    hub.block_on(async {
        let book = book_for_dir(dir.path());
        book.record_assignment("a", 44);
        book.record_assignment("a", 45);
    });
    core.block_on(flush_usage()).unwrap();
    let contents = std::fs::read(dir.path().join(BOOK_FILE)).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&contents).unwrap()["assignments"]["a"],
        45
    );
    drop(hub);
}

/// `AgentMessage`s of a session, as the compare and the autoClose read them (kept so a family names one type).
pub type Transcript = Vec<AgentMessage>;

pub fn promote_item_session(file: &std::path::Path, old: &str, new: &str) {
    if let Some(control) = for_items_file(file) {
        control.promote_local_session(old, new);
    }
}

impl AgentControl {
    /// Only the installed replacement lane and a provider confirming a provisional
    /// handle move a conversation. A new session in the same tab does not.
    pub fn promote_local_session(&self, old: &str, new: &str) {
        if old.is_empty() || new.is_empty() || old == new {
            return;
        }
        self.promote_skill_session(old, new);
        if let Some(outbox) = &self.send_outbox {
            outbox.promote_local_session(old, new);
        }
        if let Some(outbox) = self.host.outbox() {
            outbox.promote_local_session(old, new);
        }
        let items_changed = match self.items().promote_local_session(old, new) {
            Ok(changed) => changed,
            Err(error) => {
                eprintln!("[items] could not update worker address: {error}");
                false
            }
        };
        if let Err(error) = self.items().move_questions(old, new) {
            eprintln!("[items] a moved chat's ended questions keep its old address: {error}");
        }
        // A memory upkeep's hold on the chat moves before the run waking it, so its lookups and its release agree.
        self.promote_turn_scope(old, new);
        if let Ok(runtime) = crate::agentctl::runtime::runtime_of(self.host.port().id()) {
            runtime.promote_session(old, new);
        }
        // A routine waking this chat, or sending its results here, wakes the chat it moved to.
        let schedules = self.bots().schedules_file();
        if let Ok(file) = schedules
            && let Err(error) = crate::schedules::move_wake_session(&file, old, new)
        {
            eprintln!("[schedules] could not move routines to the switched chat: {error}");
        }
        let mut bots = self.bots();
        let owners: Vec<_> = bots
            .all()
            .iter()
            .filter(|b| {
                b.workers
                    .iter()
                    .any(|w| w.device.is_none() && w.session == old)
            })
            .map(|b| b.id.clone())
            .collect();
        let mut bots_changed = false;
        for id in owners {
            match bots.change_peer(&id, |b| {
                for w in &mut b.workers {
                    if w.device.is_none() && w.session == old {
                        w.session = new.into();
                    }
                }
            }) {
                Ok(()) => bots_changed = true,
                Err(error) => eprintln!("[bots] could not update worker address: {error}"),
            }
        }
        drop(bots);
        if bots_changed {
            self.bots_changed();
        } else if items_changed {
            self.items_changed(false);
        }
    }
}

pub fn stopping_worker_tags() -> HashSet<String> {
    let mut tags = HashSet::new();
    for snapshot in LIVE_REVOCATIONS.reread().iter() {
        snapshot.extend_stopping(&mut tags);
    }
    tags
}

#[cfg(test)]
#[tokio::test]
async fn journal_boundary_reopening_the_same_port_releases_the_disk_store() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("items.json");
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let events = crate::server::test_events(&tx);
    let id = 96778;
    let request = || Call {
        params: serde_json::value::to_raw_value(
            &json!({"port":id,"state":{},"files":{"items":file}}),
        )
        .unwrap(),
        bin: None,
        scope: crate::server::Scope::detached(),
        events: events.clone(),
    };
    open(request()).await.unwrap();
    let stale = instance(id).unwrap();
    let item = json!({
        "id":"i", "bot":"b", "session":"s", "title":"kept", "status":"working", "number":1
    });
    stale
        .items()
        .add(serde_json::from_value(item.clone()).unwrap())
        .unwrap();
    open(request())
        .await
        .expect("same owner can reopen its board");
    assert!(stale.host.port().is_closed());
    assert!(
        stale
            .items()
            .add(serde_json::from_value(item).unwrap())
            .is_err()
    );
    tokio::task::yield_now().await;
    assert!(instance(id).unwrap().items().get("i").is_some());
    close(request()).await.unwrap();
    drop(Items::new(Some(file)).unwrap());
}

#[cfg(test)]
#[tokio::test]
async fn revocation_is_visible_before_the_next_transaction_on_the_same_guard() {
    let (port, _lines) = tests::port_for(json!({}));
    let id = port.id();
    let tag = format!("test-publish-{id}");
    let ctl = AgentControl::new(
        port,
        Caps::default(),
        &Files::default(),
        Tuning::default(),
        system_clock(),
    )
    .unwrap();
    test_register(id, ctl.clone());
    let mut items = ctl.items();
    items
        .add(
            serde_json::from_value(json!({
                "id":"i","bot":"b","session":"s","title":"task","status":"working","number":1,
                "work":{"generation":1,"requestedBy":"s","effectKey":"e","processTag":tag,
                        "acceptedTab":"worker","session":"original"}
            }))
            .unwrap(),
        )
        .unwrap();
    items
        .change("i", |row| row.work.as_mut().unwrap().revoked = true)
        .unwrap();
    let mut published = false;
    items.before_item_commit(|| published = stopping_worker_tags().contains(&tag));
    items
        .change("i", |row| row.work.as_mut().unwrap().released = true)
        .unwrap();
    let released = !stopping_worker_tags().contains(&tag);
    items
        .change("i", |row| row.work.as_mut().unwrap().released = false)
        .unwrap();
    drop(items);
    assert!(stopping_worker_tags().contains(&tag));
    let (new_port, _lines) = tests::port_for(json!({}));
    let replacement = AgentControl::new(
        new_port,
        Caps::default(),
        &Files::default(),
        Tuning::default(),
        system_clock(),
    )
    .unwrap();
    test_register(id, replacement.clone());
    assert!(!stopping_worker_tags().contains(&tag));
    assert!(
        INSTANCES
            .relock()
            .remove_closed(id, &Arc::downgrade(&ctl.0))
            .is_none()
    );
    assert!(Arc::ptr_eq(&instance(id).unwrap().0, &replacement.0));
    test_unregister(id);
    replacement.host.port().close();
    ctl.host.port().close();
    assert!(!stopping_worker_tags().contains(&tag));
    assert!(published, "the next transaction hid a committed revocation");
    assert!(released);
}

#[cfg(test)]
#[tokio::test]
async fn items_wal_stop_checks_do_not_queue_behind_an_item_commit() {
    let dir = tempfile::tempdir().unwrap();
    let files = Files {
        items: Some(dir.path().join("items.json")),
        ..Default::default()
    };
    let (port, _lines) = tests::port_for(json!({}));
    let id = port.id();
    let tag = format!("test-stopping-{id}");
    let ctl = AgentControl::new(
        port,
        Caps::default(),
        &files,
        Tuning::default(),
        system_clock(),
    )
    .unwrap();
    let row = serde_json::from_value(json!({
        "id":"i","bot":"b","session":"s","title":"task","status":"working","number":1,
        "work":{"generation":1,"requestedBy":"s","effectKey":"e","processTag":tag,
                "acceptedTab":"worker","session":"original"}
    }))
    .unwrap();
    ctl.items().add(row).unwrap();
    test_register(id, ctl.clone());
    assert!(!stopping_worker_tags().contains(&tag));
    ctl.items()
        .change("i", |row| row.work.as_mut().unwrap().revoked = true)
        .unwrap();
    let tab: ControlTab = serde_json::from_value(json!({
        "tabId":"worker","status":"ready","sessionPath":"original"
    }))
    .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut observed = None;
    ctl.items().before_item_commit(|| {
        let reader = ctl.clone();
        let tab = tab.clone();
        std::thread::spawn(move || {
            tx.send((stopping_worker_tags(), reader.worker_revoked(&tab)))
                .unwrap()
        });
        // A watchdog for a deadlock. The reader must finish before the writer is allowed to commit.
        observed = rx.recv_timeout(Duration::from_secs(3)).ok();
    });
    ctl.items().set_fail_writes(true).unwrap();
    let release = |row: &mut crate::agentctl::journal::items::ItemRecord| {
        row.work.as_mut().unwrap().released = true;
    };
    assert!(ctl.items().change("i", release).is_err());
    assert!(stopping_worker_tags().contains(&tag));
    ctl.items().set_fail_writes(false).unwrap();
    ctl.items().change("i", release).unwrap();
    assert!(!stopping_worker_tags().contains(&tag));
    // Release completes teardown, but the lease of this exact conversation remains revoked.
    for session in [None, Some("original"), Some("other")] {
        let mut tab = tab.clone();
        tab.session_path = session.map(str::to_owned);
        let expected = session != Some("other");
        assert_eq!(ctl.worker_revoked(&tab), expected);
        assert_eq!(
            ctl.items().revoked_worker(None, "worker", session),
            expected
        );
    }
    test_unregister(id);
    ctl.host.port().close();
    let (stopping, revoked) = observed.expect("reader blocked on commit");
    assert!(stopping.contains(&tag));
    assert!(revoked);
}

/// Number of active local worker/session lanes running on this host (minimum 1), used to divide build/memory budgets.
pub fn active_host_workers() -> usize {
    let controls: Vec<_> = INSTANCES.relock().values().cloned().collect();
    let mut active_tabs = HashSet::new();
    for ctl in &controls {
        let state = ctl.host.state();
        for tab in &state.tabs {
            if tab.viewing || tab.device.is_some() {
                continue;
            }
            let running = tab.busy
                || matches!(
                    tab.status,
                    types::TabStatus::Running | types::TabStatus::Starting
                );
            let unsettled_worker = tab.opened_by_session.is_some()
                && tab.status.is_up()
                && !ctl.dispatches_settled(&tab.tab_id, true);
            if running || unsettled_worker {
                active_tabs.insert(tab.tab_id.clone());
            }
        }
    }
    active_tabs
        .len()
        .max(crate::procs::live_cli::live_lane_count())
        .max(1)
}

/// Use the local worker binding, never words from a brief or a checkout name.
pub(crate) fn blocking_checks(tag: &str) -> bool {
    let controls: Vec<_> = INSTANCES.relock().values().cloned().collect();
    controls.iter().any(|ctl| {
        let state = ctl.host.state();
        state.tabs.iter().any(|tab| {
            !tab.viewing
                && tab.device.is_none()
                && tab.process_tag.as_deref() == Some(tag)
                && ctl.worker_blocks_work(tab)
        })
    })
}

/// Workers running on this computer, for the host worker budget (`sessions::queue`): tabs another session's agent
/// opened that are starting, working or still owe their opener a report, plus opens admitted and not a tab yet. A
/// worker that reported and idles holds no slot (#146 puts it to sleep).
pub fn host_worker_load() -> usize {
    let controls: Vec<_> = INSTANCES.relock().values().cloned().collect();
    sessions::queue::worker_load(controls.iter().flat_map(AgentControl::busy_workers))
}

impl AgentControl {
    /// This service's share of `host_worker_load`: the tabs it counts as workers holding a slot.
    pub(crate) fn busy_workers(&self) -> Vec<String> {
        let state = self.host.state();
        state
            .tabs
            .iter()
            .filter(|tab| !tab.viewing && tab.device.is_none() && tab.opened_by_session.is_some())
            .filter(|tab| tab.status.is_up() || tab.status == types::TabStatus::Starting)
            .filter(|tab| tab.busy || !self.dispatches_settled(&tab.tab_id, true))
            .map(|tab| tab.tab_id.clone())
            .collect()
    }
}

/// The host MCP scope of the bot whose folder `cwd` is (`BotRecord::host_mcp`: `None` = every server), or `None` outside
/// every bot's folder: a non-OMP chat of a bot gets only the person's omp MCP servers its owner allows
/// (`agent::user_mcp`), as an omp chat does (`MOMO_BOT_HOST_MCP`).
pub fn bot_host_mcp(cwd: &str) -> Option<Option<Vec<String>>> {
    bot_setting(cwd, |bot| bot.host_mcp.clone())
}

/// A replacement process has no initial bot grant. A saved chat can still receive the
/// restricted restart credential. The request itself rechecks the active host binding.
pub(crate) fn registered_bot_chat(cwd: &str, session: &str) -> bool {
    bot_setting(cwd, |bot| bot.moving.is_none() && bot.has_session(session)).unwrap_or(false)
}

/// A restored chat or replacement backend may have no fresh bot grant. As for the OMP launch
/// flags, resolve the owner's choice on the host by folder, never from a viewer's snapshot.
pub(crate) fn bot_chat_approval(cwd: &str) -> Option<String> {
    bot_setting(cwd, |bot| bot.chat_approval.clone()).flatten()
}

/// The model a bot's new chat on `backend` starts with, and what a group's pick says beside it.
pub(crate) fn bot_chat_model(
    cwd: &str,
    backend: crate::agent::BackendId,
) -> Option<(String, crate::agentctl::journal::bots::GroupModel)> {
    bot_setting(cwd, |bot| {
        if bot.backend.is_some_and(|configured| configured != backend) {
            return None;
        }
        let model = bot
            .model
            .as_deref()
            .and_then(crate::agent::concrete_model)?;
        Some((
            model.to_owned(),
            bot.group_model.clone().unwrap_or_default(),
        ))
    })
    .flatten()
}

fn bot_setting<T>(cwd: &str, read: impl Fn(&BotRecord) -> T) -> Option<T> {
    let controls: Vec<_> = INSTANCES.relock().values().cloned().collect();
    controls
        .iter()
        .find_map(|ctl| ctl.bots().of_folder(cwd).map(&read))
}

pub fn revoked_native_session(lane: &str, session: Option<&str>) -> bool {
    let controls: Vec<_> = INSTANCES.relock().values().cloned().collect();
    controls.iter().any(|ctl| {
        ctl.host.state().tabs.iter().any(|t| {
            !t.viewing
                && t.device.is_none()
                && t.lane_tab.as_deref() == Some(lane)
                && ctl.revoked(t, session.or(t.session_path.as_deref()))
        })
    })
}

pub fn launch_assignment(
    file: &std::path::Path,
    tab: Option<&str>,
    session: Option<&str>,
) -> Option<(String, u64)> {
    let find = |store: &crate::agentctl::journal::items::Items| {
        store
            .bound_worker(tab, session)
            .map(|(id, generation)| (id.to_owned(), generation))
    };
    for control in INSTANCES.relock().values() {
        let store = control.items();
        if store.stored_at(file) {
            return find(&store);
        }
    }
    // A layout can restore its first tab before main has registered agent control.
    let store = crate::agentctl::journal::items::Items::new(Some(file.into())).ok()?;
    find(&store)
}

impl AgentControl {
    fn worker_lease(&self, pid: u32, item: &str, generation: u64, session: &str) -> Option<bool> {
        let state = self.host.state();
        let mut tabs = state.tabs.iter().filter(|tab| tab.omp_pid == Some(pid));
        let tab = tabs.next()?;
        Some(
            state.enabled
                && tabs.next().is_none()
                && tab.device.is_none()
                && tab.session_path.as_deref() == Some(session)
                && self.holds_item(tab, item, generation),
        )
    }
}

/// Only the core's live bridge lane supplies the process id. A copied path or a peer's tab is not a lease.
pub fn permits_item_tool(pid: u32, check: &paired_item::Check) -> bool {
    let instances = INSTANCES.relock();
    let mut matches = instances.values().filter_map(|ctl| {
        ctl.worker_lease(pid, &check.item, check.generation, &check.session)
            .map(|held| held && ctl.mail_granted(check, None))
    });
    matches.next() == Some(true) && matches.next().is_none()
}
