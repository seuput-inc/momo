//! omp's pipes and the tab's omp (was `src/main/sidecar.ts`'s `SidecarManager` state machine, `rpc-client.ts`'s
//! correlation, `rpc-bridge.ts`, `bridge-client.ts`'s socket client, `omp-stop.ts`, `omp-start-queue.ts`,
//! `run-messages.ts` and `omp-launch.ts`'s `sessionOpen`). Main keeps `SidecarManager` as the client and a mirror of
//! the lane's state (`docs/rust-remaining-units.md` §2.4, units 9b and 9c; the wire is `local://h1-contract.md`, with the
//! additions the report lists).
//!
//! One lane task per tab (`lane.rs`) owns the tab's whole state. Every request main makes about a tab carries a `seq`
//! (1, 2, 3 … in call order, from the one `sidecar.open` names): requests run concurrently in the core, so one that
//! arrives early waits here for the ones before it, and the lane applies them in order. Every event the lane sends
//! names the highest `seq` it had applied (`cmd`), so main can tell which state an event describes. The answers to the
//! lane's asks (`sidecar.resolved`, `sidecar.launched`, `sidecar.exitPlan`, `sidecar.gated`, `sidecar.slowLog`,
//! `sidecar.sessionFreed`) name the ask and carry no `seq`; one for an ask the lane has dropped is ignored.
//!
//! A tab that is gone (disposed and every omp it started exited) is remembered by its id, so a late request about it is
//! answered the way a tab with no omp answers.

use crate::relock::Relock;
use std::collections::{BTreeMap, HashMap};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use tokio::sync::{mpsc, oneshot};

use crate::server::{Answer, Call, Events, Fault, Registry, Reply, Scope};

mod agent_lane;
pub(crate) use agent_lane::mail::accepted_report;
#[cfg(test)]
pub(crate) use agent_lane::mail::test_report_batch;
pub(crate) use agent_lane::{routed_assignment, stored_rows};
mod aside;
mod auto_title;
mod bot;
mod bot_rules;
pub use bot_rules::with_note;
pub(crate) use bot_rules::{memory_line_budget, memory_lines, quote_lines};
pub mod bridge;
mod browser_rules;
mod chips;
pub mod frames;
mod guest_state;
mod handoff;
#[cfg(any(test, feature = "test-support"))]
pub use guest_state::serve_guest_state;
mod held_queue;
mod lane;
mod launch;
mod messages;
mod output_rate;
use output_rate::OutputRate;
mod person_rules;
mod process;
mod queue;
mod queue_commands;
pub(crate) mod single_shot;
mod stop;
mod stream;
mod suggest;
mod suggest_kept;
mod tab_commands;
#[cfg(test)]
pub mod tests;
mod thinking;
mod wsl_boundary;
mod wsl_lane;
mod wsl_page;
mod wsl_transport;

pub use auto_title::{catalog_prompt_title, stamp_typed_title};
pub use browser_rules::{agent_browser, launch_browser};
pub use frames::strip_vt_control_characters;
pub use lane::{COMMAND_TIMEOUT, stock_session_tail};
use lane::{Command, Msg, OpenParams};
pub use lane::{DesktopProcessAction, Plan};
pub use launch::{DesktopHost, LaunchInputs};
pub use launch::{MAX_RESTART_ATTEMPTS, restart_delay};
pub use person_rules::{person_sections, reply_language, user_profile};
pub use process::omp_command;
pub use tab_commands::typed_note;

/// How long a request about a tab whose `sidecar.open` has not come waits for it.
const OPEN_WAIT: Duration = Duration::from_secs(10);
/// How long the core's own end waits for the omps it stopped: main kills a core that has not exited 5 s after its stdin
/// closed.
const CLOSE_WAIT: Duration = Duration::from_secs(2);

pub fn register(registry: &mut Registry) {
    tab_commands::register(registry);
    registry.add("sidecar.open", |call| open(call, false));
    registry.add("sidecar.openBot", |call| open(call, true));
    registry.add("sidecar.currentBotChat", |call| bot_query(call, false));
    registry.add("sidecar.recheckBotCall", |call| bot_query(call, true));
    registry.add("sidecar.start", |call| plain(call, |_: Seq| Command::Start));
    registry.add("sidecar.restart", |call| {
        plain(call, |params: RestartParams| Command::Restart {
            cwd: params.cwd,
            resume_session_path: params.resume_session_path,
        })
    });
    registry.add("sidecar.kill", |call| plain(call, |_: Seq| Command::Kill));
    registry.add("sidecar.sleep", sleep_cmd);
    registry.add("sidecar.wake", wake);
    registry.add("sidecar.dispose", |call| {
        plain(call, |params: DisposeParams| Command::Dispose {
            stdin_grace: Duration::from_millis(params.stdin_grace_ms.unwrap_or(0)),
            quitting: false,
        })
    });
    registry.add("sidecar.cwd", |call| {
        plain(call, |params: CwdParams| Command::Cwd(params.cwd))
    });
    registry.add("sidecar.gate", |call| plain(call, |_: Seq| Command::Gate));
    registry.add("sidecar.send", send);
    registry.add("sidecar.command", command);
    registry.add("sidecar.bridge", bridge_request::<BridgeParams>);
    registry.add("sidecar.queue", queue_command);
    registry.add("sidecar.guiBridge", bridge_request::<GuiBridgeParams>);
    registry.add("sidecar.turnEdits", turn_edits);
    registry.add("sidecar.transcript", transcript);
    registry.add("sidecar.desktopProcess", desktop_process);
    registry.add("sidecar.barrier", |call| waited(call, Command::Barrier));
    registry.add("sidecar.whenExited", |call| {
        let params: Seq = match call.params() {
            Ok(p) => p,
            Err(f) => return failed(f),
        };
        let (reply, answer) = oneshot::channel();
        deliver(&params.tab, params.seq, Command::WhenExited(reply));
        Box::pin(async move {
            if matches!(answer.await, Ok(false)) {
                return Err(Fault::new(
                    "wsl_stop_unknown",
                    "The guest service did not confirm it stopped.",
                ));
            }
            Reply::json(&Done {})
        })
    });
    registry.add("sidecar.resolved", resolved);
    registry.add("sidecar.launched", launched);
    registry.add("sidecar.exitPlan", exit_plan);
    registry.add("sidecar.gated", gated);
    registry.add("sidecar.slowLog", slow_log);
    registry.add("sidecar.sessionFreed", session_freed);
    registry.add("sidecar.holdStarts", hold_starts);
    registry.add("sidecar.stopAll", stop_all);
}

#[derive(Serialize)]
struct Done {}

fn done() -> Answer {
    Box::pin(async { Reply::json(&Done {}) })
}

fn failed(fault: Fault) -> Answer {
    Box::pin(async move { Err(fault) })
}

// ---- in-core subscribers ------------------------------------------------------------------------------------------

/// An event a lane sent main (`sidecar.status`, `sidecar.frame` with the frame as `bin`, as `stream.rs` slimmed it,
/// …), as an in-core subscriber gets it: the same name, data and bytes, in the order main gets them.
#[derive(Clone, Debug)]
pub struct LaneEvent {
    pub name: String,
    pub data: Value,
    pub bin: Option<std::sync::Arc<[u8]>>,
}

/// Maximum queued events per in-core subscriber before backpressure drops excess events.
pub const TAP_CHANNEL_CAPACITY: usize = 2048;

/// How many subscriptions are open: with none, a lane's events cost nothing more.
static TAPPED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Cumulative events dropped due to a slow/full in-core subscriber channel.
static TAP_DROPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static TAPS: LazyLock<Mutex<HashMap<String, Vec<mpsc::Sender<LaneEvent>>>>> =
    LazyLock::new(Default::default);

/// Every event tab `tab`'s lane sends main from now on, beside main (code in the core that serves the tab too: a
/// paired device's link, `docs/rust-remaining-units.md` R6). Bounded at `TAP_CHANNEL_CAPACITY` so a stalled
/// subscriber cannot grow `momo-core` memory unboundedly. The receiver ends when the lane is over.
pub fn subscribe(tab: &str) -> mpsc::Receiver<LaneEvent> {
    subscribe_with_capacity(tab, TAP_CHANNEL_CAPACITY)
}

fn subscribe_with_capacity(tab: &str, capacity: usize) -> mpsc::Receiver<LaneEvent> {
    let (sender, receiver) = mpsc::channel(capacity.max(1));
    let mut taps = TAPS.relock();
    let senders = taps.entry(tab.to_owned()).or_default();
    // A quiet lane sends nothing that would drop the subscribers that left: the next one does.
    let before = senders.len();
    senders.retain(|sender| !sender.is_closed());
    let left = before - senders.len();
    senders.push(sender);
    TAPPED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    TAPPED.fetch_sub(left, std::sync::atomic::Ordering::SeqCst);
    receiver
}

#[cfg(test)]
/// Cumulative count of tap events dropped because a subscriber's bounded queue was full.
pub fn tap_dropped_count() -> u64 {
    TAP_DROPPED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Hands a lane's event to the tab's subscribers (`lane.rs` calls it beside every send to main).
pub fn tap(tab: &str, name: &str, data: &Value, bin: Option<&[u8]>) {
    if TAPPED.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        return;
    }
    let mut taps = TAPS.relock();
    let Some(senders) = taps.get_mut(tab) else {
        return;
    };
    let event = LaneEvent {
        name: name.to_owned(),
        data: data.clone(),
        bin: bin.map(std::sync::Arc::from),
    };
    let before = senders.len();
    senders.retain(|sender| match sender.try_send(event.clone()) {
        Ok(()) => true,
        Err(mpsc::error::TrySendError::Full(_)) => {
            TAP_DROPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            true
        }
        Err(mpsc::error::TrySendError::Closed(_)) => false,
    });
    TAPPED.fetch_sub(before - senders.len(), std::sync::atomic::Ordering::SeqCst);
}

/// The lane of `tab` is over: its subscribers' receivers end.
pub fn untap(tab: &str) {
    if let Some(senders) = TAPS.relock().remove(tab) {
        TAPPED.fetch_sub(senders.len(), std::sync::atomic::Ordering::SeqCst);
    }
}

