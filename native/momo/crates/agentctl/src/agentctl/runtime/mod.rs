//! What `AgentControlRuntime` (`src/main/agent-control/host.ts`) did over state the core now holds (9k): the sweep of
//! the opened sessions and its timers, the review board's settle-and-push, the redelivery of reports and messages
//! whose receiver's journal does not hold them, and a routine's wake-up waiting for its turn to start.
//!
//! What stays in main is what reads the pool, the windows, the preferences, the remote link or Electron: the
//! snapshot, the asks and tells of `service/host.rs`, and the few tells this module adds. Main hands the core every
//! tab activity (`agentRuntime.activity`, after pushing its snapshot, so the core reads main as it was at that
//! moment) and the core decides what it means:
//!
//! - a child's activity pushes its opener's review list after `review_settle_ms` (one read per opener at a time,
//!   `review.rs`), a finished child may close (`sweep_soon`, one `autoClose` pass per opener after
//!   `sweep_settle_ms`), a child's question card tells its opener, a released tab goes through
//!   `AgentControl::released`;
//! - every `sweep_ms` each opener with children is swept and its review read again (a merge or push outside the app
//!   is no tab activity), the mail outbox is sent again to the tabs holding its receivers' sessions, and so are the
//!   messages still owed (`redeliver_sends`).
//!
//! Tells to main: `reviewSent {tabId, review}` (to the windows showing the opener and the devices viewing it),
//! `nextPromptChildren {tabId, children}` (the opener's prompt suggestions; each one at a time per opener, in order),
//! `closedChildren {rows}` (the list main keeps after the deleted ones were dropped) and
//! `wakeDone {runId, code, error?}`. Ask: `reach {sessionPath}`.
//!
//! Opened with the service (`agentControl.open` with a `runtime` section, which a test of the service alone leaves
//! out); the wire is `agentRuntime.*`, by the same port number.

mod activity;
mod bot_chat;
pub(crate) mod bot_cleanup;
mod review;
mod wake;

#[cfg(test)]
mod tests;

use crate::relock::Relock;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use super::service::AgentControl;
use super::service::host::Host;
use super::service::types::ClosedChild;
use crate::server::{Call, Fault, Registry, Reply, at_once};

pub use activity::Activity;
pub use bot_chat::{
    bot_chat_authority, bot_chat_launch, bot_chat_matches, bot_chat_prior_paths, observe_bot_chat,
    same_bot_cwd, saved_bot_chat, saved_stock_identity,
};

/// The owning registry decides even before the chat's first turn or after its Home rotated.
pub fn native_bot_home(cwd: &str, handle: Option<&crate::agent::ResumeHandle>) -> bool {
    let Some(handle) = handle else { return false };
    let runtimes: Vec<_> = RUNTIMES.relock().values().cloned().collect();
    runtimes.iter().any(|rt| {
        rt.control.bots().all().iter().any(|bot| {
            bot.home.as_ref() == Some(&handle.native_id)
                && bot
                    .home_handle
                    .as_ref()
                    .is_some_and(|home| home.backend == handle.backend)
                && same_bot_cwd(&bot.folder, cwd)
        })
    })
}

/// A CLI confirmed an id or the lane committed an account handoff. Only the host
/// still holding that exact conversation can move its Home.
pub fn promote_bot_home(cwd: &str, old: &str, handle: &crate::agent::ResumeHandle) {
    if handle.is_worker() || old == handle.native_id {
        return;
    }
    let runtimes: Vec<_> = RUNTIMES.relock().values().cloned().collect();
    for rt in runtimes {
        let mut bots = rt.control.bots();
        let mut owners = bots
            .all()
            .iter()
            .filter(|b| b.has_session(old) && same_bot_cwd(&b.folder, cwd));
        let Some(bot) = owners.next() else {
            continue;
        };
        if owners.next().is_some()
            || bot.moving.is_some()
            || (bot.home.as_deref() == Some(old)
                && bot
                    .home_handle
                    .as_ref()
                    .is_some_and(|h| h.backend != handle.backend))
            || bots
                .all()
                .iter()
                .any(|other| other.id != bot.id && other.has_session(&handle.native_id))
        {
            continue;
        }
        let id = bot.id.clone();
        let mut handle = handle.clone();
        if let Some(confirmed) = bot.confirmed_target(&handle.native_id) {
            handle.native_id = confirmed;
        }
        bots.change(&id, |b| {
            if b.home.as_deref() == Some(old) {
                // Only the live handle can name the new account's checkpoint or private metadata.
                let mut next = handle.clone();
                if next.account_id().is_none()
                    && let Some(account) = b.home_handle.as_ref().and_then(|h| h.account_id())
                {
                    next.set_account_id(account);
                }
                next.cwd = Some(cwd.into());
                b.home = Some(next.native_id.clone());
                b.home_handle = Some(next);
            }
            b.continue_session(old, &handle.native_id);
        });
        drop(bots);
        rt.control.bots_changed();
    }
}

