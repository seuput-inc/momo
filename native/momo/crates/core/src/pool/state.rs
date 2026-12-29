//! The pool's data: what the TypeScript kept in `PoolEntry` and in `SidecarPool`'s maps, minus the handles main holds
//! (the sidecars, the windows, the hosted views and the full-channel forwarders; they cross as ids).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use serde_json::{Map, Value, json};

use super::AutoCloseTurn;
use super::omap::OMap;
use super::run::Tracking;
use super::split::SplitLayout;
use crate::agent::{BackendId, ResumeHandle};
use crate::agentctl::service::host::canonical_local_path_key;
use crate::hub::Out;
use crate::server::Fault;

pub(super) type R<T> = Result<T, Fault>;

pub(super) fn fault(code: &'static str, message: impl Into<String>) -> Fault {
    Fault::new(code, message)
}

/// How many report ids a tab keeps of each kind; the newest stay.
const TAB_MAIL_KEPT: usize = 512;

/// Report ids a chat took that its current session's journal may not answer for, so the outbox's next pass, which
/// sends a report again until the receiving journal holds it, never starts a second turn for one (#781 review).
#[derive(Debug, Default)]
pub struct TabMail {
    /// Handed to the lane the tab has now: sent again, it goes there unmoved, and that journal answers it.
    delivered: std::collections::VecDeque<String>,
    /// Held by a session the chat left for another account or backend; the new session carries that conversation as
    /// text, so its own journal never holds them.
    left: std::collections::VecDeque<String>,
    /// Reports under way to the lane the tab has now (`MailPass`): a switch reads what that lane took once they arrived.
    in_flight: usize,
    /// Wakes a switch waiting for them (`Ctx::mail_quiet`).
    pub(super) quiet: std::sync::Arc<tokio::sync::Notify>,
    /// Wakes a report waiting for a switch to end (`Ctx::mail_admit`).
    pub(super) switched: std::sync::Arc<tokio::sync::Notify>,
}

impl TabMail {
    fn keep(list: &mut std::collections::VecDeque<String>, id: String) {
        if list.contains(&id) {
            return;
        }
        if list.len() == TAB_MAIL_KEPT {
            list.pop_front();
        }
        list.push_back(id);
    }

    pub fn delivered(&mut self, id: &str) {
        Self::keep(&mut self.delivered, id.to_owned());
    }

    /// The chat moved to a new lane and session; the one it left held `ids`.
    pub fn left_session(&mut self, ids: impl IntoIterator<Item = String>) {
        self.delivered.clear();
        for id in ids {
            Self::keep(&mut self.left, id);
        }
    }

    pub fn was_delivered(&self, id: &str) -> bool {
        self.delivered.iter().any(|kept| kept == id)
    }

    pub fn left_holds(&self, id: &str) -> bool {
        self.left.iter().any(|kept| kept == id)
    }

    /// A report sets off to the lane the tab has now.
    pub(super) fn admit(&mut self) {
        self.in_flight += 1;
    }

    /// A report that set off arrived, or failed to.
    pub(super) fn arrived(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
        if self.in_flight == 0 {
            self.quiet.notify_waiters();
        }
    }

    pub(super) fn under_way(&self) -> bool {
        self.in_flight > 0
    }
}