// ---- the table of tabs --------------------------------------------------------------------------------------------

#[derive(Default)]
struct Tab {
    /// The `seq` the lane applies next; none until `sidecar.open` came.
    next: Option<u64>,
    /// Requests that arrived before their turn.
    buffer: BTreeMap<u64, Command>,
    inbox: Option<mpsc::UnboundedSender<Msg>>,
    /// The output of the call that opened the lane: what tells whose lane it is when a connection ends.
    events: Option<Events>,
}

#[derive(Default)]
struct Tabs {
    live: HashMap<String, Tab>,
    /// Closed tab id -> whether its exit was confirmed (always true for direct spawns; false for an unconfirmed WSL stop).
    closed: HashMap<String, bool>,
}

static TABS: LazyLock<Mutex<Tabs>> = LazyLock::new(Default::default);

impl Tab {
    fn enqueue(&mut self, seq: u64, command: Command) {
        self.buffer.insert(seq, command);
        self.drain();
    }

    /// Hands the lane every request whose turn has come.
    fn drain(&mut self) {
        let (Some(inbox), Some(mut next)) = (self.inbox.as_ref(), self.next) else {
            return;
        };
        while let Some(command) = self.buffer.remove(&next) {
            let _ = inbox.send(Msg::Seq(next, command));
            next += 1;
        }
        self.next = Some(next);
    }
}

/// A request about `tab`, in its place in the tab's order.
fn deliver(tab: &str, seq: u64, command: Command) {
    let mut tabs = TABS.relock();
    if let Some(&exit_confirmed) = tabs.closed.get(tab) {
        drop(tabs);
        command.refuse_with(exit_confirmed);
        return;
    }
    let fresh = !tabs.live.contains_key(tab);
    let entry = tabs.live.entry(tab.to_owned()).or_default();
    entry.enqueue(seq, command);
    drop(tabs);
    if fresh {
        // A request whose `sidecar.open` never comes (the lane was never made) must not wait for ever.
        let tab = tab.to_owned();
        tokio::spawn(async move {
            tokio::time::sleep(OPEN_WAIT).await;
            let gone = {
                let mut tabs = TABS.relock();
                match tabs.live.get(&tab) {
                    Some(entry) if entry.inbox.is_none() => tabs.live.remove(&tab),
                    _ => None,
                }
            };
            for (_, command) in gone.into_iter().flat_map(|entry| entry.buffer) {
                command.refuse();
            }
        });
    }
}

/// The lane of `tab` is over: its id is remembered, and what is left of its table entry is refused.
fn finish(tab: &str, exit_confirmed: bool) {
    retire(tab, exit_confirmed, false);
}

/// Retire a reservation before its lane has been created. A late open must fail and commands
/// already waiting for the open (including exit waiters) get the result for an unstarted tab.
pub fn cancel_unopened(tab: &str) {
    retire(tab, true, true);
}

fn retire(tab: &str, exit_confirmed: bool, unopened_only: bool) {
    let gone = {
        let mut tabs = TABS.relock();
        if unopened_only
            && (tabs.closed.contains_key(tab)
                || tabs
                    .live
                    .get(tab)
                    .is_some_and(|entry| entry.inbox.is_some()))
        {
            return;
        }
        tabs.closed.insert(tab.to_owned(), exit_confirmed);
        tabs.live.remove(tab)
    };
    for (_, command) in gone.into_iter().flat_map(|entry| entry.buffer) {
        command.refuse_with(exit_confirmed);
    }
}

fn inbox_of(tab: &str) -> Option<mpsc::UnboundedSender<Msg>> {
    TABS.relock()
        .live
        .get(tab)
        .and_then(|entry| entry.inbox.clone())
}

/// The mailbox of one local sidecar. A retained handle cannot reach a replacement lane.
#[derive(Clone)]
pub struct LocalLane {
    inbox: mpsc::UnboundedSender<Msg>,
}

pub use lane::omp_model_selector;

pub fn local_lane(id: &str) -> Option<LocalLane> {
    inbox_of(id).map(|inbox| LocalLane { inbox })
}

impl LocalLane {
    /// Dispose this exact lane in the mirror's numbered order, after its exit waiter and any
    /// earlier command still on the wire. A stale pool entry cannot stop a replacement.
    pub fn dispose(&self, id: &str, seq: u64, stdin_grace_ms: u64, quitting: bool) {
        self.enqueue(
            id,
            seq,
            Command::Dispose {
                stdin_grace: Duration::from_millis(stdin_grace_ms),
                quitting,
            },
        );
    }

    pub fn restart(&self, id: &str, seq: u64, session: Option<String>) {
        self.restart_in(id, seq, None, session);
    }

    pub fn adopt_cwd(&self, cwd: String) {
        let _ = self.inbox.send(Msg::Desktop(Command::Cwd(cwd)));
    }

    pub fn restart_in(&self, id: &str, seq: u64, cwd: Option<String>, session: Option<String>) {
        self.enqueue(
            id,
            seq,
            Command::Restart {
                cwd,
                resume_session_path: session,
            },
        );
    }

    /// A cancelled reservation must still consume its sequence so later mirror commands drain.
    pub async fn sleep_stock(&self, id: &str, seq: u64, spawn: Option<u64>) -> bool {
        let (reply, answer) = oneshot::channel();
        self.enqueue(id, seq, Command::SleepStock { spawn, reply });
        answer.await.unwrap_or(false)
    }

    /// Wait for the native lane's checkpoint and backend stop before changing its cwd.
    pub async fn sleep_native(&self, id: &str, seq: u64) -> bool {
        let (reply, answer) = oneshot::channel();
        self.enqueue(id, seq, Command::Sleep(reply));
        matches!(answer.await, Ok(Ok(())))
    }

    /// Once the omp this lane stopped has exited; false when that cannot be confirmed.
    pub async fn when_exited(&self, id: &str, seq: u64) -> bool {
        let (reply, answer) = oneshot::channel();
        self.enqueue(id, seq, Command::WhenExited(reply));
        answer.await.unwrap_or(false)
    }

    fn enqueue(&self, id: &str, seq: u64, command: Command) {
        let mut tabs = TABS.relock();
        if let Some(entry) = tabs.live.get_mut(id)
            && entry
                .inbox
                .as_ref()
                .is_some_and(|inbox| inbox.same_channel(&self.inbox))
        {
            entry.enqueue(seq, command);
        }
    }

    pub fn shutdown(&self) {
        let (reply, _) = oneshot::channel();
        let _ = self.inbox.send(Msg::Shutdown(reply));
    }

    /// A lifecycle removal must wait for this lane's exit, including a guest's stop receipt.
    /// Lane::end retires the id before closing its inbox. A disconnected task without that
    /// receipt cannot authorize removal. Closed lane ids are never reused.
    pub async fn shutdown_confirmed(&self, id: &str) -> bool {
        if !inbox_of(id).is_some_and(|inbox| self.inbox.same_channel(&inbox)) {
            return false;
        }
        self.shutdown();
        self.exit_confirmed(id).await
    }

    /// A pool release already placed a numbered dispose behind earlier commands.
    pub async fn exit_confirmed(&self, id: &str) -> bool {
        self.inbox.closed().await;
        TABS.relock().closed.get(id) == Some(&true)
    }

    pub async fn stop_session(&self) -> LocalResult {
        self.command(
            LocalCommand(serde_json::json!({"type":"abort_and_restore_queue"}), None),
            COMMAND_TIMEOUT,
        )
        .await
    }

    pub async fn rename_session(&self, path: &str, name: &str) -> Result<(), Fault> {
        let command =
            serde_json::json!({"type":"set_session_name", "sessionPath":path, "name":name});
        let answer = self
            .command(LocalCommand(command, None), COMMAND_TIMEOUT)
            .await?
            .ok_or_else(|| Fault::new("session_starting", "Session is still starting"))?;
        if answer["success"] != true {
            return Err(Fault::new(
                "port_error",
                answer["error"]
                    .as_str()
                    .unwrap_or("Session rename failed")
                    .to_owned(),
            ));
        }
        Ok(())
    }
}

/// A command that the pool can submit directly. GUI commands carry their typed route
/// through admission so they can never fall through to a stock write.
pub struct LocalCommand(Value, Option<lane::PageGui>);

impl LocalCommand {
    /// The desktop's own commands only. A page must always enter through from_page.
    pub fn internal(command: Value) -> Self {
        Self(command, None)
    }

    /// The settle diagnostics need the raw stock state. A page's get_state also needs bridge and session facts.
    pub fn stock_state() -> Self {
        Self(serde_json::json!({"type": "get_state"}), None)
    }

    pub fn thinking_levels() -> Self {
        Self(
            serde_json::json!({"type": "get_available_thinking_levels"}),
            None,
        )
    }

    pub fn is_page_turn(kind: &str) -> bool {
        matches!(kind, "prompt" | "steer" | "follow_up" | "abort_and_prompt")
    }

    pub fn is_page_abort(kind: &str) -> bool {
        matches!(kind, "abort" | "abort_and_restore_queue")
    }

    /// Strip GUI-only provenance before stock sees a Stop. Keep the queue
    /// variant intact so the composer gets the withdrawn messages back.
    pub fn page_abort(command: &Value) -> Option<Self> {
        if !Self::is_page_abort(command["type"].as_str()?) {
            return None;
        }
        let mut fields = command.as_object()?.clone();
        if let Some(origin) = fields.remove("origin")
            && !origin.as_object()?.values().all(Value::is_string)
        {
            return None;
        }
        if fields.keys().any(|k| !matches!(k.as_str(), "type" | "id"))
            || fields
                .get("id")
                .is_some_and(|id| id.as_str().is_none_or(|v| v.starts_with("gui-m-")))
        {
            return None;
        }
        Some(Self(Value::Object(fields), None))
    }