/// How the runtime waits; the defaults are the TypeScript's, a test shortens them.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RuntimeConfig {
    /// Opened sessions are looked at this often even without activity; 0 turns the timer off (`SWEEP_INTERVAL_MS`).
    pub sweep_ms: u64,
    /// A burst of tab activity becomes one auto-close pass after this (`SWEEP_SETTLE_MS`).
    pub sweep_settle_ms: u64,
    /// A child's activity comes in bursts; its review item is rebuilt (git runs) once it settles (`REVIEW_SETTLE_MS`).
    pub review_settle_ms: u64,
    /// A woken session that starts no turn on its routine's mail within this long fails that run (`WAKE_TURN_START_MS`).
    pub wake_turn_start_ms: u64,
}

impl Default for RuntimeConfig {
    fn default() -> RuntimeConfig {
        RuntimeConfig {
            sweep_ms: 10_000,
            sweep_settle_ms: 1_000,
            review_settle_ms: 400,
            wake_turn_start_ms: 120_000,
        }
    }
}

/// Every outside caller's id starts with this; no tab id does.
const OUTSIDE_PREFIX: &str = "outside:";

pub fn is_outside(id: &str) -> bool {
    id.starts_with(OUTSIDE_PREFIX)
}

/// What the runtime remembers between activities (`host.ts`' maps and sets).
#[derive(Default)]
struct Rt {
    /// Settle timers of the review pushes, per parent tab: a push while one waits joins it.
    review_timers: HashMap<String, JoinHandle<()>>,
    /// The review list last sent per parent tab (JSON), so the timer pushes only what changed.
    review_sent: HashMap<String, Arc<Value>>,
    /// Child tab → the opener whose review list last named it: a child restored by a relaunch has its opener only in
    /// the pool, which forgets it with the tab, and its release must still reach that board.
    listed_in: HashMap<String, String>,
    /// The read of each opener's list under way, whoever asked for it (a settled push, the timer, the board): one at a
    /// time per opener, and a board that asks meanwhile gets its answer. The timer's next tick skips an opener here.
    sweep_reviews: review::Reads,
    /// Openers pushed while their list was being read: one more read once it ends.
    review_again: HashSet<String>,
    /// Openers whose live read has not answered yet: a request meanwhile is dropped.
    live_reviews: HashSet<String>,
    /// Children whose running turn moved on since their last live read.
    moved: HashSet<String>,
    /// The running or waiting children last told to each parent's prompt suggestions (JSON).
    children_sent: HashMap<String, String>,
    /// What main is still being told of each opener's list, and the newest owed after it (`review.rs` `Lane`).
    outbox: review::Outbox,
    /// Debounce timers of the auto-close passes, per opener tab.
    sweep_timers: HashMap<String, JoinHandle<()>>,
    resending: bool,
    /// A recovery of lost openers is out (`recover_openers_soon`): at most one waits on main at a time.
    recovering: bool,
    wakes: HashMap<String, wake::Wake>,
}

/// The runtime of one service.
pub struct Runtime {
    bot_chat_port: Option<u64>,
    control: AgentControl,
    config: RuntimeConfig,
    rt: Mutex<Rt>,
}

static RUNTIMES: LazyLock<Mutex<HashMap<u64, Arc<Runtime>>>> = LazyLock::new(Default::default);