/// The key of a viewer in `subagentLevels`: a window by its id, a paired device's view by its handle id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LevelKey {
    Window(i64),
    View(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum StartWait {
    Queued,
    Slow(Option<String>),
}

/// The entry is the only sender. Removing this claim wakes a waiting selection
/// and invalidates any continuation still queued at the sidecar.
pub(super) struct QuotaRetry {
    pub token: u64,
    prompted: u64,
    touched: u64,
    pub live: tokio::sync::watch::Sender<()>,
}

pub(super) struct Entry {
    /// Identity: the TypeScript compared entry objects, and a tab id can come back after a release.
    pub seq: u64,
    pub tab_id: String,
    /// The canonical folder of an owned local sidecar, even before its lane opens.
    pub cwd: Option<String>,
    /// The sidecar's full last status, including failure and restart details.
    pub local_status: Option<Value>,
    /// The inbox of this exact local lane, from its open until replacement or disposal.
    pub local_lane: Option<crate::sidecar::LocalLane>,
    pub process_tag: Option<String>,
    pub checkout_peers: Vec<String>,
    /// The owner window: it spawned the tab, persists it in its layout, and closing it releases the tab.
    pub win_id: i64,
    /// Paired host deviceId the tab runs on; none = this machine.
    pub device: Option<String>,
    /// Windows besides the owner that show the tab (multi-viewer), in the order they joined.
    pub viewers: Vec<i64>,
    /// Latest `setStatus` per key, `setWidget` per key and `setTitle` (keys `status:`, `widget:`, `title`).
    pub ui_state: Option<OMap<String, Value>>,
    pub hosted_view: bool,
    /// The seed restored this handle while main was still waiting for its acquire to finish.
    pub recovering_acquire: bool,
    /// The local factory has this entry reserved but has not supplied its lane and launch gates yet.
    pub preparing: bool,
    /// Paired devices that view this tab through their own tab on this host (handle ids, in order).
    pub device_views: Vec<u64>,
    pub kind: String,
    pub placeholder: bool,
    pub unstarted: bool,
    pub worktree: Option<Value>,
    /// Dropped on setup completion or tab release. Waiters must recheck the entry.
    pub worker_setup: Option<tokio::sync::watch::Sender<()>>,
    /// This launch created the worktree and will run its exit policy.
    pub owns_worktree: bool,
    /// Opening a device tab is asynchronous. A guarded close waits on this entry's own handle.
    pub remote_handle: Option<tokio::sync::watch::Sender<Option<u64>>>,
    pub status: String,
    /// Dropped at the end of this startup or when the tab disappears.
    pub starting: Option<tokio::sync::watch::Sender<()>>,
    pub tracking: Tracking,
    /// A provider rejection is actionable only if this run ends in error.
    pub quota_notice: Option<Value>,
    /// Tool events can precede the provider error by several batches.
    pub turn_ran_tool: bool,
    /// Only a report explicitly left unprocessed can resume on a manual selection.
    pub pending_report_session: Option<u64>,
    /// Pending continuation token and the prompt/session counters at rejection.
    pub quota_retry: Option<QuotaRetry>,
    pub stopped_continuation: bool,
    pub quota_tried: Vec<crate::usage::rotation::TriedRoute>,
    /// Only a fresh role-routed delegation may change models after exhausting its siblings.
    pub worker_pool: Option<crate::usage::rotation::WorkerPool>,
    /// A confirmed process exit has its own close fence even when it interrupted an unfinished turn.
    pub terminal_close: Option<(u64, Option<super::HostCloseTurn>)>,
    pub run_across_link: bool,
    pub session_id: Option<String>,
    /// `undefined` / `null` / a name.
    pub title: Option<Option<String>>,
    /// Who set `title` on a tab of another backend (`auto`/`user`, `sidecar::auto_title`): the layout keeps it with the
    /// title, so a name typed before the backend gave the session a handle survives a restart. None for an OMP tab.
    pub title_source: Option<String>,
    pub auto_title: Option<Option<String>>,
    pub task: Option<String>,
    pub opened_by: Option<String>,
    pub opened_by_session: Option<String>,
    pub opened_by_device: Option<String>,
    /// An agent or a rule opened the tab, not the person (`momo_session_open`, a join made to reach a session held
    /// elsewhere, a relaunch's or a link's automatic reopen): it stays off the top tab strip until the person shows it,
    /// even when it has no opener to nest under.
    pub agent_opened: bool,
    /// The window keeps a background wake off its strip. Never consulted for worker privileges.
    pub background: bool,
    pub former: Option<(String, Vec<String>)>,
    pub session_file: Option<String>,
    /// Names the conversation the tab holds: another number, never used before in this pool, once it goes on in another
    /// one (`Pool::leave_session`). An account switch and a CLI naming its new conversation keep it.
    pub session_generation: u64,
    /// The tab is going on in another session (`routes/session_change.rs`).
    pub session_change: Option<super::routes::SessionChange>,
    /// Cancelled in the step the tab starts to go on in another session, and another one from there: work that must
    /// end with the session it was started for (`Ctx::close_tab`) runs in it.
    pub session_scope: crate::server::Scope,
    /// The session the tab let go of before anything named the next one.
    pub left_session: Option<String>,
    /// A Home open can be travelling to the host while its CLI names this conversation.
    pub provisional_file: Option<String>,
    /// A provider continued the live transcript under a new id (from, to). Only for
    /// display: the previous id is never an alias for session ownership or commands.
    pub continued_from: Option<(String, String)>,
    /// Execution backend for this tab (`None` defaults to `BackendId::Omp` for backward compatibility).
    pub backend: Option<BackendId>,
    /// Registered account identifier bound to this tab.
    pub account_id: Option<String>,
    /// Selected model identifier bound to this tab.
    pub model_id: Option<String>,
    /// Optional upstream sub-provider identifier bound to this tab.
    pub sub_provider: Option<String>,
    /// Backend-neutral resume handle persisted across hibernation and restarts.
    pub resume_handle: Option<ResumeHandle>,
    /// The last owned session until a replacement lane supplies its first new identity.
    pub previous_session: Option<String>,
    /// Report ids this chat took outside its current session's journal (#781 review).
    pub mail: TabMail,
    /// Page selections wait in order on this entry, even across a replacement lane.
    pub selection_queue: std::sync::Arc<tokio::sync::Mutex<()>>,
    /// True while a backend/account switch reservation is in flight for this tab (serializes concurrent switches).
    pub switching_backend: bool,
    /// Monotonic generation incremented on every backend/account switch reservation to fence late rollbacks.
    pub switch_gen: u64,
    /// R11 P1-8: The `(account, backend)` the held reservation switches to; a lane's own mirror of it may still record.
    pub switch_target: Option<(String, crate::agent::BackendId)>,
    pub awaiting_connection: bool,
    pub session_held: bool,
    pub failure: Option<Value>,
    pub start_wait: Option<StartWait>,
    pub resuming: bool,
    /// Why the tab's cut-off turn waits for the person's Continue (`off`, `crash-loop`, `failed`).
    pub cut_off: Option<String>,
    pub unsaved_prompt: Option<String>,
    /// The request the current run serves: the agent's message that started it (`note_run_message`).
    pub run_origin: Option<RunOrigin>,
    /// Only prompts admitted by agent control can identify the bot that started a turn.
    pub delegated_prompts: HashSet<String>,
    /// Where the run's prompt messages stand: the first one after `agent_start` decides `run_origin`.
    pub opening: Opening,
    pub scheduled_retry: Option<Value>,
    pub touched: u64,
    pub prompted: u64,
    pub exits: u64,
    pub omp_restart_pending: bool,
    pub extension_pending: Option<Value>,
    pub sign_ins: i64,
    pub sign_in_providers: Vec<String>,
    pub sign_in_link: Option<Value>,
    pub sign_in_callback: Option<crate::remotebytes::signin::Callback>,
    pub host_sign_ins: Option<Vec<String>>,
    pub sign_in_relay: Option<Value>,
    /// The windows whose full channel is wired (none = no window shows the tab).
    pub full: Option<Vec<i64>>,
    /// Each window's last draft report per draft command (`noteDraft`).
    pub drafts: OMap<String, OMap<i64, bool>>,
    pub subagent_levels: Option<Vec<(LevelKey, String)>>,
    /// When the person last looked at the tab (a focused window or a page in the foreground showed it; was
    /// `src/main/tab-attention.ts`), and when its last run ended (`announce_run`): a phone page restoring its done
    /// marks drops the mark of a tab seen since (`seenSinceRun`).
    pub seen_at: Option<i64>,
    pub settled_at: i64,
    /// The bot chat the tab belongs to (main's `botChat.botChatId`, or the one its layout restored): the pages read it
    /// on the tab's status and list rows.
    pub bot_chat_id: Option<String>,
    /// Only the opening peer can suppress a worker on behalf of its bot.
    pub peer_group: bool,
    pub group_suggestions_blocked: bool,
    /// Only a runtime-issued launch carries this selector. Layout labels do not.
    pub bot_chat_port: Option<u64>,
    pub catalog_identity: crate::sessions::ipc::Identity,
    /// What the tab's pushes need between frames (`page.rs`).
    pub page: super::page::PageStream,
}

impl Entry {
    pub(super) fn new(
        seq: u64,
        tab_id: String,
        win_id: i64,
        kind: String,
        status: String,
    ) -> Entry {
        Entry {
            seq,
            tab_id,
            cwd: None,
            local_status: None,
            local_lane: None,
            process_tag: None,
            checkout_peers: Vec::new(),
            win_id,
            device: None,
            viewers: Vec::new(),
            ui_state: None,
            hosted_view: false,
            recovering_acquire: false,
            preparing: false,
            device_views: Vec::new(),
            kind,
            placeholder: false,
            unstarted: false,
            worktree: None,
            worker_setup: None,
            owns_worktree: false,
            remote_handle: None,
            status,
            starting: None,
            tracking: Tracking::default(),
            quota_notice: None,
            turn_ran_tool: false,
            pending_report_session: None,
            quota_retry: None,
            stopped_continuation: false,
            quota_tried: Vec::new(),
            worker_pool: None,
            terminal_close: None,
            run_across_link: false,
            session_id: None,
            title: None,
            title_source: None,
            auto_title: None,
            task: None,
            opened_by: None,
            opened_by_session: None,
            opened_by_device: None,
            agent_opened: false,
            background: false,
            former: None,
            session_file: None,
            session_generation: seq,
            session_change: None,
            session_scope: crate::server::Scope::detached(),
            left_session: None,
            provisional_file: None,
            continued_from: None,
            backend: None,
            account_id: None,
            model_id: None,
            sub_provider: None,
            resume_handle: None,
            previous_session: None,
            mail: TabMail::default(),
            selection_queue: Default::default(),
            switching_backend: false,
            switch_gen: 0,
            switch_target: None,
            awaiting_connection: false,
            session_held: false,
            failure: None,
            start_wait: None,
            resuming: false,
            cut_off: None,
            unsaved_prompt: None,
            run_origin: None,
            delegated_prompts: HashSet::new(),
            opening: Opening::Closed,
            scheduled_retry: None,
            touched: 0,
            prompted: 0,
            exits: 0,
            omp_restart_pending: false,
            extension_pending: None,
            sign_ins: 0,
            sign_in_providers: Vec::new(),
            sign_in_link: None,
            sign_in_callback: None,
            host_sign_ins: None,
            sign_in_relay: None,
            full: None,
            drafts: OMap::default(),
            subagent_levels: None,
            seen_at: None,
            settled_at: 0,
            bot_chat_id: None,
            peer_group: false,
            group_suggestions_blocked: false,
            bot_chat_port: None,
            catalog_identity: Default::default(),
            page: super::page::PageStream::default(),
        }
    }

    /// Spawn, seed and the mirror's fenced status feed supply the same local facts.
    pub(super) fn sync_local_status(&mut self, facts: &Value) {
        if !self.is_starting() {
            self.starting = None;
        }
        if self.device.is_none() && !self.hosted_view {
            if let Some(cwd) = facts["cwd"].as_str() {
                self.cwd = Some(cwd.to_owned());
            }
            self.local_status = facts
                .get("statusPayload")
                .filter(|v| v.is_object())
                .cloned();
            // A refusal before the lane exists has no later status event. Keep its
            // code for the account picker and peers, including restored, asleep tabs.
            if self.status == "error" {
                if let Some(failure) = self
                    .local_status
                    .as_ref()
                    .map(|status| &status["failure"])
                    .filter(|failure| {
                        failure["code"]
                            .as_str()
                            .is_some_and(|code| !code.is_empty())
                    })
                {
                    self.failure.get_or_insert_with(|| failure.clone());
                }
            } else if matches!(self.status.as_str(), "ready" | "running") {
                self.failure = None;
            }
        }
    }

    pub(super) fn opens_off_strip(&self) -> bool {
        self.background
            || self.agent_opened
            || self.opened_by.is_some()
            || self.opened_by_session.is_some()
    }

    /// `windowOf(entry, winId)`: whether window `win_id` shows the tab (its owner, or one of its viewers).
    pub(super) fn shown_in(&self, win_id: i64) -> bool {
        !self.preparing && (self.win_id == win_id || self.viewers.contains(&win_id))
    }

    pub(super) fn begin_quota_retry(&mut self) -> u64 {
        let token = self.tracking.run.begin_pending_start();
        self.quota_retry = Some(QuotaRetry {
            token,
            prompted: self.prompted,
            touched: self.touched,
            live: tokio::sync::watch::channel(()).0,
        });
        token
    }

    pub(super) fn cancel_quota_retry(&mut self) -> bool {
        let Some(retry) = self.quota_retry.take() else {
            return false;
        };
        self.tracking.run.cancel_pending_start(retry.token);
        self.clear_quota_history();
        true
    }

    pub(super) fn clear_quota_history(&mut self) {
        self.quota_tried.clear();
        if let Some(pool) = &mut self.worker_pool {
            pool.tried_providers.clear();
        }
    }

    pub(super) fn stop_quota_retry(&mut self) -> bool {
        if let Some(retry) = &self.quota_retry {
            self.tracking.stopped = true;
            self.stopped_continuation = self
                .tracking
                .run
                .pending_starts
                .get(&retry.token)
                .is_some_and(|start| start.dispatched);
        }
        self.cancel_quota_retry()
    }

    pub(super) fn busy(&self) -> bool {
        self.tracking.run.busy() || self.quota_retry.is_some()
    }

    /// The tab has no account to run on (none was bound, or the one it ran on was removed or turned off): its omp
    /// stays down until the person gives it one, so no start or restart brings it up.
    pub(super) fn needs_account(&self) -> bool {
        self.failure
            .as_ref()
            .is_some_and(|failure| failure["code"] == "needs_account")
            || self
                .local_status
                .as_ref()
                .is_some_and(|status| status["needsAccount"] == true)
    }

    fn close_observation(&self) -> Option<(u64, Option<&super::HostCloseTurn>)> {
        if matches!(self.status.as_str(), "error" | "exited") {
            let (turn, host) = self.terminal_close.as_ref()?;
            return Some((*turn, host.as_ref()));
        }
        self.tracking.close_observation()
    }

    pub(super) fn reject_close_busy(&self) -> bool {
        self.session_change.is_some() || self.tracking.run.reject_close_busy()
    }

    /// An account or backend switch gives the same conversation another file.
    pub(super) fn moving_runtime(&self) -> bool {
        self.switching_backend || self.previous_session.is_some()
    }

    /// No other window and no paired device has the tab open.
    pub(super) fn unviewed(&self) -> bool {
        self.viewers.is_empty() && self.device_views.is_empty()
    }

    /// Nobody has the tab open elsewhere, looked at it since `seen` or left words in its composer.
    pub(super) fn left_alone(&self, seen: Option<i64>) -> bool {
        self.unviewed()
            && self.seen_at == seen
            && self.unsaved_prompt.is_none()
            && self
                .drafts
                .get(&"set_next_prompt_draft".to_string())
                .is_none_or(|reports| reports.values().all(|empty| *empty))
    }

    pub(super) fn wired_in(&self, win_id: i64) -> bool {
        self.full
            .as_ref()
            .is_some_and(|wins| wins.contains(&win_id))
    }

    pub(super) fn signin_active(&self) -> bool {
        self.sign_ins > 0
            || self
                .host_sign_ins
                .as_ref()
                .is_some_and(|ids| !ids.is_empty())
    }
}

/// What main works out of a request with its shared helpers (`BLOCKING_UI_METHODS`, `isSignInRequest`,
/// `isApprovalSelect`), handed over with the request: those classifiers are one definition, also the page's.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Kinds {
    pub blocking: bool,
    pub sign_in: bool,
    pub approval: bool,
}