    /// Commands without main's bookkeeping. Stops have their own admission and receipt.
    pub fn from_page(command: &Value) -> Option<Self> {
        let fields = command.as_object()?;
        // A gui-m id belongs to the issuing dispatcher. A cancelled local waiter must never claim its late answer.
        if fields
            .get("id")
            .is_some_and(|id| id.as_str().is_none_or(|id| id.starts_with("gui-m-")))
        {
            return None;
        }
        let argument = match command["type"].as_str()? {
            "get_messages"
            | "get_last_assistant_text"
            | "get_available_commands"
            | "get_branch_messages"
            | "get_subagents"
            | "get_btw_history"
            | "cycle_thinking_level"
            | "abort_retry"
            | "abort_bash" => None,
            "set_todos" if command["phases"].is_array() => Some("phases"),
            "export_html"
                if !fields.contains_key("outputPath") || command["outputPath"].is_string() =>
            {
                Some("outputPath")
            }
            "set_auto_compaction" | "set_auto_retry" if command["enabled"].is_boolean() => {
                Some("enabled")
            }
            "set_steering_mode" | "set_follow_up_mode"
                if matches!(command["mode"].as_str(), Some("all" | "one-at-a-time")) =>
            {
                Some("mode")
            }
            "set_interrupt_mode"
                if matches!(command["mode"].as_str(), Some("immediate" | "wait")) =>
            {
                Some("mode")
            }
            kind => {
                return lane::PageGui::parse(kind, fields)
                    .map(|gui| Self(command.clone(), Some(gui)));
            }
        };
        if fields
            .keys()
            .any(|key| !matches!(key.as_str(), "type" | "id") && Some(key.as_str()) != argument)
        {
            return None;
        }
        Some(Self(command.clone(), None))
    }
}

type LocalResult = Result<Option<Value>, Fault>;

/// On cancellation or timeout, release the waiter even if omp never answers.
struct WaitingCommand<'a> {
    answer: oneshot::Receiver<LocalResult>,
    cancel: Option<&'a mpsc::UnboundedSender<Msg>>,
}

impl Drop for WaitingCommand<'_> {
    fn drop(&mut self) {
        if let Some(inbox) = self.cancel {
            self.answer.close();
            let _ = inbox.send(Msg::ForgetClosedCommands);
        }
    }
}

fn command_timeout(timeout: Duration, kind: &str) -> Fault {
    Fault::new(
        "timeout",
        format!("RPC timeout ({}ms): {kind}", timeout.as_millis()),
    )
}

impl LocalLane {
    /// A ready native omp settles its own command. Only a refusal before submission can return to the dispatcher.
    pub async fn command(&self, command: LocalCommand, timeout: Duration) -> LocalResult {
        self.command_for_spawn(command, timeout, None).await
    }

    /// A Stop the desktop sends itself (a routine's `wake_stop`, `momo_session_stop`, a bot's): it reaches the runtime
    /// as a page's Stop does (`ipc_abort`), pinned to the process running now, so an adapter (Antigravity, Claude
    /// Code, Codex, a direct API) takes it through its own dispatcher. `command`: `abort` or `abort_and_restore_queue`,
    /// whose `origin` (string fields only) stays on this side.
    pub async fn stop(&self, command: &Value, timeout: Duration) -> LocalResult {
        let stop = LocalCommand::page_abort(command)
            .ok_or_else(|| Fault::invalid_params("Expected a Stop"))?;
        let Some(spawn) = self.stop_spawn().await else {
            return Ok(None);
        };
        self.command_for_spawn(stop, timeout, Some(spawn)).await
    }

    /// A request to this lane's current omp bridge that the core makes itself (a machine setting such as
    /// `account_rotation_set`), not one the mirror numbered: it reaches whichever omp the lane runs when the lane
    /// takes it, and is refused (`bridge_disconnected`) while none is connected. Bounded by `timeout`.
    pub async fn bridge(
        &self,
        method: &str,
        params: &Value,
        timeout: Duration,
    ) -> Result<Option<Box<RawValue>>, Fault> {
        let params = serde_json::value::to_raw_value(params)
            .map_err(|error| Fault::new("invalid_params", error.to_string()))?;
        let (reply, answer) = oneshot::channel();
        self.inbox
            .send(Msg::Bridge {
                method: method.to_owned(),
                params: Some(params),
                timeout,
                reply,
            })
            .map_err(|_| lane::disconnected())?;
        tokio::time::timeout(timeout, answer)
            .await
            .map_err(|_| command_timeout(timeout, method))?
            .map_err(|_| lane::no_bridge())?
    }

    /// A Stop may address an adapter too. Its generation must never stand in
    /// for the live stock process witness used by host tools.
    pub async fn stop_spawn(&self) -> Option<u64> {
        let target = self.turn_target().await.ok()?;
        if target.omp {
            self.local_spawn().await
        } else {
            Some(target.spawn)
        }
    }

    /// A native host answer bypasses the mirror's sequence numbers. Only the process
    /// that raised this request can receive it, even if the same tab has restarted.
    pub async fn side_channel(&self, frame: Value, expected_spawn: u64) -> Result<(), Fault> {
        if !matches!(
            frame["type"].as_str(),
            Some("extension_ui_response" | "host_tool_result" | "host_tool_update")
        ) {
            return Err(Fault::invalid_params("Expected a host answer"));
        }
        let (reply, answer) = oneshot::channel();
        self.inbox
            .send(Msg::HostAnswer {
                frame: serde_json::value::to_raw_value(&frame).map_err(Fault::internal)?,
                expected_spawn,
                reply,
            })
            .map_err(|_| lane::disconnected())?;
        answer.await.map_err(|_| lane::disconnected())?
    }

    /// Desktop ownership follows an exact spawn, including across a tab restart.
    pub async fn desktop_process(&self, spawn_id: u64, action: DesktopProcessAction) -> bool {
        let (reply, answer) = oneshot::channel();
        if self
            .inbox
            .send(Msg::Desktop(Command::DesktopProcess {
                spawn_id,
                action,
                reply,
            }))
            .is_err()
        {
            return false;
        }
        answer.await.unwrap_or(false)
    }

    pub async fn desktop_effect(&self, spawn_id: u64, effect: &Value) -> bool {
        let method = if effect["kind"] == "grant" {
            "desktop_slot.grant"
        } else {
            "desktop_slot.revoke"
        };
        let Ok(params) = serde_json::value::to_raw_value(effect) else {
            return false;
        };
        let (reply, answer) = oneshot::channel();
        if self
            .inbox
            .send(Msg::Desktop(Command::Bridge {
                spawn_id: Some(spawn_id),
                method: method.into(),
                params: Some(params),
                timeout: Some(Duration::from_secs(15)),
                reply,
            }))
            .is_err()
        {
            return false;
        }
        matches!(answer.await, Ok(Ok(_)))
    }

    pub fn finish_worktree_gate(&self, ask: u64, cwd: Option<String>) {
        let _ = self.inbox.send(Msg::Gated { ask, cwd });
    }

    pub async fn local_spawn(&self) -> Option<u64> {
        let (reply, result) = oneshot::channel();
        self.inbox.send(Msg::LocalSpawn(reply)).ok()?;
        result.await.ok().flatten()
    }

    /// A ready adapter has no local stock process. A missing stock process alone
    /// is not evidence of an adapter (it could be asleep, reserved or in WSL).
    pub async fn ready_adapter(&self) -> bool {
        self.turn_target().await.is_ok_and(|target| !target.omp)
    }

    /// The process behind this authenticated managed view, never a caller's
    /// claimed PID. A restart changes the generation even if the PID repeats.
    pub async fn item_process(&self, peer: &str, tab: &str, session: &str) -> Option<(u32, u64)> {
        let (reply, result) = oneshot::channel();
        self.inbox
            .send(Msg::ItemProcess {
                peer: peer.into(),
                tab: tab.into(),
                session: session.into(),
                reply,
            })
            .ok()?;
        result.await.ok().flatten()
    }

    /// Revalidate the bot grant held by this exact lane, including a revoked or switched chat.
    pub async fn current_bot(&self) -> Option<String> {
        self.bot_query(None).await
    }

    /// Check the live session for a host call from this particular bot process.
    pub async fn recheck_bot(&self, spawn_id: u64) -> Option<String> {
        self.bot_query(Some(spawn_id)).await
    }

    async fn bot_query(&self, spawn_id: Option<u64>) -> Option<String> {
        let (reply, result) = oneshot::channel();
        self.inbox.send(Msg::CurrentBot(spawn_id, reply)).ok()?;
        result.await.ok().flatten()
    }

    pub async fn command_for_spawn(
        &self,
        command: LocalCommand,
        timeout: Duration,
        spawn: Option<u64>,
    ) -> LocalResult {
        // Only commands already admitted by from_page or built by the desktop reach
        // this path. Adapter queues include held edits and deferred steering replies.
        let kind = command.0["type"].as_str().unwrap_or_default();
        if matches!(command.1, Some(lane::PageGui::Queue))
            || matches!(
                kind,
                "get_context_report"
                    | "get_next_prompt"
                    | "get_session_stats"
                    | "get_session_mcp"
                    | "set_model"
                    | "set_fast_mode"
                    | "set_thinking_level"
                    | "get_settings"
                    | "set_setting"
                    | "new_session"
                    | "compact"
                    | "abort_maintenance"
                    // Desktop control sets up a fresh worker before sending its first
                    // prompt. These commands are never admitted by from_page.
                    | momo_base::control::TURN_SCOPE
                    | "agent_control_turn"
                    | "agent_control_worker"
                    | "agent_control_bot"
                    | "agent_control_sent"
                    | "agent_control_mail"
                    | "agent_control_item_mail"
                    | "agent_control_aside"
                    | "agent_control_a2ui_call"
                    | "agent_control_a2ui_form"
                    | "agent_control_confirm"
                    | "set_next_prompt_children"
            )
            || (spawn.is_some() && LocalCommand::is_page_abort(kind))
        {
            let target = self.turn_target().await?;
            if !target.omp {
                if spawn.is_some_and(|expected| expected != target.spawn) {
                    return Err(lane::disconnected());
                }
                return target.adapter_command(command, timeout).await.map(Some);
            }
        }
        let timeout_fault = command_timeout(
            timeout,
            command.0["type"].as_str().expect("page command type"),
        );
        let (reply, answer) = oneshot::channel();
        self.inbox
            .send(Msg::LocalCommand {
                spawn,
                command,
                timeout,
                reply,
            })
            .map_err(|_| lane::disconnected())?;
        let mut waiting = WaitingCommand {
            answer,
            cancel: Some(&self.inbox),
        };
        let result = tokio::time::timeout(timeout, &mut waiting.answer)
            .await
            .map_err(|_| timeout_fault)?;
        waiting.cancel = None;
        result.map_err(|_| lane::disconnected())?
    }
}