/// What no owed message names is swept from the attachment store this often.
const ATTACHMENT_SWEEP_EVERY: Duration = Duration::from_secs(60 * 60);

/// Starts the runtime of `control` (opened as port `port`): its timer runs until the port closes.
pub fn start(control: AgentControl, port: u64, config: RuntimeConfig) -> Arc<Runtime> {
    let runtime = Arc::new(Runtime {
        bot_chat_port: bot_chat::new_port(),
        control: control.clone(),
        config,
        rt: Mutex::new(Rt::default()),
    });
    RUNTIMES.relock().insert(port, runtime.clone());
    let timer = runtime.clone();
    tokio::spawn(async move {
        let every = timer.config.sweep_ms;
        let ended = control.host.port().until_closed();
        tokio::pin!(ended);
        if every > 0 {
            let period = Duration::from_millis(every);
            let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // What no owed message names any more goes: once now (a relaunch), then every hour.
            let mut sweeps = tokio::time::interval(ATTACHMENT_SWEEP_EVERY);
            sweeps.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    () = &mut ended => break,
                    _ = sweeps.tick() => {
                        let control = control.clone();
                        drop(tokio::task::spawn_blocking(move || {
                            control.sweep_attachments()
                        }));
                    }
                    _ = ticks.tick() => {
                        // What the pass reads of main is main as it is at the tick, not as it last pushed.
                        let pass = timer.clone();
                        tokio::spawn(async move {
                            let _ = pass.host().fresh().await;
                            pass.sweep_all();
                            pass.redeliver_mail();
                            pass.redeliver_sends();
                            pass.recover_openers_soon();
                            pass.control.bots_tick().await;
                        });
                    }
                }
            }
        } else {
            ended.await;
        }
        timer.stop();
        RUNTIMES
            .relock()
            .retain(|_, current| !Arc::ptr_eq(current, &timer));
    });
    runtime
}