impl Kinds {
    pub(super) fn of(value: &Value) -> Kinds {
        Kinds {
            blocking: value["blocking"].as_bool() == Some(true),
            sign_in: value["signIn"].as_bool() == Some(true),
            approval: value["approval"].as_bool() == Some(true),
        }
    }
}

/// A blocking request held for a reloaded page, with what main worked out of it.
#[derive(Clone, Debug)]
pub(super) struct Held {
    /// Desktop lane and spawn that raised this request. Never read from page input.
    pub source: Option<(String, u64)>,
    pub request: Value,
    pub kinds: Kinds,
    pub label: String,
    pub asked_at: i64,
}

impl Held {
    pub(super) fn is_work_answer(&self, frame: &Value) -> bool {
        let title = if self.request["method"] == "ask" {
            self.request["questions"]
                .get(0)
                .and_then(|q| q["question"].as_str())
        } else {
            self.request["title"].as_str()
        };
        if self.kinds.approval
            || title.is_some_and(|title| {
                title.starts_with(crate::agentctl::service::wrap::AGENT_CARD_PREFIX)
            })
            || frame["type"] != "extension_ui_response"
            || frame["cancelled"] == true
            || frame["timedOut"] == true
        {
            return false;
        }
        match self.request["method"].as_str() {
            Some("ask") => frame["answers"].is_array(),
            Some("form") => frame["data"].is_object(),
            Some("input" | "select" | "editor") => frame["value"].is_string(),
            _ => false,
        }
    }
}

/// The request a tab's run serves: the wrapped message of another session that started it, by that session's saved id
/// and the dispatch or request id its message carried (`[momo dispatch d3:`, `[momo request m-…]`).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct RunOrigin {
    pub session: String,
    pub mark: Option<String>,
}

/// After `agent_start`, until the run's first answer: `First` while no prompt message came yet, `More` once one did.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Opening {
    #[default]
    Closed,
    First,
    More,
}

/// Where a question of a run another session started goes (`routeAsk`): off the owner's windows while agentctl
/// decides (`Deciding`) and while the bot that asked for the work holds it (`Bot`); `Escalated` shows it in the windows
/// of that bot's chat (its tab id), where the owner answers it.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Routed {
    Deciding,
    Bot,
    Escalated(String),
}

/// What a closing window runs, in the order they were added (`#whenClosed`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Closer {
    /// The owner's tab: released with the window.
    Entry(u64),
    /// A viewer's tab, by entry and window: the viewer leaves.
    Viewer(u64, i64),
}