/// A page prepares its input for one generation. Only its bridge may hear the
/// origin and typed note. A restart before submission refuses the request.
pub struct TurnTarget {
    lane: LocalLane,
    generation: u64,
    spawn: u64,
    pub bridge: Option<bridge::Bridge>,
    omp: bool,
    person_prompt: bool,
    live: Option<tokio::sync::watch::Receiver<()>>,
}

impl LocalLane {
    pub async fn turn_target(&self) -> Result<TurnTarget, Fault> {
        let (reply, answer) = oneshot::channel();
        self.inbox
            .send(Msg::TurnTarget(reply))
            .map_err(|_| lane::disconnected())?;
        let (generation, spawn, bridge, omp) = answer.await.map_err(|_| lane::disconnected())??;
        Ok(TurnTarget {
            lane: self.clone(),
            generation,
            spawn,
            bridge,
            omp,
            person_prompt: false,
            live: None,
        })
    }

    pub fn same_lane(&self, other: &Self) -> bool {
        self.inbox.same_channel(&other.inbox)
    }
}

impl TurnTarget {
    /// Revocable until the lane actually admits this queued submission.
    pub fn while_live(mut self, live: tokio::sync::watch::Receiver<()>) -> Self {
        self.live = Some(live);
        self
    }

    /// Out-of-band evidence from the page ticket, never a command or model-supplied field.
    pub fn with_person_prompt(mut self) -> Self {
        self.person_prompt = true;
        self
    }

    /// An adapter has no stock process. Its normal dispatcher also owns deferred
    /// replies, queue updates, and the fence against a replaced session.
    pub async fn adapter_command(
        self,
        command: LocalCommand,
        timeout: Duration,
    ) -> Result<Value, Fault> {
        if self.omp {
            return Err(lane::disconnected());
        }
        // Keep these receipts separate from ascending turn tokens.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);
        let token = NEXT.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        self.submit_command(token, command.0, timeout).await
    }

    /// Enter the ordinary adapter/WSL/stock dispatcher, including history handoff
    /// and guest checks. The high bit separates native receipts from main's JS
    /// sequence numbers. No sequence is taken from the mirror's ordering buffer.
    pub async fn submit(
        self,
        token: u64,
        command: Value,
        timeout: Duration,
    ) -> Result<Value, Fault> {
        let kind = command["type"].as_str().unwrap_or_default();
        if kind == "abort_and_prompt" && !self.omp {
            let mut prompt = serde_json::json!({"type":"prompt","id":command["id"],"message":command["message"]});
            if let Some(images) = command.get("images") {
                prompt["images"] = images.clone();
            }
            let stop = self
                .submit_command(token, serde_json::json!({"type":"abort"}), timeout)
                .await?;
            if stop["success"] != true {
                return Ok(stop);
            }
            let mut response = self.submit_command(token, prompt, timeout).await?;
            response["command"] = Value::from(kind);
            return Ok(response);
        }
        if !LocalCommand::is_page_turn(kind) {
            return Err(Fault::invalid_params("Expected a turn submission"));
        }
        self.submit_command(token, command, timeout).await
    }

    async fn submit_command(
        &self,
        token: u64,
        command: Value,
        timeout: Duration,
    ) -> Result<Value, Fault> {
        let kind = command["type"].as_str().unwrap_or_default();
        let (reply, answer) = oneshot::channel();
        let (receipt, result) = oneshot::channel();
        let mut waiting = WaitingCommand {
            answer,
            cancel: Some(&self.lane.inbox),
        };
        self.lane
            .inbox
            .send(Msg::SubmitTurn {
                generation: self.generation,
                spawn: self.spawn,
                live: self.live.clone(),
                seq: token | lane::PAGE_SEQUENCE,
                person_prompt: self.person_prompt && kind == "prompt",
                command: serde_json::value::to_raw_value(&command).map_err(Fault::internal)?,
                receipt,
                reply,
            })
            .map_err(|_| lane::disconnected())?;
        let frame = tokio::time::timeout(timeout, async {
            result.await.map_err(|_| lane::disconnected())??;
            (&mut waiting.answer)
                .await
                .map_err(|_| lane::disconnected())??
                .ok_or_else(lane::disconnected)
        })
        .await
        .map_err(|_| command_timeout(timeout, kind))??;
        waiting.cancel = None;
        Ok(frame)
    }
}

/// Revocation is a board operation. The lane checks its own assignment before acting on a queued stop.
pub async fn revoke_item_worker(
    tab: &str,
    item: &str,
    generation: u64,
    session: Option<String>,
) -> Option<oneshot::Receiver<bool>> {
    let inbox = inbox_of(tab)?;
    let (reply, answer) = oneshot::channel();
    if inbox
        .send(Msg::RevokeItem {
            item: item.to_owned(),
            generation,
            session,
            reply,
        })
        .is_err()
    {
        return None;
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), answer)
        .await
        .ok()?
        .ok()?
}

/// Stock reads worktree.onExit at shutdown. Give the pool the settings of this live lane's bridge,
/// bounded even if the lane itself cannot service its inbox. A missed read keeps the last policy.
pub async fn worktree_lifecycle_settings(tab: &str) -> Option<Value> {
    let (reply, answer) = oneshot::channel();
    inbox_of(tab)?
        .send(Msg::WorktreeLifecycleSettings(reply))
        .ok()?;
    let raw = tokio::time::timeout(WORKTREE_EXIT_TIMEOUT, answer)
        .await
        .ok()?
        .ok()?
        .ok()??;
    serde_json::from_str(raw.get()).ok()
}

const WORKTREE_EXIT_TIMEOUT: Duration = Duration::from_secs(3);

/// Returns `true` when `tab` has a live sidecar lane registered in this core.
pub fn has_live_lane(tab: &str) -> bool {
    inbox_of(tab).is_some()
}

/// Live turn activity read directly from an active lane in `momo-core` (#140).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LaneLiveSnapshot {
    /// Active (running or streaming) tool call, else the newest tool call of the running turn: `(name, arguments)`.
    pub tool: Option<(String, Value)>,
    /// Current turn phase (`thinking`, `responding`, `tool_running`, `compacting`, `awaiting_approval`, `rate_limited`,
    /// `starting`, `cancelling`).
    pub phase: Option<String>,
    /// Current model (`provider/id`).
    pub model: Option<String>,
    pub speed: crate::agent::SpeedMode,
    /// A complete snapshot needs no further state or plan RPC.
    pub complete: bool,
    /// Committed session usage, including repeated prompt reads.
    pub total_tokens: u64,
    /// Already accounted for when written. The board omits these replays.
    pub cache_read: u64,
    /// Additional tokens in flight, replaced by the next usage record.
    pub pending_tokens: u64,
    /// Output tokens per second, and whether estimated from the stream.
    pub output_rate: Option<(f64, bool)>,
}

/// Returns `true` when `tab` has a live sidecar lane that is currently mid-turn.
pub async fn is_lane_busy(tab: &str) -> bool {
    let Some(inbox) = inbox_of(tab) else {
        return false;
    };
    let (reply, answer) = oneshot::channel();
    if inbox.send(Msg::IsBusy(reply)).is_err() {
        return false;
    }
    answer.await.unwrap_or(false)
}

/// Reads the live turn snapshot of a running local lane directly from `momo-core` without a main-process round-trip.
pub async fn lane_live_snapshot(tab: &str) -> Option<LaneLiveSnapshot> {
    let inbox = inbox_of(tab)?;
    let (reply, answer) = oneshot::channel();
    if inbox.send(Msg::LiveSnapshot(reply)).is_err() {
        return None;
    }
    tokio::time::timeout(std::time::Duration::from_secs(1), answer)
        .await
        .ok()?
        .ok()
}

#[cfg(any(test, feature = "test-support"))]
pub fn register_test_live_lane(
    tab: &str,
    snapshot: LaneLiveSnapshot,
) -> tokio::task::JoinHandle<()> {
    let (inbox, mut rx) = mpsc::unbounded_channel();
    let handle = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if let Msg::LiveSnapshot(reply) = msg {
                let _ = reply.send(snapshot.clone());
            }
        }
    });
    let mut tabs = TABS.relock();
    tabs.closed.remove(tab);
    tabs.live.entry(tab.to_owned()).or_default().inbox = Some(inbox);
    handle
}

/// An ordered lane for pool admission tests. Report every delivered command and settle its receipt.
#[cfg(any(test, feature = "test-support"))]
pub fn register_test_command_lane(tab: &str) -> mpsc::UnboundedReceiver<Value> {
    register_test_command_lane_with_state(tab, None)
}

#[cfg(any(test, feature = "test-support"))]
pub fn register_test_command_lane_with_state(
    tab: &str,
    state: Option<Value>,
) -> mpsc::UnboundedReceiver<Value> {
    register_test_command_lane_shared(tab, std::sync::Arc::new(Mutex::new(state)))
}