impl Runtime {
    fn rt(&self) -> MutexGuard<'_, Rt> {
        self.rt.relock()
    }

    fn host(&self) -> &Host {
        &self.control.host
    }

    /// The port closed: nothing waits any more.
    fn stop(&self) {
        let mut rt = self.rt();
        for (_, timer) in rt.review_timers.drain() {
            timer.abort();
        }
        for (_, timer) in rt.sweep_timers.drain() {
            timer.abort();
        }
        drop(rt);
        // The port releases its scoped turns (`wake.rs` `drop_scopes`), before the runs are forgotten.
        self.drop_scopes();
        for (_, wake) in self.rt().wakes.drain() {
            wake.cancel();
        }
    }

    // ---- redelivery -------------------------------------------------------------------------------------------------

    /// Accepted reports whose receiver's journal does not hold them yet, sent again to its live tab (`#redeliverMail`):
    /// the service's own pass, which a resumed bot runs too, so two passes never overlap.
    pub fn redeliver_mail(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move { me.control.redeliver_mail_now().await });
    }

    /// Messages an omp held and lost go to the omp that holds the receiver's session now (`#redeliverSends`).
    pub fn redeliver_sends(self: &Arc<Self>) {
        {
            let mut rt = self.rt();
            if rt.resending {
                return;
            }
            rt.resending = true;
        }
        let me = self.clone();
        tokio::spawn(async move {
            let _ = me.control.redeliver_sends().await;
            me.rt().resending = false;
        });
    }

    /// `recover_openers` beside the pass that called it: its asks to main never hold the sweep, and a `setOpener` main
    /// leaves unanswered keeps the next ones from piling up.
    pub fn recover_openers_soon(self: &Arc<Self>) {
        {
            let mut rt = self.rt();
            if rt.recovering {
                return;
            }
            rt.recovering = true;
        }
        let me = self.clone();
        tokio::spawn(async move {
            me.recover_openers().await;
            me.rt().recovering = false;
        });
    }

    // ---- what the opened sessions' books say ---------------------------------------------------------------------------

    /// The tabs that opened a session the auto-close pass may close, over every window (`#openers`). An outside
    /// caller has no session to collect into: its sessions stay until it closes them.
    fn openers(&self) -> Vec<String> {
        let state = self.host().state();
        let mut openers: Vec<String> = Vec::new();
        for tab in state.tabs.iter().filter(|tab| tab.auto_closable) {
            if let Some(opener) = state.parent_of(&tab.tab_id)
                && !is_outside(opener)
                && !openers.iter().any(|known| known == opener)
            {
                openers.push(opener.to_owned());
            }
        }
        openers
    }

    /// A paired page's word about its Files editor changed: a child it held back may close now, not at the next tick.
    pub fn sweep_openers(self: &Arc<Self>) {
        for opener in self.openers() {
            self.sweep_soon(&opener);
        }
    }

    /// A tab of this computer that no opener names, while the call journal says which session's `momo_session_open`
    /// opened it (under its id now or one before a relaunch): that session's tab is its opener again (`setOpener`,
    /// main's record and the pool's). A pool lost with the core, and a layout saved after that loss, forgot it; the
    /// review list here never did, so a paired device's list of this computer was the only view left unnested.
    ///
    /// Then a bot's worker whose saved opener no tab holds any more (a relaunch after its Home went on in a new
    /// conversation, its saved tab id gone): its bot's records place it (`AgentControl::worker_openers`), and only its
    /// saved opener is bound back (`rebindOpener`), so it stays a tab the relaunch restored. Its reports, its done mail
    /// and its opener's `mine` follow from that.
    pub async fn recover_openers(&self) {
        let state = self.host().state();
        let found = self.journal_openers(&state);
        let placed: Vec<(String, String)> = self
            .control
            .worker_openers(&state)
            .into_iter()
            .filter(|(tab, _)| !found.iter().any(|(known, _)| known == tab))
            .collect();
        for (tab, opener) in found {
            let _ = self.host().set_opener(&tab, &opener).await;
        }
        for (tab, opener) in placed {
            let _ = self.host().rebind_opener(&tab, &opener).await;
        }
    }

    /// The tabs no opener names whose opener the call journal records: tab → the tab holding that opener.
    fn journal_openers(&self, state: &super::service::host::HostState) -> Vec<(String, String)> {
        let Some(calls) = self.control.calls() else {
            return Vec::new();
        };
        let mut openers = None;
        state
            .tabs
            .iter()
            .filter(|tab| {
                tab.device.is_none()
                    && !tab.viewing
                    && !tab.session_moved
                    && tab.opened_by_session.is_none()
                    && state.parent_of(&tab.tab_id).is_none()
            })
            .filter_map(|tab| {
                let file = super::journal::call_journal::recorded_opener(
                    openers.get_or_insert_with(|| calls.local_tab_openers()),
                    std::iter::once(tab.tab_id.as_str())
                        .chain(tab.former_ids.iter().map(String::as_str)),
                )?;
                let opener = state.tabs.iter().find(|opener| {
                    opener.device.is_none()
                        && opener.tab_id != tab.tab_id
                        && opener.session_path.as_deref() == Some(file)
                })?;
                Some((tab.tab_id.clone(), opener.tab_id.clone()))
            })
            .collect()
    }

    /// The session index and the bot feed have separate caches. Prune the registry under
    /// its lock, then invalidate both local and paired feeds after releasing it.
    pub(crate) fn forget_deleted_bot_chats(&self) {
        use super::service::host::{HostState, Tombstones};
        // A desktop delete records the tombstone before the next host snapshot.
        // Apply the same path aliases and local stock ids to both revisions.
        let live = HostState {
            deleted: Tombstones::of_record(),
            ..HostState::default()
        };
        let bots_pruned = {
            let mut bots = self.control.bots();
            let state = self.host().state();
            bots.forget_sessions_in(Some(&state), |path, stock_id| {
                [&live, state.as_ref()].into_iter().any(|snapshot| {
                    snapshot.deleted_at_path(path, None).is_some()
                        || stock_id.is_some_and(|id| snapshot.deleted_local_id(id).is_some())
                }) || (path.starts_with("momo-journal:")
                    && crate::sessions::deleted::has(path, None))
            })
        };
        if bots_pruned {
            self.control.bots_changed();
        }
    }

    /// Drops the closed record of every deleted session (`forgetDeleted`): a deleted session never comes back, and its
    /// record kept it in its opener's family. Also prunes deleted chats from `bots.json` so a deleted bot chat never
    /// stays pinned as `home`/`chatHome` or listed in `sessions`. The ids its opener was given keep naming the deleted
    /// session (`session-fates`); main keeps the list, so the rest goes back to it.
    pub fn forget_deleted(&self) {
        use super::journal::session_fates::{FatedSession, fate_by};
        self.forget_deleted_bot_chats();
        let state = self.host().state();
        let (gone, kept): (Vec<&ClosedChild>, Vec<&ClosedChild>) =
            state.closed_children.iter().partition(|row| {
                state
                    .deleted_at_path(&row.path, row.device.as_deref())
                    .is_some()
            });
        if gone.is_empty() {
            return;
        }
        for row in gone {
            let Some(ids) = row.tab_ids.as_ref().filter(|ids| !ids.is_empty()) else {
                continue;
            };
            self.control.fates().deleted(
                FatedSession {
                    native_handle: None,
                    ids: ids.clone(),
                    path: Some(row.path.clone()),
                    device: row.device.clone().filter(|device| !device.is_empty()),
                    title: row.title.clone(),
                    hidden: false,
                    cwd: row.cwd.clone(),
                    opened_by_session: Some(row.opened_by_session.clone())
                        .filter(|opened| !opened.is_empty()),
                    opened_by_device: row.opened_by_device.clone(),
                },
                fate_by::APP,
                state.deleted_at_path(&row.path, row.device.as_deref()),
            );
        }
        self.host()
            .port()
            .tell("closedChildren", &json!({ "rows": kept }));
    }

    /// The host took the result of host call `call_id`: its record may be forgotten in time (`acknowledge`).
    pub fn acknowledge(&self, call_id: &str) {
        if let Some(mut calls) = self.control.calls()
            && let Err(error) = calls.acknowledge(call_id)
        {
            eprintln!("[call-journal] acknowledge not saved: {error}");
        }
    }
}