/// Lives from the desktop window's registration (a paired page's first tab) until that window closes.
#[derive(Default)]
pub(super) struct Window {
    /// Consumed once, after the shell acknowledged creation and main checked the quit gate.
    pub spawn: Option<Value>,
    pub cwd: Option<String>,
    pub closers: Vec<Closer>,
    /// A hidden desktop window keeps its panes, but has no full stream until it returns.
    pub streams_paused: bool,
    /// A native visibility read can outlive the page that asked.
    pub visibility_check: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Owner {
    pub tab_id: String,
    pub win_id: i64,
    /// The owned local file with its links resolved, read from the disk when its tab first said it: a link that goes
    /// later no longer tells which file it was.
    real: std::cell::RefCell<Option<String>>,
    /// The tab said its file (again) since that read: a link in its path may lead elsewhere by now.
    said: std::cell::Cell<bool>,
}

impl Owner {
    /// Whether the file owned as `key` is `target` once its links are resolved. A path that leads nowhere now is still
    /// the file it was.
    fn is_file(&self, key: &str, target: &str) -> bool {
        let mut real = self.real.borrow_mut();
        if self.said.replace(false) && (real.is_none() || std::path::Path::new(key).exists()) {
            *real = Some(canonical_local_path_key(key));
        }
        real.as_deref() == Some(target)
    }
}

/// A request a shared tab answered: the tab and the answering window (none for a device: nobody's later answer wins).
#[derive(Clone, Copy, Debug)]
pub(super) struct Answered {
    pub seq: u64,
    pub win_id: Option<i64>,
}

/// A `stopSession` waiting for its tab's run to end.
pub(super) struct StopWait {
    pub token: u64,
    pub tab_id: String,
    pub seq: u64,
}

#[derive(Default)]
pub(super) struct Pool {
    /// Only the pool opened by the shell has an in-process desktop owner.
    pub desktop: Option<super::Desktop>,
    pub bot_usage: Option<crate::stats::bot::Ledger>,
    /// Set on committed quit, before the shell stops lanes and releases windows.
    pub quitting: bool,
    pub stop_log: Option<crate::logs::StopLog>,
    pub epoch: u64,
    /// The clock of the call being served: main's `Date.now()`. Read it through `clock`.
    pub now: i64,
    pub next_seq: u64,
    pub retry_serial: u64,
    /// Every live tab, in acquisition order.
    pub entries: Vec<Entry>,
    pub active_by_window: OMap<i64, String>,
    pub visible_by_window: OMap<i64, Vec<String>>,
    pub split_by_window: OMap<i64, SplitLayout>,
    pub remembered_by_window: OMap<i64, Vec<SplitLayout>>,
    pub session_owners: OMap<String, Owner>,
    /// Concurrent page reopens of a peer conversation share one owner check through acquisition.
    pub opening_peer: HashMap<String, std::rc::Weak<tokio::sync::Mutex<()>>>,
    pub request_owners: OMap<String, u64>,
    /// Questions an agent's answer holds while its attachments go in, by request id → the claim.
    pub claims: HashMap<String, u64>,
    /// The last claim handed out.
    pub claim_serial: u64,
    pub request_bodies: OMap<String, Held>,
    pub sign_in_requests: HashSet<String>,
    pub answering: HashSet<String>,
    pub answered: OMap<String, Answered>,
    /// Asks of a run another session started, by request id, while they are not the owner's (`Routed`).
    pub routed: HashMap<String, Routed>,
    pub restoring: HashSet<i64>,
    pub windows: HashMap<i64, Window>,
    pub stop_waits: Vec<StopWait>,
    /// Entries released but still being let go of (their asks to main are on the way): `byTabId` forgot them already.
    pub detached: Vec<Entry>,
    /// Whether main's `onWindowTabsChanged` hook is installed (no layout is computed for nobody).
    pub window_tabs_hook: bool,
    /// The saved-layout constants (`TAB_LAYOUT_VERSION`, `MAX_FORMER_TAB_IDS`), main's `tab-layout.ts` the one definition.
    pub layout_version: i64,
    pub max_former_tab_ids: usize,
    /// How long `stopSession` waits for the run to end (`STOP_SESSION_WAIT_MS`, main's one definition).
    pub stop_wait_ms: u64,
    /// How long a tab reads settling before the settle diagnostic writes its line (`settle_watch.rs`).
    pub settle_watch_ms: u64,
    pub settle_watch: super::settle_watch::SettleWatch,
    /// Which tabs wait on one provider together (`model_wait.rs`).
    pub model_wait: super::model_wait::ModelWait,
    /// Optional per-pool account registry override (when `accountsDir` was passed to `hub.open`).
    pub accounts_override: Option<std::sync::Arc<crate::accounts::AccountRegistry>>,
    /// A test's pool numbers the tabs it mints (`t1`, `t2`…; `testTabIds` in `hub.open`) instead of snowflakes.
    #[cfg(test)]
    pub test_tab_ids: Option<u64>,
}

impl Pool {
    /// The time now. No call brings the desktop's pool a clock, so `now` stays at its last page event there: a silent
    /// turn's elapsed time then read as nothing on a device that joined it.
    pub fn clock(&self) -> i64 {
        if self.desktop.is_some() {
            momo_base::clock::now_ms() as i64
        } else {
            self.now
        }
    }

    /// A fresh id for a tab the core opens itself (a restored layout's): stock's snowflake.
    pub(super) fn mint_tab_id(&mut self) -> String {
        #[cfg(test)]
        if let Some(minted) = self.test_tab_ids.as_mut() {
            *minted += 1;
            return format!("t{minted}");
        }
        momo_base::snowflake::next()
    }

    /// The id for a tab a page opens: the one the page picked, since it shows the tab from the click on and a second id
    /// would draw it anew. An id of another shape, or one any tab here has or had until now, gives way to a fresh one.
    pub(super) fn page_tab_id(&mut self, picked: Option<&str>) -> String {
        match picked {
            Some(id)
                if id.len() == 16
                    && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                    && self.entry_any(id).is_none() =>
            {
                id.to_owned()
            }
            _ => self.mint_tab_id(),
        }
    }

    pub(super) fn index(&self, tab_id: &str) -> Option<usize> {
        self.entries.iter().position(|entry| entry.tab_id == tab_id)
    }

    pub(super) fn entry(&self, tab_id: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.tab_id == tab_id)
    }