/// `register_test_command_lane_with_state` over state the test may change while the lane runs: each read sees it as
/// it is then, and each `get_messages` it answers counts in its `reads`; past `readLimit` reads, it fails.
/// `journaledMail` answers `get_journaled_mail` (the ids an adapter's journal answers for; none when absent).
#[cfg(any(test, feature = "test-support"))]
pub fn register_test_command_lane_shared(
    tab: &str,
    shared: std::sync::Arc<Mutex<Option<Value>>>,
) -> mpsc::UnboundedReceiver<Value> {
    let (inbox, mut rx) = mpsc::unbounded_channel();
    let (seen, requests) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let state = shared.relock().clone();
            match msg {
                Msg::ItemProcess {
                    peer,
                    tab,
                    session,
                    reply,
                } => {
                    let matches = state.as_ref().is_some_and(|s| {
                        s["itemWorkerPeer"] == peer
                            && s["itemWorkerTab"] == tab
                            && s["sessionFile"] == session
                    });
                    let _ = reply.send(matches.then_some((std::process::id(), 1)));
                }
                Msg::Bridge {
                    method,
                    params,
                    reply,
                    ..
                } if method == "agent_control.worker"
                    && state
                        .as_ref()
                        .is_some_and(|s| s["itemWorkerPeer"].is_string()) =>
                {
                    let mut worker: Value = serde_json::from_str(params.unwrap().get()).unwrap();
                    worker["type"] = "agent_control_worker".into();
                    seen.send(worker).unwrap();
                    let _ = reply.send(Ok(Some(
                        serde_json::value::to_raw_value(&serde_json::json!({"itemFence":1}))
                            .unwrap(),
                    )));
                }
                Msg::TurnTarget(reply) => {
                    let omp = state
                        .as_ref()
                        .and_then(|v| v["backend"]["kind"].as_str())
                        .is_none_or(|kind| kind == "omp");
                    let _ = reply.send(Ok((1, 1, None, omp)));
                }
                Msg::LocalCommand { command, reply, .. }
                    if command.0["type"] == "set_goal"
                        && state
                            .as_ref()
                            .is_some_and(|s| s["itemWorkerPeer"].is_string()) =>
                {
                    seen.send(command.0).unwrap();
                    let _ = reply.send(Ok(Some(
                        serde_json::json!({"success":true,"type":"response","command":"set_goal"}),
                    )));
                }
                Msg::LocalCommand { command, reply, .. }
                    if command.0["type"] == "get_messages"
                        && state.as_ref().is_some_and(|s| s["messages"].is_array()) =>
                {
                    let reads = state
                        .as_ref()
                        .and_then(|s| s["reads"].as_u64())
                        .unwrap_or(0)
                        + 1;
                    if let Some(state) = shared.relock().as_mut() {
                        state["reads"] = reads.into();
                    }
                    let limit = state.as_ref().and_then(|s| s["readLimit"].as_u64());
                    let answer = if limit.is_some_and(|limit| reads > limit) {
                        serde_json::json!({"success":false,"error":"The conversation could not be read"})
                    } else {
                        serde_json::json!({"success":true,"data":state})
                    };
                    let _ = reply.send(Ok(Some(answer)));
                }
                Msg::LocalCommand { command, reply, .. }
                    if command.0["type"] == "get_journaled_mail" =>
                {
                    // As a running adapter answers: the ids its journal answers for, none when it took none.
                    let ids = state
                        .as_ref()
                        .map(|s| s["journaledMail"].clone())
                        .filter(Value::is_array)
                        .unwrap_or_else(|| serde_json::json!([]));
                    let _ = reply.send(Ok(Some(serde_json::json!({"type":"response",
                        "command":"get_journaled_mail","success":true,"data":{"ids":ids}}))));
                }
                Msg::LocalCommand { command, reply, .. }
                    if command.0["type"] == "get_available_models"
                        && state.as_ref().is_some_and(|s| s["models"].is_array()) =>
                {
                    seen.send(command.0).unwrap();
                    let _ = reply.send(Ok(Some(serde_json::json!({
                        "type":"response","command":"get_available_models","success":true,"data":state
                    }))));
                }
                Msg::LocalCommand { command, reply, .. }
                    if command.0["type"] == "get_state" && state.is_some() =>
                {
                    let _=reply.send(Ok(Some(serde_json::json!({"type":"response","command":"get_state","success":true,"data":state}))));
                }
                Msg::LocalCommand { command, reply, .. }
                    if matches!(
                        command.0["type"].as_str(),
                        Some(
                            "get_transcript_page"
                                | "get_settings_schema"
                                | "get_session_spend"
                                | "queue_clear"
                        )
                    ) =>
                {
                    let gui = matches!(
                        (&command.1, command.0["type"].as_str()),
                        (Some(lane::PageGui::Transcript), Some("get_transcript_page"))
                            | (Some(lane::PageGui::Queue), Some("queue_clear"))
                            | (
                                Some(lane::PageGui::Bridge(GuiBridgeCommand::GetSettingsSchema)),
                                Some("get_settings_schema")
                            )
                            | (
                                Some(lane::PageGui::Bridge(GuiBridgeCommand::GetSessionSpend)),
                                Some("get_session_spend")
                            )
                    );
                    seen.send(serde_json::json!({"gui":gui,"command":command.0}))
                        .unwrap();
                    let _ = reply.send(Ok(Some(serde_json::json!({
                        "type":"response","command":command.0["type"],"success":true,"data":state
                    }))));
                }
                Msg::SubmitTurn {
                    command,
                    reply,
                    receipt,
                    live,
                    ..
                } => {
                    if live.is_some_and(|guard| guard.has_changed().is_err()) {
                        continue;
                    }
                    let value: Value = serde_json::from_str(command.get()).unwrap();
                    let response = serde_json::json!({"success":true,"type":"response","command":value["type"],"id":value["id"]});
                    seen.send(value).unwrap();
                    if !state.as_ref().is_some_and(|s| s["loseItemReply"] == true) {
                        let _ = reply.send(Ok(Some(response)));
                    }
                    let _ = receipt.send(Ok(()));
                }
                Msg::Seq(_, Command::Stock { command, reply, .. }) => {
                    seen.send(serde_json::from_str(command.get()).unwrap())
                        .unwrap();
                    let _ = reply.send(Ok(()));
                }
                // Only a test that says so reads the lane's own starts and stops.
                Msg::Seq(_, command) if state.as_ref().is_some_and(|s| s["lifecycle"] == true) => {
                    let row = match command {
                        Command::Sleep(reply) => {
                            let _ = reply.send(Ok(()));
                            serde_json::json!({"lifecycle":"checkpoint"})
                        }
                        Command::SleepStock { spawn, reply } => {
                            let _ = reply.send(true);
                            serde_json::json!({"lifecycle":"sleep","spawn":spawn})
                        }
                        Command::WhenExited(reply) => {
                            let _ = reply.send(true);
                            serde_json::json!({"lifecycle":"exited"})
                        }
                        Command::Restart {
                            cwd,
                            resume_session_path,
                        } => {
                            serde_json::json!({"lifecycle":"restart","cwd":cwd,"session":resume_session_path})
                        }
                        _ => continue,
                    };
                    let _ = seen.send(row);
                }
                _ => {}
            }
        }
    });
    TABS.relock().live.insert(
        tab.into(),
        Tab {
            inbox: Some(inbox),
            next: Some(1),
            ..Default::default()
        },
    );
    requests
}

/// What a scripted test lane was asked (`register_test_scripted_lane`): the command's type or the bridge method.
#[cfg(any(test, feature = "test-support"))]
pub struct TestRequest {
    pub kind: String,
    pub body: Value,
    answer: Box<dyn FnOnce(Option<Value>) + Send>,
}

#[cfg(any(test, feature = "test-support"))]
impl TestRequest {
    /// Settles the caller with `data`. Dropping the request instead reads as a lane that went away.
    pub fn answer(self, data: Value) {
        (self.answer)(Some(data));
    }

    /// The lane declines the command, as it does while it cannot take one.
    pub fn decline(self) {
        (self.answer)(None);
    }
}

/// A stock lane whose every command, turn and bridge request the test answers itself, when it chooses: a session
/// switch or a delivery can be held open while something else happens to the tab.
#[cfg(any(test, feature = "test-support"))]
pub fn register_test_scripted_lane(tab: &str) -> mpsc::UnboundedReceiver<TestRequest> {
    let (inbox, mut rx) = mpsc::unbounded_channel();
    let (seen, requests) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let wrap = |kind: &str, data: Option<Value>| {
            data.map(|data| {
                serde_json::json!({"type":"response","command":kind,"success":true,"data":data})
            })
        };
        while let Some(msg) = rx.recv().await {
            let request = match msg {
                Msg::TurnTarget(reply) => {
                    let _ = reply.send(Ok((1, 1, None, true)));
                    continue;
                }
                Msg::Bridge {
                    method,
                    params,
                    reply,
                    ..
                } => TestRequest {
                    kind: method,
                    body: params
                        .and_then(|raw| serde_json::from_str(raw.get()).ok())
                        .unwrap_or(Value::Null),
                    answer: Box::new(move |data| {
                        let raw = data.map(|v| serde_json::value::to_raw_value(&v).unwrap());
                        let _ = reply.send(Ok(raw));
                    }),
                },
                Msg::LocalCommand { command, reply, .. } => {
                    let kind = command.0["type"].as_str().unwrap_or_default().to_owned();
                    TestRequest {
                        kind: kind.clone(),
                        body: command.0,
                        answer: Box::new(move |data| {
                            let _ = reply.send(Ok(wrap(&kind, data)));
                        }),
                    }
                }
                Msg::SubmitTurn {
                    command,
                    reply,
                    receipt,
                    ..
                } => {
                    let body: Value = serde_json::from_str(command.get()).unwrap();
                    let kind = body["type"].as_str().unwrap_or_default().to_owned();
                    TestRequest {
                        kind: kind.clone(),
                        body,
                        answer: Box::new(move |data| {
                            let _ = reply.send(Ok(wrap(&kind, data)));
                            let _ = receipt.send(Ok(()));
                        }),
                    }
                }
                _ => continue,
            };
            if seen.send(request).is_err() {
                break;
            }
        }
    });
    TABS.relock().live.insert(
        tab.into(),
        Tab {
            inbox: Some(inbox),
            next: Some(1),
            ..Default::default()
        },
    );
    requests
}