// ---- the wire ---------------------------------------------------------------------------------------------------------

pub fn runtime_of(port: u64) -> Result<Arc<Runtime>, Fault> {
    RUNTIMES.relock().get(&port).cloned().ok_or_else(|| {
        Fault::new(
            "no_runtime",
            format!("no agent-control runtime on port {port}"),
        )
    })
}

#[derive(Deserialize)]
struct PortOnly {
    port: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActivityParams {
    port: u64,
    activity: Activity,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TabParams {
    port: u64,
    tab_id: String,
    #[serde(default)]
    since: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RouteAskParams {
    port: u64,
    tab_id: String,
    request_id: String,
    origin: crate::agentctl::service::route::AskOrigin,
}

/// `agentRuntime.routeAsk {port, tabId, requestId, origin}`: whose a question of a run another session started is: the
/// bot chat's session file it went to as a card, or null when it stays with the owner (`service/route.rs`).
async fn route_ask_call(call: Call) -> Result<Reply, Fault> {
    let params: RouteAskParams = call.params()?;
    let chat = held_ask_chat(
        params.port,
        &params.tab_id,
        &params.request_id,
        &params.origin,
    )
    .await?;
    Reply::json(&json!({ "chat": chat }))
}

/// The bot chat's session file a held question went to, within 30 s; None leaves it with the owner.
pub async fn held_ask_chat(
    port: u64,
    tab: &str,
    request: &str,
    origin: &crate::agentctl::service::route::AskOrigin,
) -> Result<Option<String>, Fault> {
    let runtime = runtime_of(port)?;
    let control = &runtime.control;
    let limit = std::time::Duration::from_secs(30);
    match tokio::time::timeout(limit, control.route_ask(tab, request, origin)).await {
        Ok(chat) => Ok(chat),
        Err(_) => {
            control.routed_ask_closed(tab, request, None).await;
            Ok(None)
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AcknowledgeParams {
    port: u64,
    call_id: String,
}

fn fault_of(error: &super::service::fail::Fail) -> Fault {
    super::service::fault_of(error)
}

// The handlers below that never wait do their work in their own call, which the read loop makes as the line is read
// (`at_once`): a tab's activity and the stop of a run that follows it happen in the order main sent them.

/// `agentRuntime.activity {port, activity}`: one tab activity main saw (after the snapshot it pushed).
fn activity_call(call: &Call) -> Result<Reply, Fault> {
    let params: ActivityParams = call.params()?;
    runtime_of(params.port)?.activity(params.activity);
    Reply::json(&())
}

/// `agentRuntime.afterRun {port, tabId}`: a tool that may change what the work board shows ran for `tabId`.
fn after_run(call: &Call) -> Result<Reply, Fault> {
    let params: TabParams = call.params()?;
    let runtime = runtime_of(params.port)?;
    runtime.push_review(&params.tab_id);
    runtime.sweep_soon(&params.tab_id);
    Reply::json(&())
}

/// `agentRuntime.pushReview {port, tabId}`: what `tabId`'s work board shows changed (a child's report reached it).
fn push_review(call: &Call) -> Result<Reply, Fault> {
    let params: TabParams = call.params()?;
    runtime_of(params.port)?.push_review(&params.tab_id);
    Reply::json(&())
}

fn sweep_openers(call: &Call) -> Result<Reply, Fault> {
    let params: PortOnly = call.params()?;
    runtime_of(params.port)?.sweep_openers();
    Reply::json(&())
}

/// `agentRuntime.review {port, tabId}`: the work board's list for `tabId` (empty while the tools are off).
async fn review_call(call: Call) -> Result<Reply, Fault> {
    let params: TabParams = call.params()?;
    let runtime = runtime_of(params.port)?;
    match runtime.review(&params.tab_id).await {
        Ok(review) => Reply::json(&review),
        Err(error) => Err(fault_of(&error)),
    }
}

/// `agentRuntime.familyEdits {port, tabId, since?}`.
async fn family_edits_call(call: Call) -> Result<Reply, Fault> {
    let params: TabParams = call.params()?;
    let runtime = runtime_of(params.port)?;
    match runtime.family_edits(&params.tab_id, params.since).await {
        Ok(edits) => Reply::json(&edits),
        Err(error) => Err(fault_of(&error)),
    }
}

/// `agentRuntime.liveReview {port, tabId}`: a running child's step and cost read again, pushed when they moved.
async fn live_review_call(call: Call) -> Result<Reply, Fault> {
    let params: TabParams = call.params()?;
    runtime_of(params.port)?.live_review(&params.tab_id).await;
    Reply::json(&())
}

fn forget_deleted(call: &Call) -> Result<Reply, Fault> {
    let params: PortOnly = call.params()?;
    runtime_of(params.port)?.forget_deleted();
    Reply::json(&())
}

fn acknowledge(call: &Call) -> Result<Reply, Fault> {
    let params: AcknowledgeParams = call.params()?;
    runtime_of(params.port)?.acknowledge(&params.call_id);
    Reply::json(&())
}

pub fn register(registry: &mut Registry) {
    bot_chat::register(registry);
    registry.add("agentRuntime.activity", |call| {
        at_once(activity_call(&call))
    });
    registry.add("agentRuntime.afterRun", |call| at_once(after_run(&call)));
    registry.add("agentRuntime.pushReview", |call| {
        at_once(push_review(&call))
    });
    registry.add("agentRuntime.sweepOpeners", |call| {
        at_once(sweep_openers(&call))
    });
    registry.add("agentRuntime.review", |call| Box::pin(review_call(call)));
    registry.add("agentRuntime.familyEdits", |call| {
        Box::pin(family_edits_call(call))
    });
    registry.add("agentRuntime.liveReview", |call| {
        Box::pin(live_review_call(call))
    });
    registry.add("agentRuntime.routeAsk", |call| {
        Box::pin(route_ask_call(call))
    });
    registry.add("agentRuntime.forgetDeleted", |call| {
        at_once(forget_deleted(&call))
    });
    registry.add("agentRuntime.acknowledge", |call| {
        at_once(acknowledge(&call))
    });
    wake::register(registry);
}

/// `{ items: [], usage: {} }`: what the board shows while the control tools are off.
fn no_review() -> Value {
    json!({ "items": [], "usage": {} })
}