    pub(super) fn entry_mut(&mut self, tab_id: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|entry| entry.tab_id == tab_id)
    }

    pub(super) fn bind_opener(&mut self, tab: &str, opener: &str) -> Option<i64> {
        let child = self.entry(tab)?;
        if child.opened_by.as_deref() == Some(opener) || tab == opener {
            return None;
        }
        let parent = self.entry(opener)?;
        let (device, file) = (parent.device.clone(), parent.session_file.clone());
        let child = self.entry_mut(tab)?;
        child.opened_by = Some(opener.to_string());
        child.opened_by_session = file;
        child.opened_by_device = device;
        Some(child.win_id)
    }

    /// A tab by its entry's identity, live or released and not yet let go of.
    pub(super) fn by_seq(&self, seq: u64) -> Option<&Entry> {
        self.entries
            .iter()
            .chain(self.detached.iter())
            .find(|entry| entry.seq == seq)
    }

    pub(super) fn by_seq_mut(&mut self, seq: u64) -> Option<&mut Entry> {
        self.entries
            .iter_mut()
            .chain(self.detached.iter_mut())
            .find(|entry| entry.seq == seq)
    }

    /// Whether the entry is in the pool (`#entries.has(entry)`).
    pub(super) fn live(&self, seq: u64) -> bool {
        self.entries.iter().any(|entry| entry.seq == seq)
    }

    /// A tab by id, also while it is being released (a view's `leave` runs then).
    pub(super) fn entry_any(&self, tab_id: &str) -> Option<&Entry> {
        self.entry(tab_id)
            .or_else(|| self.detached.iter().find(|entry| entry.tab_id == tab_id))
    }

    pub(super) fn entry_any_mut(&mut self, tab_id: &str) -> Option<&mut Entry> {
        let live = self.entries.iter().position(|entry| entry.tab_id == tab_id);
        match live {
            Some(at) => self.entries.get_mut(at),
            None => self
                .detached
                .iter_mut()
                .find(|entry| entry.tab_id == tab_id),
        }
    }

    pub(super) fn has(&self, tab_id: &str) -> bool {
        self.entry(tab_id).is_some()
    }

    /// Tab `tab_id` of window `win_id` owns the session `key` names (`owner_key`).
    pub(super) fn own_session(&mut self, key: String, tab_id: String, win_id: i64) {
        // A tab says its file again on every status: the next lookup alone reads the disk for it again, once.
        let held = self.session_owners.get(&key).map(|held| held.real.clone());
        let (real, said) = match held {
            Some(real) => (real, true),
            None => {
                let file = !key.contains('\0') && names_file(&key);
                let real = file.then(|| canonical_local_path_key(&key));
                // A file still to be written has no links of its own to resolve yet.
                (real.into(), file && !std::path::Path::new(&key).exists())
            }
        };
        self.session_owners.insert(
            key,
            Owner {
                tab_id,
                win_id,
                real,
                said: said.into(),
            },
        );
    }

    /// Look up the stored owner key and `Owner` for `(device, session_path)` (F-OWN).
    /// Tries the exact key first (O(1)); for local paths (`device` absent), falls back to
    /// `canonical_local_path_key` so symlink aliases (e.g. macOS `/var` vs `/private/var`) and
    /// Windows drive/path case cannot bypass live-session ownership checks.
    ///
    /// Every open asks three times, on the pool's one thread: it resolved the links of every tab's file each time, so an
    /// open took longer with each tab held, and all of them waited on one slow volume (#1009). A name that is no path
    /// (a native id, a catalog reference) has no other spelling, and an owner's file is resolved when its tab first
    /// says it, and once per time it says it again.
    pub(super) fn find_owner(
        &self,
        device: Option<&str>,
        session_path: &str,
    ) -> Option<(String, &Owner)> {
        let exact = owner_key(device, session_path);
        if let Some(owner) = self.session_owners.get(&exact) {
            return Some((exact, owner));
        }
        if crate::agent::journal::is_pending_native_id(session_path)
            && let Some(entry) = self.entries.iter().find(|entry| {
                entry.device.as_deref() == device
                    && entry.provisional_file.as_deref() == Some(session_path)
            })
            && let Some(current) = &entry.session_file
        {
            let key = owner_key(device, current);
            if let Some(owner) = self
                .session_owners
                .get(&key)
                .filter(|owner| owner.tab_id == entry.tab_id)
            {
                return Some((key, owner));
            }
        }
        if device.is_some_and(|d| !d.is_empty()) || !names_file(session_path) {
            return None;
        }
        let target = canonical_local_path_key(session_path);
        self.session_owners
            .iter()
            .find(|(key, owner)| {
                !key.contains('\0') && names_file(key) && owner.is_file(key, &target)
            })
            .map(|(key, owner)| (key.clone(), owner))
    }

    /// The entry that owns `session_path` on `device` (F-OWN).
    pub(super) fn owner_entry(&self, device: Option<&str>, session_path: &str) -> Option<&Entry> {
        let (_, owner) = self.find_owner(device, session_path)?;
        self.entry(&owner.tab_id)
    }

    /// The account queue's last idle check. A run waiting for an answer can have no
    /// streaming turn, and a turn preparing its prompt can have no process event yet.
    pub(super) fn selection_busy(&self, entry: &Entry) -> bool {
        self.selection_busy_except(entry, None)
    }

    /// Quota handoff may hold exactly the prompt that requested it, still in preparation.
    /// It remains visible to close, competing selections and sibling prompts.
    pub(super) fn selection_busy_except(&self, entry: &Entry, token: Option<u64>) -> bool {
        let pending = &entry.tracking.run.pending_starts;
        let blocked = match token {
            None => !pending.is_empty(),
            Some(token) => {
                pending.len() != 1 || pending.get(&token).is_none_or(|start| start.dispatched)
            }
        };
        !entry.hosted_view
            && (entry.session_change.is_some()
                || entry.tracking.run.busy()
                || entry.quota_retry.as_ref().is_some_and(|retry| {
                    token != Some(retry.token)
                        || entry.tracking.stopped
                        || retry.prompted != entry.prompted
                        || retry.touched != entry.touched
                })
                || blocked
                || self
                    .request_owners
                    .values()
                    .any(|owner| *owner == entry.seq))
    }

    fn has_pane(&self, win: i64, tab: &str) -> bool {
        self.visible_by_window
            .get(&win)
            .is_some_and(|ids| ids.iter().any(|id| id == tab))
    }

    pub(super) fn pane_streams(&self, win: i64, tab: &str) -> bool {
        self.windows
            .get(&win)
            .is_some_and(|window| !window.streams_paused)
            && self.has_pane(win, tab)
    }

    /// Only the selected panes still receive terminal events while the desktop is hidden.
    pub(super) fn paused_panes(&self, entry: &Entry) -> impl Iterator<Item = i64> {
        std::iter::once(entry.win_id)
            .chain(entry.viewers.iter().copied())
            .filter(|win| {
                !entry.preparing
                    && self
                        .windows
                        .get(win)
                        .is_some_and(|window| window.streams_paused)
                    && self.has_pane(*win, &entry.tab_id)
            })
    }

    /// Tabs shown in window `win_id`, in acquisition order.
    pub(super) fn shown_in(&self, win_id: i64) -> Vec<&Entry> {
        self.entries
            .iter()
            .filter(|entry| entry.shown_in(win_id))
            .collect()
    }

    pub(super) fn next_seq(&mut self) -> u64 {
        self.next_seq += 1;
        self.next_seq
    }

    /// Windows that show the tab: its owner, then its viewers.
    pub(super) fn windows_of(entry: &Entry) -> Vec<i64> {
        let mut wins = vec![entry.win_id];
        wins.extend(entry.viewers.iter().copied());
        wins
    }

    /// Capture the turn that a cache sweep will have to see again before moving or deleting any output.
    pub(super) fn idle_turn(&self, entry: &Entry) -> Option<AutoCloseTurn> {
        if entry.preparing
            || entry.starting.is_some()
            || entry.worker_setup.is_some()
            || entry.hosted_view
            || entry.busy()
            || entry.moving_runtime()
        {
            return None;
        }
        let (turn, host) = entry.close_observation()?;
        let observed = AutoCloseTurn {
            pool: self.epoch,
            entry: entry.seq,
            turn,
            host: host.cloned(),
        };
        self.can_release(entry, &observed).then_some(observed)
    }

    pub(super) fn can_release(&self, entry: &Entry, expected: &AutoCloseTurn) -> bool {
        self.epoch == expected.pool
            && entry.seq == expected.entry
            && entry.close_observation() == Some((expected.turn, expected.host.as_ref()))
            && (matches!(entry.status.as_str(), "ready" | "asleep")
                || entry.terminal_close.is_some())
            && entry.cut_off.is_none()
            && !entry.switching_backend
            && !entry.reject_close_busy()
            && !entry.resuming
            && !entry.awaiting_connection
            && entry.scheduled_retry.is_none()
            && entry.tracking.retry.is_none()
            && !self.request_owners.iter().any(|(id, owner)| {
                *owner == entry.seq
                    && self
                        .request_bodies
                        .get(id)
                        .is_some_and(|ask| ask.kinds.blocking)
            })
    }

    /// Whether `entry` is an agent-owned worker tab.
    pub(super) fn is_worker(entry: &Entry) -> bool {
        entry.opened_by.is_some()
            || entry.opened_by_session.is_some()
            || entry
                .resume_handle
                .as_ref()
                .is_some_and(ResumeHandle::is_worker)
    }

    /// Whether `tab` is an agent-owned worker that has reported `done`/`review` and settled all dispatches.
    pub(super) fn is_worker_done(&self, tab: &str, facts: &Value) -> bool {
        let Some(entry) = self.entry(tab) else {
            return false;
        };
        if !Self::is_worker(entry) {
            return false;
        }
        if matches!(entry.backend, Some(BackendId::ProviderCli(_)))
            && entry
                .resume_handle
                .as_ref()
                .is_none_or(|h| h.native_id.is_empty())
        {
            return false;
        }
        facts["controlPort"]
            .as_u64()
            .and_then(|port| crate::agentctl::service::instance(port).ok())
            .is_some_and(|control| control.dispatches_settled(tab, true))
    }

    /// Pure quiet predicate shared by `memory_tabs` (batch facts) and `quiet` (single-tab check).
    pub(super) fn is_quiet(&self, tab: &str, facts: &Value) -> bool {
        let Some(entry) = self.entry(tab) else {
            return false;
        };
        if entry.hosted_view || entry.device.is_some() || entry.placeholder || entry.unstarted {
            return false;
        }
        if entry.status != "ready" || facts["sleep"] != true || entry.session_file.is_none() {
            return false;
        }
        // Pausing the page's push channel must not put its selected session to sleep.
        if entry.full.is_some()
            || !entry.device_views.is_empty()
            || self.paused_panes(entry).next().is_some()
        {
            return false;
        }
        if entry.reject_close_busy() {
            return false;
        }
        let worker = Self::is_worker(entry);
        if worker {
            if !self.is_worker_done(tab, facts) {
                return false;
            }
        } else if matches!(entry.backend, Some(BackendId::ProviderCli(_))) {
            let settled = facts["controlPort"]
                .as_u64()
                .and_then(|port| crate::agentctl::service::instance(port).ok())
                .is_none_or(|control| control.dispatches_settled(tab, false));
            if !settled {
                return false;
            }
        }
        if entry.awaiting_connection || entry.resuming {
            return false;
        }
        if entry.unsaved_prompt.is_some()
            || entry.scheduled_retry.is_some()
            || entry.tracking.retry.is_some()
        {
            return false;
        }
        if entry.sign_ins != 0 || entry.omp_restart_pending || entry.extension_pending.is_some() {
            return false;
        }
        if entry
            .drafts
            .get(&"set_next_prompt_draft".to_string())
            .is_some_and(|reports| reports.values().any(|empty| !empty))
        {
            return false;
        }
        !self
            .request_owners
            .values()
            .any(|owner| *owner == entry.seq)
    }

    /// `TAB_STATUS` push / `GET_TABS` item: the full tab snapshot including cached session meta (`tabStatusPayload`).
    pub(super) fn tab_status(&self, entry: &Entry, cwd: &str) -> Map<String, Value> {
        let run = &entry.tracking.run;
        let mut payload = Map::new();
        payload.insert("tabId".into(), Value::from(entry.tab_id.clone()));
        payload.insert("cwd".into(), Value::from(cwd));
        payload.insert("kind".into(), Value::from(entry.kind.clone()));
        payload.insert("placeholder".into(), Value::from(entry.placeholder));
        if entry.unstarted {
            payload.insert("unstarted".into(), Value::from(true));
        }
        payload.insert(
            "sessionPath".into(),
            entry.session_file.clone().map_or(Value::Null, Value::from),
        );
        // "running" only makes sense on a live connection: a restarting sidecar reports its connection state even
        // with a dead in-flight run.
        let status = if (run.running || entry.quota_retry.is_some()) && entry.status == "ready" {
            "running".to_string()
        } else {
            entry.status.clone()
        };
        let running = status == "running";
        payload.insert("status".into(), Value::from(status.clone()));
        // The turn ended; stock's background work (subagents, async jobs) keeps the session unsettled.
        if running && run.settling() {
            payload.insert("settling".into(), Value::from(true));
        }
        if running && let Some(since) = run.since {
            payload.insert("runningSince".into(), Value::from(since));
        }
        if let Some(compacting) = run.compacting {
            payload.insert("compacting".into(), Value::from(compacting));
        }
        if running && let Some(saga) = &run.saga {
            let mut fields = saga.fields.clone();
            fields.insert("startedAt".into(), Value::from(saga.started_at));
            payload.insert("retrySaga".into(), Value::Object(fields));
        }
        if let Some(id) = &entry.session_id {
            payload.insert("sessionId".into(), Value::from(id.clone()));
        }
        if let Some(previous) = &entry.provisional_file {
            payload.insert("previousPendingId".into(), Value::from(previous.clone()));
        }
        if let Some((previous, next)) = &entry.continued_from
            && entry.session_id.as_ref() == Some(next)
            && entry.session_file.as_ref() == Some(next)
        {
            payload.insert("continuedFromId".into(), Value::from(previous.clone()));
        }
        if let Some(backend) = entry.backend
            && let Ok(value) = serde_json::to_value(backend)
        {
            payload.insert("backend".into(), value);
        }
        // Review belongs to the desktop hosting the tab. Older hosts may
        // forward the read to a CLI or direct API session that cannot answer.
        if self.desktop.is_some()
            && !entry.hosted_view
            && (entry.device.is_none()
                || entry
                    .remote_tab()
                    .is_some_and(|peer| peer.supports_review()))
        {
            payload.insert("agentControlReview".into(), Value::Bool(true));
        }
        // A closed tab's reopen hands it back (`tabs.spawn`): an Antigravity tab with no conversation id yet has
        // only this handle to reach its pending journal.
        if let Some(handle) = &entry.resume_handle
            && let Ok(value) = serde_json::to_value(handle)
        {
            payload.insert("resumeHandle".into(), value);
        }
        if let Some(account_id) = &entry.account_id {
            payload.insert("accountId".into(), Value::from(account_id.clone()));
        }
        if let Some(model_id) = &entry.model_id {
            payload.insert("modelId".into(), Value::from(model_id.clone()));
        }
        if let Some(sub_provider) = &entry.sub_provider {
            payload.insert("subProvider".into(), Value::from(sub_provider.clone()));
        }
        if let Some(title) = &entry.title {
            payload.insert(
                "title".into(),
                title.clone().map_or(Value::Null, Value::from),
            );
        }
        if let Some(title) = &entry.auto_title {
            payload.insert(
                "autoTitle".into(),
                title.clone().map_or(Value::Null, Value::from),
            );
        }
        if let Some(task) = &entry.task {
            payload.insert("task".into(), Value::from(task.clone()));
        }
        if let Some(opener) = &entry.opened_by {
            payload.insert("openedBy".into(), Value::from(opener.clone()));
        }
        if let Some(opener) = &entry.opened_by_session {
            payload.insert("openedBySession".into(), Value::from(opener.clone()));
        }
        if let Some(device) = &entry.opened_by_device {
            payload.insert("openedByDevice".into(), Value::from(device.clone()));
        }
        if entry.agent_opened {
            payload.insert("agentOpened".into(), Value::Bool(true));
        }
        if entry.background {
            payload.insert("background".into(), Value::Bool(true));
        }
        if let Some(worktree) = &entry.worktree {
            payload.insert("worktree".into(), worktree.clone());
        }
        if let Some((turn, host)) = entry.close_observation() {
            let mut fence = json!({"pool": self.epoch, "entry": entry.seq, "turn": turn});
            if let Some(host) = host {
                fence["host"] = json!(host);
            }
            payload.insert("closeTurn".into(), fence);
        }
        if entry.quota_retry.is_none()
            && let Some(last) = entry.tracking.numbered_outcome()
        {
            payload.insert("lastRun".into(), last);
        }
        if entry.awaiting_connection {
            payload.insert("awaitingConnection".into(), Value::from(true));
        }
        if entry.session_held && status == "error" {
            payload.insert("sessionHeld".into(), Value::from(true));
        }
        if let Some(code) = entry
            .failure
            .as_ref()
            .and_then(|failure| failure.get("code"))
        {
            payload.insert("code".into(), code.clone());
            if code.as_str() == Some("needs_account") {
                payload.insert("needsAccount".into(), Value::from(true));
            }
        }
        if let Some(message) = entry
            .failure
            .as_ref()
            .and_then(|failure| failure.get("message"))
        {
            payload.insert("message".into(), message.clone());
        }
        if let Some(restart) = entry
            .failure
            .as_ref()
            .and_then(|failure| failure.get("restart"))
        {
            payload.insert("restart".into(), restart.clone());
        }
        if status == "starting"
            && let Some(wait) = &entry.start_wait
        {
            match wait {
                StartWait::Queued => {
                    payload.insert("queued".into(), Value::from(true));
                }
                StartWait::Slow(message) => {
                    payload.insert("slow".into(), Value::from(true));
                    if let Some(message) = message {
                        payload.insert("message".into(), Value::from(message.clone()));
                    }
                }
            }
        }
        if entry.resuming {
            payload.insert("resuming".into(), Value::from(true));
        }
        if let Some(cut_off) = &entry.cut_off {
            payload.insert("cutOff".into(), Value::from(cut_off.clone()));
        }
        if let Some(retry) = &entry.scheduled_retry {
            payload.insert("scheduledRetry".into(), retry.clone());
        }
        if let Some(device) = &entry.device {
            payload.insert("device".into(), Value::from(device.clone()));
        }
        if let Some(bot_chat_id) = &entry.bot_chat_id {
            payload.insert("botChatId".into(), Value::from(bot_chat_id.clone()));
        }
        payload
    }
}