/// A live lane whose omp's bridge takes every core-made request (`LocalLane::bridge`): each `(method, params)` it was
/// sent, in order.
#[cfg(any(test, feature = "test-support"))]
pub fn register_test_bridge_lane(
    tab: &str,
) -> (
    tokio::task::JoinHandle<()>,
    mpsc::UnboundedReceiver<(String, Value)>,
) {
    let (inbox, mut rx) = mpsc::unbounded_channel();
    let (seen, requests) = mpsc::unbounded_channel();
    let handle = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if let Msg::Bridge {
                method,
                params,
                reply,
                ..
            } = msg
            {
                let params = params
                    .and_then(|raw| serde_json::from_str(raw.get()).ok())
                    .unwrap_or(Value::Null);
                let _ = seen.send((method, params));
                let _ = reply.send(Ok(None));
            }
        }
    });
    let mut tabs = TABS.relock();
    tabs.closed.remove(tab);
    tabs.live.entry(tab.to_owned()).or_default().inbox = Some(inbox);
    (handle, requests)
}

#[cfg(any(test, feature = "test-support"))]
pub fn unregister_test_lane(tab: &str) {
    let mut tabs = TABS.relock();
    tabs.live.remove(tab);
}

/// Atomically updates `(account_id, backend, model_id, sub_provider)` on a live sidecar lane.
pub async fn set_tab_selection(
    tab: &str,
    account_id: String,
    backend: crate::agent::BackendId,
    model_id: String,
    sub_provider: Option<String>,
    isolated_env: BTreeMap<String, String>,
    custom_base_url: Option<String>,
) -> Result<(), Fault> {
    let Some(inbox) = inbox_of(tab) else {
        return Err(Fault::new(
            "not_found",
            format!("Tab `{tab}` has no active sidecar lane"),
        ));
    };
    let (reply, answer) = oneshot::channel();
    inbox
        .send(Msg::SetSelection {
            account_id,
            backend,
            model_id,
            sub_provider,
            isolated_env,
            custom_base_url,
            reply,
        })
        .map_err(|_| Fault::new("sidecar_disconnected", "Sidecar lane is closed"))?;
    answer.await.map_err(|_| {
        Fault::new(
            "sidecar_disconnected",
            "Sidecar lane ended before answering",
        )
    })?
}

fn tell(tab: &str, message: Msg) {
    if let Some(inbox) = inbox_of(tab) {
        let _ = inbox.send(message);
    }
}

// ---- requests about a tab -----------------------------------------------------------------------------------------

#[derive(Deserialize)]
struct Seq {
    tab: String,
    seq: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RestartParams {
    tab: String,
    seq: u64,
    cwd: Option<String>,
    resume_session_path: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DisposeParams {
    tab: String,
    seq: u64,
    stdin_grace_ms: Option<u64>,
}

#[derive(Deserialize)]
struct CwdParams {
    tab: String,
    seq: u64,
    cwd: String,
}

#[derive(Deserialize)]
struct SendParams {
    tab: String,
    seq: u64,
    frame: Box<RawValue>,
}

trait Sequenced {
    fn place(&self) -> (&str, u64);
}

macro_rules! sequenced {
    ($($params:ty),*) => {$(
        impl Sequenced for $params {
            fn place(&self) -> (&str, u64) {
                (&self.tab, self.seq)
            }
        }
    )*};
}
sequenced!(Seq, RestartParams, DisposeParams, CwdParams, SendParams);

/// A request that is applied in its turn and answers `{}`.
fn plain<P: Sequenced + serde::de::DeserializeOwned>(
    call: Call,
    build: impl FnOnce(P) -> Command,
) -> Answer {
    let params: P = match call.params() {
        Ok(params) => params,
        Err(fault) => return failed(fault),
    };
    let (tab, seq) = params.place();
    let (tab, seq) = (tab.to_owned(), seq);
    deliver(&tab, seq, build(params));
    done()
}

/// A request answered once the lane says so (`barrier`, `whenExited`).
fn waited(call: Call, build: impl FnOnce(u64, oneshot::Sender<()>) -> Command) -> Answer {
    let params: Seq = match call.params() {
        Ok(params) => params,
        Err(fault) => return failed(fault),
    };
    let (reply, answer) = oneshot::channel();
    deliver(&params.tab, params.seq, build(params.seq, reply));
    Box::pin(async move {
        // A lane that ended without answering has nothing left to wait for.
        let _ = answer.await;
        Reply::json(&Done {})
    })
}

/// Hibernate an active tab after checkpointing its session state; fails if checkpointing fails or
/// the confirmation channel disconnects before answering.
fn sleep_cmd(call: Call) -> Answer {
    let params: Seq = match call.params() {
        Ok(params) => params,
        Err(fault) => return failed(fault),
    };
    let (reply, answer) = oneshot::channel();
    deliver(&params.tab, params.seq, Command::Sleep(reply));
    Box::pin(await_sleep_confirmation(answer))
}

async fn await_sleep_confirmation(
    answer: oneshot::Receiver<Result<(), Fault>>,
) -> Result<Reply, Fault> {
    match answer.await {
        Ok(Ok(())) => Reply::json(&Done {}),
        Ok(Err(fault)) => Err(fault),
        Err(_) => Err(Fault::new(
            "checkpoint_disconnected",
            "Sidecar checkpoint channel disconnected before sleep confirmation",
        )),
    }
}

fn wake(call: Call) -> Answer {
    let params: Seq = match call.params() {
        Ok(params) => params,
        Err(fault) => return failed(fault),
    };
    let (reply, answer) = oneshot::channel();
    deliver(&params.tab, params.seq, Command::Wake(reply));
    Box::pin(async move {
        let result = answer.await.unwrap_or(lane::WakeResult {
            woke: false,
            status: "exited",
            session_path: None,
            cwd: String::new(),
            backend: None,
            resume_handle: None,
        });
        Reply::json(&result)
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommandParams {
    tab: String,
    seq: u64,
    command: Box<RawValue>,
    timeout_ms: Option<u64>,
}

fn send(call: Call) -> Answer {
    let params: SendParams = match call.params() {
        Ok(params) => params,
        Err(fault) => return failed(fault),
    };
    let fields = serde_json::from_str::<BTreeMap<String, &RawValue>>(params.frame.get());
    if let Ok(fields) = fields
        && let Some(fault) = guest_state::command_refusal(|key| fields.get(key).copied())
    {
        deliver(&params.tab, params.seq, Command::Refused);
        return failed(fault);
    }
    deliver(&params.tab, params.seq, Command::Send(params.frame));
    done()
}

/// A stock command: omp's correlated response, after every frame it sent before it went out as an event.
fn command(call: Call) -> Answer {
    let params: CommandParams = match call.params() {
        Ok(params) => params,
        Err(fault) => return failed(fault),
    };
    let (id, seq, command, mut answer) = params.numbered();
    deliver(&id, seq, command);
    Box::pin(async move { wait_command(call.scope, &mut answer).await })
}

impl CommandParams {
    fn numbered(self) -> (String, u64, Command, oneshot::Receiver<Result<(), Fault>>) {
        let (reply, answer) = oneshot::channel();
        (
            self.tab,
            self.seq,
            Command::Stock {
                seq: self.seq,
                command: self.command,
                timeout: self.timeout_ms.map(Duration::from_millis),
                reply,
            },
            answer,
        )
    }
}

async fn wait_command(
    scope: Scope,
    answer: &mut oneshot::Receiver<Result<(), Fault>>,
) -> Result<Reply, Fault> {
    // Main's own timeout cancels the call: the lane forgets the command, and omp's late answer is a frame.
    tokio::select! {
        answer = answer => match answer {
            Ok(Ok(())) => Reply::json(&Done {}),
            Ok(Err(fault)) => Err(fault),
            Err(_) => Err(Fault::new("sidecar_disconnected", "Sidecar disconnected")),
        },
        () = scope.on_cancel() => Err(Fault::cancelled()),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SpawnRead {
    tab: String,
    seq: u64,
    spawn_id: u64,
}

impl SpawnRead {
    fn bridge(&self) -> oneshot::Receiver<(bridge::Bridge, String)> {
        let (reply, target) = oneshot::channel();
        deliver(
            &self.tab,
            self.seq,
            Command::SpawnBridge {
                spawn_id: self.spawn_id,
                reply,
            },
        );
        target
    }
}

#[derive(Serialize)]
struct ReadAnswer<T> {
    result: T,
}

async fn read_transcript(
    bridge: &bridge::Bridge,
    command: &Value,
    cached: Option<&crate::sessions::transcript::Cached>,
) -> Result<crate::sessions::transcript::Answer, Fault> {
    crate::sessions::transcript::read(command, cached, |params| async move {
        let raw = serde_json::value::to_raw_value(&params).map_err(Fault::internal)?;
        bridge
            .request("sessions.transcript", Some(raw), None)
            .await?
            .ok_or_else(|| Fault::internal("Empty stock transcript page"))
    })
    .await
}

fn transcript(call: Call) -> Answer {
    use crate::sessions::transcript::Cached;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Transcript {
        tab: String,
        seq: u64,
        spawn_id: u64,
        command: Value,
        cached: Option<Cached>,
    }
    let Transcript {
        tab,
        seq,
        spawn_id,
        command,
        cached,
    } = match call.params() {
        Ok(p) => p,
        Err(fault) => return failed(fault),
    };
    let target = SpawnRead { tab, seq, spawn_id }.bridge();
    Box::pin(async move {
        tokio::select! {
            biased;
            () = call.scope.on_cancel() => Err(Fault::cancelled()),
            result = async {
                let (bridge, _) = target.await.map_err(|_| lane::no_bridge())?;
                let result = read_transcript(&bridge, &command, cached.as_ref()).await?;
                Reply::json(&ReadAnswer { result })
            } => result,
        }
    })
}

fn turn_edits(call: Call) -> Answer {
    let params: SpawnRead = match call.params() {
        Ok(p) => p,
        Err(fault) => return failed(fault),
    };
    let target = params.bridge();
    Box::pin(async move {
        tokio::select! {
            biased;
            () = call.scope.on_cancel() => Err(Fault::cancelled()),
            read = async {
                let (bridge, cwd) = target.await.map_err(|_| lane::no_bridge())?;
                let result = crate::turn_edits::live(&bridge, cwd).await?;
                Reply::json(&ReadAnswer { result })
            } => read,
        }
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QueueParams {
    tab: String,
    seq: u64,
    spawn_id: u64,
    bridge_connected: bool,
    command: Box<RawValue>,
}

fn queue_command(call: Call) -> Answer {
    let params: QueueParams = match call.params() {
        Ok(params) => params,
        Err(fault) => return failed(fault),
    };
    let (reply, answer) = oneshot::channel();
    deliver(
        &params.tab,
        params.seq,
        Command::Queue {
            spawn_id: params.spawn_id,
            bridge_connected: params.bridge_connected,
            command: params.command,
            reply,
        },
    );
    Box::pin(async move {
        let result = answer
            .await
            .map_err(|_| Fault::new("sidecar_disconnected", "Sidecar disconnected"))??;
        Reply::json(&BridgeAnswer {
            result: Some(result),
        })
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DesktopProcessParams {
    tab: String,
    seq: u64,
    spawn_id: u64,
    action: lane::DesktopProcessAction,
}

fn desktop_process(call: Call) -> Answer {
    let params: DesktopProcessParams = match call.params() {
        Ok(params) => params,
        Err(fault) => return failed(fault),
    };
    let (reply, answer) = oneshot::channel();
    deliver(
        &params.tab,
        params.seq,
        Command::DesktopProcess {
            spawn_id: params.spawn_id,
            action: params.action,
            reply,
        },
    );
    Box::pin(async move { Reply::json(&answer.await.unwrap_or(false)) })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BridgeParams {
    #[serde(skip)]
    judge: Option<Judge>,
    tab: String,
    seq: u64,
    method: String,
    spawn_id: Option<u64>,
    #[serde(default, deserialize_with = "keep_null")]
    params: Option<Box<RawValue>>,
    timeout_ms: Option<u64>,
}

/// Unlike a direct bridge request, a GUI command cannot choose a method, payload or another spawn.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GuiBridgeParams {
    tab: String,
    seq: u64,
    spawn_id: u64,
    command: GuiBridgeCommand,
    #[serde(default, deserialize_with = "keep_null")]
    image: Option<Box<RawValue>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum GuiBridgeCommand {
    JudgeAvailable,
    JudgePreviewCheck,
    GetAdvisorStats,
    GetCheckoutPeers,
    GetDirectories,
    RegenerateSessionTitle,
    AbortMaintenance,
    GetForceTool,
    GetContextReport,
    PreviewShareSession,
    GetCopyTargets,
    GetLastLink,
    GetSettingsSchema,
    GetModelRoleMetadata,
    GetModelSetupFacts,
    GetSessionSpend,
    GetRecentModels,
    GetNextPrompt,
    WorktreeLifecycleSettings,
}

struct GuiRequest {
    judge: Option<Judge>,
    method: &'static str,
    params: Option<Box<RawValue>>,
}

impl GuiBridgeCommand {
    fn request(self, image: Option<Box<RawValue>>) -> GuiRequest {
        let empty_params = || Some(RawValue::from_string("{}".into()).expect("empty JSON object"));
        let judge = match self {
            GuiBridgeCommand::JudgeAvailable => Some(Judge::Available),
            GuiBridgeCommand::JudgePreviewCheck => Some(Judge::Preview),
            _ => None,
        };
        let (method, params) = match self {
            GuiBridgeCommand::JudgeAvailable => ("judge_assist.available", empty_params()),
            GuiBridgeCommand::JudgePreviewCheck => {
                #[derive(Serialize)]
                struct Preview {
                    #[serde(skip_serializing_if = "Option::is_none")]
                    image: Option<Box<RawValue>>,
                }
                (
                    "judge_assist.preview_check",
                    Some(
                        serde_json::value::to_raw_value(&Preview { image })
                            .expect("raw JSON image"),
                    ),
                )
            }
            GuiBridgeCommand::GetAdvisorStats => ("advisor_stats", empty_params()),
            GuiBridgeCommand::GetCheckoutPeers => ("checkout_peers.get", empty_params()),
            GuiBridgeCommand::GetDirectories => ("workspace.directories", None),
            GuiBridgeCommand::RegenerateSessionTitle => ("regenerate_title", None),
            GuiBridgeCommand::AbortMaintenance => ("composer.abort_maintenance", None),
            GuiBridgeCommand::GetForceTool => ("composer.get_force_tool", None),
            GuiBridgeCommand::GetContextReport => ("composer.context_report", None),
            GuiBridgeCommand::PreviewShareSession => ("composer.share_preview", None),
            GuiBridgeCommand::GetCopyTargets => ("composer.copy_targets", None),
            GuiBridgeCommand::GetLastLink => ("composer.last_link", None),
            GuiBridgeCommand::GetSettingsSchema => ("settings_schema", None),
            GuiBridgeCommand::GetModelRoleMetadata => ("model_role_metadata", None),
            GuiBridgeCommand::GetModelSetupFacts => ("model_setup_facts", None),
            GuiBridgeCommand::GetSessionSpend => ("session_spend", None),
            GuiBridgeCommand::GetRecentModels => ("recent_models", None),
            GuiBridgeCommand::GetNextPrompt => ("next_prompt_state", None),
            GuiBridgeCommand::WorktreeLifecycleSettings => ("worktree_lifecycle_settings", None),
        };
        GuiRequest {
            judge,
            method,
            params,
        }
    }
}

impl From<GuiBridgeParams> for BridgeParams {
    fn from(gui: GuiBridgeParams) -> Self {
        let request = gui.command.request(gui.image);
        Self {
            judge: request.judge,
            tab: gui.tab,
            seq: gui.seq,
            method: request.method.into(),
            spawn_id: Some(gui.spawn_id),
            params: request.params,
            timeout_ms: None,
        }
    }
}

/// A field that is present holds a value even when it is `null`: `{"params": null}` is not an absent `params`.
fn keep_null<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Box<RawValue>>, D::Error> {
    Box::<RawValue>::deserialize(deserializer).map(Some)
}

#[derive(Serialize)]
struct BridgeAnswer {
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Box<RawValue>>,
}

enum Judge {
    Available,
    Preview,
}

impl Judge {
    /// A bridge failure or an unreadable verdict is a successful "did not decide" for the tab.
    fn answer(&self, raw: Option<&RawValue>) -> Value {
        let value: Value = raw
            .and_then(|v| serde_json::from_str(v.get()).ok())
            .unwrap_or_default();
        match self {
            Self::Available => serde_json::json!({ "available": value["available"] == true }),
            Self::Preview => serde_json::json!({
                "problem": value["problem"].as_str().filter(|s| matches!(*s, "blank" | "error")),
                "judged": value["judged"] == true
            }),
        }
    }
}

/// A request to this spawn's bridge.
fn bridge_request<P: serde::de::DeserializeOwned + Into<BridgeParams>>(call: Call) -> Answer {
    let params = match call.params::<P>() {
        Ok(params) => params.into(),
        Err(fault) => return failed(fault),
    };
    let (reply, answer) = oneshot::channel();
    deliver(
        &params.tab,
        params.seq,
        Command::Bridge {
            spawn_id: params.spawn_id,
            method: params.method,
            params: params.params,
            timeout: params.timeout_ms.map(Duration::from_millis),
            reply,
        },
    );
    let scope = call.scope;
    Box::pin(async move {
        tokio::select! {
            answer = answer => {
                let result = answer.unwrap_or_else(|_| Err(Fault::new("bridge_disconnected", "gui-bridge not connected")));
                match params.judge {
                    Some(judge) => Reply::json(&serde_json::json!({ "result": judge.answer(result.ok().flatten().as_deref()) })),
                    None => Reply::json(&BridgeAnswer { result: result? }),
                }
            },
            () = scope.on_cancel() => Err(Fault::cancelled()),
        }
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BotOpenParams {
    kind: String,
    bot_id: String,
    bot_chat_port: u64,
    #[serde(flatten)]
    open: OpenParams,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BotQuery {
    tab: String,
    seq: u64,
    spawn_id: Option<u64>,
}

fn bot_query(call: Call, effect: bool) -> Answer {
    let p: BotQuery = match call.params() {
        Ok(params) => params,
        Err(fault) => return failed(fault),
    };
    if effect != p.spawn_id.is_some() {
        return failed(Fault::new("invalid_params", "Expected the receiving spawn"));
    }
    let (reply, answer) = oneshot::channel();
    deliver(
        &p.tab,
        p.seq,
        Command::BotQuery {
            spawn_id: p.spawn_id,
            reply,
        },
    );
    Box::pin(async move { Reply::json(&answer.await.unwrap_or_default()) })
}

/// Makes the tab's lane. Answers only once the tab is disposed and every omp it started has exited, so main learns of
/// a lost core by this request's rejection.
fn open(call: Call, bot: bool) -> Answer {
    PoolLaunch::prepare(&call, bot, OpeningCommands::default())
        .and_then(|launch| launch.open(call.events))
        .map_or_else(failed, |(_, exited)| exited)
}

/// The local mirror reserves one sequence number for each command included with a pool open.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct OpeningCommands {
    gate_on_open: bool,
    start_on_open: Option<FirstStart>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FirstStart {
    #[serde(default)]
    restart: bool,
    cwd: Option<String>,
    resume_session_path: Option<String>,
}

/// Resolved launch inputs and, for a dedicated bot chat, its checked host grant. Preparing the
/// launch does not create a lane, so the pool can admit it against the entry before opening it.
pub struct PoolLaunch {
    params: OpenParams,
    bot: Option<bot::BotChat>,
    commands: OpeningCommands,
}

impl PoolLaunch {
    pub fn from_call(call: &Call, bot: bool) -> Result<Self, Fault> {
        Self::prepare(call, bot, call.params()?)
    }

    fn prepare(call: &Call, bot: bool, commands: OpeningCommands) -> Result<Self, Fault> {
        let (params, grant) = if bot {
            let params: BotOpenParams = call.params()?;
            let open = params.open;
            if params.kind != "agent"
                || !open.bridge
                || (open.session_path.is_none() && (!open.fresh || !open.is_new.unwrap_or(true)))
            {
                return Err(Fault::new(
                    "invalid_params",
                    "A bot needs its own local launch",
                ));
            }
            let grant = bot::BotChat::open(
                params.bot_chat_port,
                params.bot_id,
                &open.cwd,
                open.session_path.as_deref(),
            )?;
            (open, Some(grant))
        } else {
            (call.params()?, None)
        };
        Ok(Self {
            params,
            bot: grant,
            commands,
        })
    }

    pub fn lane_id(&self) -> &str {
        &self.params.tab
    }

    /// Only the owning host can authorize a role pool for the first adapter handshake.
    pub fn set_worker_pool(&mut self, pool: crate::usage::rotation::WorkerPool) {
        self.params.spawn_pool = Some(pool);
    }

    pub fn desktop_inputs(&self) -> (Option<&str>, Option<&str>, bool) {
        (
            self.params.prefs_file.as_deref(),
            self.params.effort.as_deref(),
            self.bot.is_some(),
        )
    }

    /// The owner is installed before even the first provisional start is allowed to run.
    pub fn open_desktop(
        self,
        events: Events,
        host: std::sync::Arc<dyn DesktopHost>,
    ) -> Result<(LocalLane, Answer), Fault> {
        self.open_with(events, Some(host))
    }

    /// Bind the exact inbox before returning. The answer keeps the opening connection informed
    /// until disposal and process exit, just as it does for a standalone sidecar.
    pub fn open(self, events: Events) -> Result<(LocalLane, Answer), Fault> {
        self.open_with(events, None)
    }

    fn open_with(
        self,
        events: Events,
        desktop: Option<std::sync::Arc<dyn DesktopHost>>,
    ) -> Result<(LocalLane, Answer), Fault> {
        let Self {
            params,
            bot,
            commands,
        } = self;
        let (reply, answer) = oneshot::channel();
        let mut tabs = TABS.relock();
        if tabs.closed.contains_key(&params.tab) {
            return Err(Fault::new("tab_closed", "The tab was disposed"));
        }
        let (tab, seq) = (params.tab.clone(), params.seq);
        let entry = tabs.live.entry(tab).or_default();
        if entry.inbox.is_some() {
            return Err(Fault::new("tab_open", "The tab already has a lane"));
        }
        // A request the previous numbering left behind is stale.
        entry.buffer.retain(|at, _| *at > seq);
        if params.route {
            crate::hooks::route(&params.tab);
        }
        let inbox = lane::Lane::open(params, bot, events.clone(), reply, desktop);
        entry.inbox = Some(inbox.clone());
        entry.events = Some(events);
        entry.next = Some(seq + 1);
        if commands.gate_on_open {
            entry.buffer.insert(seq + 1, Command::Gate);
        }
        if let Some(start) = commands.start_on_open {
            let command = if start.restart {
                Command::Restart {
                    cwd: start.cwd,
                    resume_session_path: start.resume_session_path,
                }
            } else {
                Command::Start
            };
            entry
                .buffer
                .insert(seq + 1 + u64::from(commands.gate_on_open), command);
        }
        entry.drain();
        let exited: Answer = Box::pin(async move {
            match answer.await {
                Ok(Ok(())) | Err(_) => Reply::json(&Done {}),
                Ok(Err(fault)) => Err(fault),
            }
        });
        Ok((LocalLane { inbox }, exited))
    }
}

// ---- the answers to the lane's asks -------------------------------------------------------------------------------

#[derive(Deserialize)]
struct ResolvedParams {
    tab: String,
    ask: u64,
    outcome: String,
    message: Option<String>,
}

fn resolved(call: Call) -> Answer {
    match call.params::<ResolvedParams>() {
        Ok(p) => {
            tell(
                &p.tab,
                Msg::Resolved {
                    ask: p.ask,
                    outcome: p.outcome,
                    message: p.message,
                },
            );
            done()
        }
        Err(fault) => failed(fault),
    }
}

#[derive(Deserialize)]
struct LaunchedParams {
    tab: String,
    ask: u64,
    start: Option<LaunchInputs>,
    #[serde(rename = "hostTools")]
    host_tools: Option<serde_json::Value>,
    error: Option<String>,
}

fn launched(call: Call) -> Answer {
    match call.params::<LaunchedParams>() {
        Ok(p) => {
            tell(
                &p.tab,
                Msg::Launched {
                    ask: p.ask,
                    start: p.start,
                    host_tools: p.host_tools,
                    error: p.error,
                },
            );
            done()
        }
        Err(fault) => failed(fault),
    }
}

#[derive(Deserialize)]
struct PlanParams {
    tab: String,
    ask: u64,
    plan: Plan,
}

fn exit_plan(call: Call) -> Answer {
    match call.params::<PlanParams>() {
        Ok(p) => {
            tell(
                &p.tab,
                Msg::ExitPlan {
                    ask: p.ask,
                    plan: p.plan,
                },
            );
            done()
        }
        Err(fault) => failed(fault),
    }
}

#[derive(Deserialize)]
struct GatedParams {
    tab: String,
    ask: u64,
    cwd: Option<String>,
}

fn gated(call: Call) -> Answer {
    match call.params::<GatedParams>() {
        Ok(p) => {
            tell(
                &p.tab,
                Msg::Gated {
                    ask: p.ask,
                    cwd: p.cwd,
                },
            );
            done()
        }
        Err(fault) => failed(fault),
    }
}

#[derive(Deserialize)]
struct SlowLogParams {
    tab: String,
    ask: u64,
    #[serde(default)]
    lines: Vec<String>,
}

fn slow_log(call: Call) -> Answer {
    match call.params::<SlowLogParams>() {
        Ok(p) => {
            tell(
                &p.tab,
                Msg::SlowLog {
                    ask: p.ask,
                    lines: p.lines,
                },
            );
            done()
        }
        Err(fault) => failed(fault),
    }
}

#[derive(Deserialize)]
struct FreedParams {
    tab: String,
    ask: u64,
    outcome: String,
}

fn session_freed(call: Call) -> Answer {
    match call.params::<FreedParams>() {
        Ok(p) => {
            tell(
                &p.tab,
                Msg::SessionFreed {
                    ask: p.ask,
                    free: p.outcome == "free",
                },
            );
            done()
        }
        Err(fault) => failed(fault),
    }
}

// ---- the app's ----------------------------------------------------------------------------------------------------

#[derive(Deserialize)]
struct HoldParams {
    hold: bool,
}

/// `hold: true` keeps every start back (the launch's reap of leftover omps is running); `false` lets them go.
fn hold_starts(call: Call) -> Answer {
    match call.params::<HoldParams>() {
        Ok(p) => {
            if p.hold {
                queue::queue().hold();
            } else {
                queue::queue().release_hold();
            }
            done()
        }
        Err(fault) => failed(fault),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StopAllParams {
    bound_ms: u64,
}

#[derive(Serialize)]
struct Told {
    told: u32,
}

/// Asks every lane named by `chosen` to stop its omps, and waits for their exits, at most `bound`. How many omps were
/// told to stop.
async fn stop_lanes(
    chosen: impl Fn(&Tab) -> bool,
    message: impl Fn(oneshot::Sender<lane::Stopped>) -> Msg,
    bound: Duration,
) -> u32 {
    let inboxes: Vec<_> = TABS
        .relock()
        .live
        .values()
        .filter(|tab| chosen(tab))
        .filter_map(|tab| tab.inbox.clone())
        .collect();
    let mut told = 0;
    let mut exits = Vec::new();
    for inbox in inboxes {
        let (reply, mut answer) = oneshot::channel();
        if inbox.send(message(reply)).is_err() {
            continue;
        }
        // A send racing Lane::end can land after the final drain. Holding the inbox
        // then keeps the unanswered message alive. The lane replies before closing,
        // so keep any receipt that arrived between polling the answer and the close.
        let stopped = tokio::select! {
            result = &mut answer => result.ok(),
            () = inbox.closed() => answer.try_recv().ok(),
        };
        if let Some(stopped) = stopped {
            told += stopped.told;
            exits.extend(stopped.done);
        }
    }
    let _ = tokio::time::timeout(bound, lane::wait_all(exits)).await;
    told
}

/// The quit: every lane's omp is stopped as a stop stops it, bounded as `OmpProcesses.stopAll` was.
fn stop_all(call: Call) -> Answer {
    let params: StopAllParams = match call.params() {
        Ok(params) => params,
        Err(fault) => return failed(fault),
    };
    Box::pin(async move {
        let told = stop_lanes(
            |_| true,
            Msg::StopAll,
            Duration::from_millis(params.bound_ms),
        )
        .await;
        crate::agent::backends::detect::terminate_all_cli_process_groups();
        Reply::json(&Told { told })
    })
}

/// Ends every lane whose opening call came over the output `events` writes to (or over one that is gone): the
/// connection ended, and what waited on its omps has nobody to answer. The omps end with the core's pipes besides.
///
/// Only lanes owned by `events` are shut down here (each lane tears down its own process tree);
/// active POSIX CLI process groups belonging to other live connections are NEVER reaped on an
/// unrelated client EOF.
pub async fn close_all(events: &Events) {
    stop_lanes(
        |tab| {
            tab.events
                .as_ref()
                .is_some_and(|own| !own.reaches_another(events))
        },
        Msg::Shutdown,
        CLOSE_WAIT,
    )
    .await;
}

#[cfg(test)]
mod sleep_confirmation_tests {
    use super::*;

    #[tokio::test]
    async fn checkpoint_channel_disconnect_returns_explicit_error() {
        let (tx, rx) = oneshot::channel::<Result<(), Fault>>();
        drop(tx);
        let err = match await_sleep_confirmation(rx).await {
            Ok(_) => panic!("dropped sleep confirmation channel must error instead of succeeding"),
            Err(err) => err,
        };
        assert_eq!(err.code, "checkpoint_disconnected");

        let (tx_fault, rx_fault) = oneshot::channel::<Result<(), Fault>>();
        let _ = tx_fault.send(Err(Fault::new("io_error", "disk full")));
        let propagated = match await_sleep_confirmation(rx_fault).await {
            Ok(_) => panic!("checkpoint fault must propagate"),
            Err(err) => err,
        };
        assert_eq!(propagated.code, "io_error");

        let (tx_ok, rx_ok) = oneshot::channel::<Result<(), Fault>>();
        let _ = tx_ok.send(Ok(()));
        assert!(await_sleep_confirmation(rx_ok).await.is_ok());
    }
}