/// Whether a session goes by a file's path, in this computer's or a Windows spelling, rather than by an id.
fn names_file(session: &str) -> bool {
    session.contains(['/', '\\'])
}

/// F-OWN key: the same path on another device is another file.
pub(super) fn owner_key(device: Option<&str>, session_path: &str) -> String {
    match device {
        Some(device) if !device.is_empty() => format!("{device}\u{0}{session_path}"),
        _ => session_path.to_string(),
    }
}

pub(super) const ANSWERED_KEPT: usize = 256;

pub(super) const SUBAGENT_LEVEL_FLOOR: &str = "progress";

fn level_rank(level: &str) -> u8 {
    match level {
        "events" => 2,
        "progress" => 1,
        _ => 0,
    }
}

/// The level that serves every window's request: the highest, never below the floor.
pub(super) fn highest_subagent_level<'a>(levels: impl Iterator<Item = &'a str>) -> &'static str {
    let mut top = SUBAGENT_LEVEL_FLOOR;
    for level in levels {
        if level_rank(level) > level_rank(top) {
            top = match level {
                "events" => "events",
                "progress" => "progress",
                _ => "off",
            };
        }
    }
    match top {
        "events" => "events",
        "off" => "off",
        _ => "progress",
    }
}

/// An instance's handle: its channel to main and its state. Cloned into every future of a method.
#[derive(Clone)]
pub(super) struct Ctx {
    pub out: Out,
    pub pool: Rc<RefCell<Pool>>,
    /// `IPC_EVENTS`: each channel's name by its key (`TAB_STATUS` → `rpc:tab-status`), for the pages' sender.
    pub channels: Rc<HashMap<String, String>>,
    /// The frame tables main hands at open (`page.rs`).
    pub frames: Rc<super::page::FrameTables>,
}

impl Ctx {
    pub(super) fn with<T>(&self, work: impl FnOnce(&mut Pool) -> T) -> T {
        work(&mut self.pool.borrow_mut())
    }

    pub(super) fn push(&self, item: &Value) {
        self.out.push(item);
    }

    /// A push to the windows `wins` (one object for all of them), from the pages' one sender (`pages.rs`): a desktop
    /// window's goes to the core's owner, a paired device's to its router. `channel` is the key of `IPC_EVENTS`
    /// (`TAB_STATUS`), whose names main hands at open. A test core started with `MOMO_TEST_PAGES_ECHO` also tells main
    /// (`send` item), whose test windows then hear it in the same call.
    pub(super) fn send(&self, wins: Vec<i64>, channel: &str, data: Value) {
        if wins.is_empty() {
            return;
        }
        if let Some(name) = self.channels.get(channel) {
            crate::pages::send(&wins, name, &data);
        }
        if cfg!(test) || crate::pages::echo() {
            // What no page of this core heard: every desktop window (no shell in a test), and a paired one the
            // router has no device for.
            let unheard: Vec<i64> = wins
                .iter()
                .copied()
                .filter(|&win| win >= 0 || !crate::web::router::names(win))
                .collect();
            if !unheard.is_empty() {
                self.push(&json!({"k": "send", "wins": unheard, "channel": channel, "data": data}));
            }
        }
    }

    pub(super) async fn ask(&self, q: &str, payload: Value) -> R<Value> {
        self.out.ask(q, &payload).await
    }

    pub(super) async fn on_running_change(&self) -> R<()> {
        self.ask("onRunningChange", json!({})).await.map(|_| ())
    }

    pub(super) async fn on_session_files_changed(&self) -> R<()> {
        self.ask("onSessionFilesChanged", json!({}))
            .await
            .map(|_| ())
    }

    /// Whether window `win_id` is destroyed (its `isDestroyed()`), and whether it is a paired web device's.
    pub(super) async fn window_facts(&self, win_id: i64) -> R<(bool, bool)> {
        let facts = self.ask("window", json!({"win": win_id})).await?;
        Ok((
            facts["destroyed"].as_bool().unwrap_or(false),
            facts["web"].as_bool().unwrap_or(false),
        ))
    }

    /// Fill a facts response with the local folders the pool owns. A mixed query can wait for
    /// remote views; take local values after that wait.
    fn with_local_cwds(&self, mut pending: HashSet<&String>, mut facts: Value) -> Value {
        self.with(|pool| {
            // Like entry_any, a live replacement wins over the detached tab with its old id.
            for entry in pool.entries.iter().chain(&pool.detached) {
                if pending.is_empty() {
                    break;
                }
                if pending.remove(&entry.tab_id)
                    && let Some(cwd) = &entry.cwd
                {
                    facts[&entry.tab_id]["cwd"] = Value::from(cwd.as_str());
                }
            }
        });
        facts
    }

    /// The remaining live-handle facts (pid, bridge, remote cwd, …).
    pub(super) async fn facts(&self, tabs: &[String]) -> R<Value> {
        let facts = self.ask("facts", json!({"tabs": tabs})).await?;
        Ok(self.with_local_cwds(tabs.iter().collect(), facts))
    }

    /// Look up only the handles whose folders aren't in the pool. A window listing can
    /// project local folders directly from each entry, without a second JSON map.
    pub(super) async fn external_locations(&self, include: impl Fn(&Entry) -> bool) -> R<Value> {
        let unknown = self.with(|pool| {
            pool.entries
                .iter()
                .filter(|entry| entry.cwd.is_none() && include(entry))
                .map(|entry| Value::String(entry.tab_id.clone()))
                .collect::<Vec<_>>()
        });
        if unknown.is_empty() {
            Ok(json!({}))
        } else {
            let mut request = json!({});
            request["tabs"] = Value::Array(unknown);
            self.ask("facts", request).await
        }
    }

    pub(super) async fn location_facts(&self, tabs: &[String]) -> R<Value> {
        let selected: HashSet<_> = tabs.iter().collect();
        let facts = self
            .external_locations(|entry| selected.contains(&entry.tab_id))
            .await?;
        Ok(self.with_local_cwds(selected, facts))
    }

    pub(super) async fn cwd_of(&self, tab_id: &str) -> R<String> {
        if let Some(cwd) = self.with(|pool| pool.entry(tab_id).and_then(|entry| entry.cwd.clone()))
        {
            return Ok(cwd);
        }
        let facts = self.facts(&[tab_id.to_owned()]).await?;
        Ok(facts[tab_id]["cwd"].as_str().unwrap_or("").to_string())
    }

    /// `TAB_STATUS` to the owner and every viewer (`#forwardToTab`), the payload as of now.
    pub(super) async fn forward_status(&self, tab_id: &str) -> R<()> {
        let cwd = self.cwd_of(tab_id).await?;
        self.with(|pool| {
            if let Some(entry) = pool.entry(tab_id) {
                let payload = Value::Object(pool.tab_status(entry, &cwd));
                let wins = Pool::windows_of(entry);
                self.send(wins, "TAB_STATUS", payload);
            }
        });
        Ok(())
    }
}

/// Params of a call, read with the leniency JSON.stringify gave the TypeScript (an absent key is `undefined`).
pub(super) struct P(pub Value);

impl P {
    pub(super) fn s(&self, key: &str) -> R<String> {
        self.0
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| fault("invalid_params", format!("`{key}` is not a string")))
    }

    pub(super) fn os(&self, key: &str) -> Option<String> {
        self.0.get(key).and_then(Value::as_str).map(str::to_string)
    }

    pub(super) fn i(&self, key: &str) -> R<i64> {
        self.0
            .get(key)
            .and_then(Value::as_i64)
            .ok_or_else(|| fault("invalid_params", format!("`{key}` is not an integer")))
    }

    pub(super) fn oi(&self, key: &str) -> Option<i64> {
        self.0.get(key).and_then(Value::as_i64)
    }

    pub(super) fn b(&self, key: &str) -> bool {
        self.0.get(key).and_then(Value::as_bool).unwrap_or(false)
    }

    pub(super) fn v(&self, key: &str) -> Value {
        self.0.get(key).cloned().unwrap_or(Value::Null)
    }

    pub(super) fn has(&self, key: &str) -> bool {
        self.0.get(key).is_some_and(|value| !value.is_null())
    }

    pub(super) fn strings(&self, key: &str) -> Vec<String> {
        self.0
            .get(key)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_window_keeps_the_selected_session_awake() {
        let mut pool = Pool::default();
        let mut entry = Entry::new(1, "a".into(), 1, "chat".into(), "ready".into());
        entry.session_file = Some("/s/a.jsonl".into());
        pool.entries.push(entry);
        pool.windows.entry(1).or_default().streams_paused = true;
        let facts = json!({"sleep": true});
        assert!(pool.is_quiet("a", &facts));
        pool.visible_by_window.insert(1, vec!["a".into()]);
        assert!(!pool.is_quiet("a", &facts));
    }

    #[tokio::test]
    async fn omp_worker_becomes_quiet_and_worker_done_only_after_settled_done_report() {
        use crate::agentctl::journal::system_clock;
        use crate::agentctl::rules::mail::{Mail, MailKind};
        use crate::agentctl::service::{
            AgentControl, Files,
            host::{Caps, HostState},
            tuning::Tuning,
        };
        use crate::ports::Port;
        use tokio::io::{AsyncBufReadExt, BufReader};

        let port_id = 98_421;
        let (writer, reader) = tokio::io::duplex(1 << 16);
        let (tx, _writer_task) = crate::wire::spawn_writer(writer);
        let events = crate::server::test_events(&tx);
        let state = serde_json::value::RawValue::from_string(
            json!({
                "enabled": true,
                "tabs": [
                    { "tabId": "parent", "title": "parent", "cwd": "/w", "status": "ready", "busy": false, "asks": [], "hidden": false, "sessionPath": "/s/p.jsonl" },
                    { "tabId": "worker", "title": "worker", "cwd": "/w", "status": "ready", "busy": false, "asks": [], "hidden": true, "sessionPath": "/s/w.jsonl", "openedBySession": "/s/p.jsonl" }
                ],
                "windowOf": { "parent": "w", "worker": "w" },
                "parents": { "worker": { "callerTabId": "parent" } }
            })
            .to_string(),
        )
        .unwrap();
        let port = Port::<HostState>::open_raw(&events, port_id, &state).unwrap();
        let control = AgentControl::new(
            port.clone(),
            Caps::default(),
            &Files::default(),
            Tuning::default(),
            system_clock(),
        )
        .unwrap();
        // Auto-answer mailbox delivery asks so `post` marks the report as seen.
        let answer_port = port.clone();
        let mut lines = BufReader::new(reader).lines();
        let pump = tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(frame) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if let Some(ask) = frame["data"]["ask"].as_u64() {
                    crate::ports::apply_answer(&answer_port, ask, Ok("null"));
                }
            }
        });
        crate::agentctl::service::test_register(port_id, control.clone());

        let mut pool = Pool::default();
        let mut worker = Entry::new(1, "worker".into(), 1, "chat".into(), "ready".into());
        worker.opened_by = Some("parent".into());
        worker.session_file = Some("/s/w.jsonl".into());
        pool.entries.push(worker);

        let facts_no_control = json!({"sleep": true});
        assert!(!pool.is_worker_done("worker", &facts_no_control));
        assert!(!pool.is_quiet("worker", &facts_no_control));

        control.mailbox.dispatch("worker");
        let facts = json!({"sleep": true, "controlPort": port_id});
        assert!(!pool.is_worker_done("worker", &facts));
        assert!(!pool.is_quiet("worker", &facts));

        // After worker posts `done` and parent receives it, `is_worker_done` and `is_quiet` flip true.
        control
            .mailbox
            .post(Mail::new(
                "done-1",
                "worker",
                "Worker",
                "parent",
                MailKind::Done,
                "finished",
                0.0,
            ))
            .await
            .unwrap();
        assert!(pool.is_worker_done("worker", &facts));
        assert!(pool.is_quiet("worker", &facts));

        // A new dispatch revokes settled status immediately.
        control.mailbox.dispatch("worker");
        assert!(!pool.is_worker_done("worker", &facts));
        assert!(!pool.is_quiet("worker", &facts));

        crate::agentctl::service::test_unregister(port_id);
        port.close();
        pump.abort();
        drop(tx);
    }
}
