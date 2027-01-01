//! One tab's lane: a task that owns all of the tab's state and takes one message at a time (was the state machine of
//! `SidecarManager` in `src/main/sidecar.ts`). Main's `SidecarManager` is the lane's client and keeps a mirror of its
//! status; every closure of `SidecarOptions` (prefs, omp resolution, environment, launch profiles, the session tag, the
//! gate, the logs) stays main's, and the lane asks it by event (`sidecar.resolve`, `sidecar.launch`, `sidecar.exit`,
//! `sidecar.gateAsk`, `sidecar.slow`, `sidecar.sessionWait`), taking the answer as a request.
//!
//! Every `@code` tag of `formal/tab-session` and `formal/session-processes` that pointed into `sidecar.ts` points here.
//! A continuation that outlives the synchronous step (an ask's answer, the start queue, a bridge connect, the entry-id
//! fetch) names the generation it was made for, and is dropped when the lane has moved on (`is_live`).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot, watch};

#[path = "lane_gui.rs"]
mod lane_gui;
pub(super) use lane_gui::PageGui;
use lane_gui::{Barrier, LocalReply};

#[path = "lane_suggest.rs"]
mod lane_suggest;

use super::agent_lane::{
    ActiveAgent, AgentBackend, DispatchOutcome, HibernatedAgent, PendingSwitchReply, StartedAgent,
    StockTurn,
};
use super::bot::BotChat;
use super::bridge::{Bridge, CONNECT_TIMEOUT, Out, Sink, new_address, remove_address};
use super::chips::{Chips, Lane as ChipLane};
use super::frames::{Decoded, Decoder, head_of, js_trim, strip_vt_control_characters, supports_v2};
use super::guest_state;
#[cfg(any(test, feature = "test-support"))]
use super::guest_state::Probe;
use super::handoff;
use super::held_queue;
use super::launch::{
    LaunchInputs, MAX_RESTART_ATTEMPTS, Open, WINDOWS_SESSION_END_EXIT_CODE, file_exists,
    restart_delay, session_open,
};
use super::messages::{RunMessageBuffer, complete_run_messages};
use super::process::{self, Exit, Start, pump_stderr, pump_stdout, signal_name};
use super::queue::{Slot, queue};
use super::queue_commands::{self, Continuation, Step};
use super::stop::{Proc, StdinMsg, Timing};
use super::stream::Stream;
use super::wsl_lane::{self, Notice, Reason};
pub use crate::agent::stock_tail::stock_session_tail;
use crate::agent::{AgentEvent, BackendId, DirectApiConfig, ResumeHandle};
use crate::relock::Relock;
use crate::server::{Events, Fault};

/// stderr lines kept per spawn for the crash report.
const STDERR_TAIL_LINES: usize = 20;
/// Cap on the stderr excerpt appended to the user-visible restart reason.
const STDERR_REASON_CHARS: usize = 240;
/// How long `agent_end` (and every frame behind it) may wait for its entry ids.
const ENTRY_ID_TIMEOUT: Duration = Duration::from_millis(5_000);
/// Longest wait after `exit` for the child's stderr to finish draining (a shim's grandchild may hold it open).
const STDERR_DRAIN: Duration = Duration::from_millis(1_000);
/// How long a started omp may stay silent before its tab says so (the owner's rule, 9 Nov 2026: a live omp is never
/// stopped or failed for being slow; only Restart stops it).
const START_SLOW: Duration = Duration::from_millis(20_000);
/// How long a start waits on its spawn environment before it goes on without the login shell's (main's `START_INPUT_MS`).
const START_INPUT: Duration = Duration::from_millis(45_000);
/// How long the lane's own protocol commands (`negotiate_protocol`, the filter) may wait for an answer
/// (`RpcClient`'s default timeout).
pub const COMMAND_TIMEOUT: Duration = Duration::from_millis(8_000);
const QUEUE_STOCK_TIMEOUT: Duration = Duration::from_secs(120);
/// `--model` of a spawn that boots on the configured default model (`DEFAULT_ROLE_MODEL_SELECTOR`).
const DEFAULT_MODEL_SELECTOR: &str = "@default";
const OWNED_TEXT: &str = "This session is still open in another omp process.";

/// The `--model` stock omp gets for a model and the sub-provider it is picked under: `<subProvider>/<model>`, or the
/// model as given when it already starts with `<subProvider>/` (case-insensitive, as `accounts-bridge.ts`
/// `modelSpec`), or has no sub-provider. A model id that holds a `/` of its own
/// (`anthropic/claude-sonnet-4-6` under `openrouter`) still gets the prefix, or omp would resolve its first segment
/// as the provider. None for no model.
pub fn omp_model_selector(model: Option<&str>, sub_provider: Option<&str>) -> Option<String> {
    let raw = model.and_then(crate::agent::concrete_model)?;
    match sub_provider
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "omp")
    {
        Some(sub)
            if !raw
                .to_ascii_lowercase()
                .starts_with(&format!("{}/", sub.to_ascii_lowercase())) =>
        {
            Some(format!("{sub}/{raw}"))
        }
        _ => Some(raw.to_owned()),
    }
}

/// Stock resolves roles only in CLI selectors. A model override in a stock RPC
/// is a concrete id. Leave the current model alone when an old client sends a role.
fn clean_omp_model(command: &mut Value) -> bool {
    if !matches!(
        command["type"].as_str(),
        Some("set_model" | "switch_session" | "open_session" | "prompt" | "abort_and_prompt")
    ) {
        return false;
    }
    let Some(map) = command.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    for key in ["modelId", "model"] {
        if let Some(id) = map.get(key).and_then(Value::as_str)
            && !id.trim().is_empty()
            && crate::agent::concrete_model(id).is_none()
        {
            map.remove(key);
            changed = true;
        }
    }
    if changed {
        map.remove("provider");
        map.remove("subProvider");
        if map.get("type").and_then(Value::as_str) == Some("set_model") {
            map.insert("type".into(), json!("get_state"));
        }
    }
    changed
}

fn cleaned_omp_frame(frame: &RawValue) -> Option<Box<RawValue>> {
    if !frame.get().contains("\"model") && !frame.get().contains("\\u") {
        return None;
    }
    let mut command: Value = serde_json::from_str(frame.get()).ok()?;
    if !clean_omp_model(&mut command) {
        return None;
    }
    serde_json::value::to_raw_value(&command).ok()
}

/// Stock commands after which the sidecar's session identity is unknown until the next `get_state`.
/// Commands that put the tab on another session (or reopen one): every one goes through the handoff authority.
const SESSION_CHANGING_COMMANDS: [&str; 6] = [
    "new_session",
    "switch_session",
    "fork",
    "branch",
    "handoff",
    "open_session",
];

/// Inputs that start an agent run and so carry the handoff.
const INPUT_COMMANDS: [&str; 2] = ["prompt", "abort_and_prompt"];

pub(super) fn disconnected() -> Fault {
    Fault::new("sidecar_disconnected", "Sidecar disconnected")
}

/// What an adapter answers from the session as it is, changing nothing: it can be left out when nobody waits for it.
fn adapter_read(kind: &str) -> bool {
    matches!(
        kind,
        "get_state"
            | "get_queue"
            | "get_transcript"
            | "get_transcript_page"
            | "read_image_blob"
            | "get_messages"
            | "get_journaled_mail"
            | "get_last_assistant_text"
            | "get_goal"
    )
}

fn queue_json_error(error: serde_json::Error) -> Fault {
    Fault::new("queue_error", error.to_string())
}

pub(super) fn no_bridge() -> Fault {
    Fault::new("bridge_disconnected", "gui-bridge not connected")
}

/// A stock command's answer is an event (`sidecar.answer`, in order with the frames); this settles the request behind it.
pub(super) type StockReply = oneshot::Sender<Result<(), Fault>>;
/// A ✨ (`regenerate_session_title`) request on a tab of another backend, answered once its title request ends: the
/// command's seq, its response id and its caller.
pub(super) type TitleAnswer = (u64, String, StockReply);
pub type BridgeReply = oneshot::Sender<Result<Option<Box<RawValue>>, Fault>>;
type QueueReply = oneshot::Sender<Result<Box<RawValue>, Fault>>;

type BotReply = oneshot::Sender<Option<String>>;

pub enum BotCheck {
    Start(u64),
    Call(BotReply),
}

/// Result of a transparent `sidecar.wake` request on a tab lane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeResult {
    pub woke: bool,
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_path: Option<String>,
    pub cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<BackendId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume_handle: Option<ResumeHandle>,
}

/// What main sent that the lane applies in `seq` order.
pub enum Command {
    Start,
    Restart {
        cwd: Option<String>,
        resume_session_path: Option<String>,
    },
    Kill,
    Sleep(oneshot::Sender<Result<(), Fault>>),
    SleepStock {
        spawn: Option<u64>,
        reply: oneshot::Sender<bool>,
    },
    Wake(oneshot::Sender<WakeResult>),
    Dispose {
        stdin_grace: Duration,
        quitting: bool,
    },
    Cwd(String),
    Gate,
    Stock {
        seq: u64,
        command: Box<RawValue>,
        timeout: Option<Duration>,
        reply: StockReply,
    },
    Queue {
        spawn_id: u64,
        command: Box<RawValue>,
        bridge_connected: bool,
        reply: QueueReply,
    },
    Refused,
    Send(Box<RawValue>),
    BotQuery {
        spawn_id: Option<u64>,
        reply: BotReply,
    },
    DesktopProcess {
        spawn_id: u64,
        action: DesktopProcessAction,
        reply: oneshot::Sender<bool>,
    },
    SpawnBridge {
        spawn_id: u64,
        reply: oneshot::Sender<(Bridge, String)>,
    },
    Bridge {
        spawn_id: Option<u64>,
        method: String,
        params: Option<Box<RawValue>>,
        timeout: Option<Duration>,
        reply: BridgeReply,
    },
    Barrier(u64, oneshot::Sender<()>),
    WhenExited(oneshot::Sender<bool>),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DesktopProcessAction {
    Watch,
    Abort,
    Restart,
}

impl Command {
    /// What a command is answered when there is no lane to apply it (the tab is gone).
    pub fn refuse(self) {
        self.refuse_with(true);
    }

    pub fn refuse_with(self, exit_confirmed: bool) {
        match self {
            Command::DesktopProcess { reply, .. } => {
                let _ = reply.send(false);
            }
            Command::Queue { reply, .. } => {
                let _ = reply.send(Err(disconnected()));
            }
            Command::Stock { reply, .. } => {
                let _ = reply.send(Err(disconnected()));
            }
            Command::Bridge { reply, .. } => {
                let _ = reply.send(Err(no_bridge()));
            }
            Command::WhenExited(reply) => {
                let _ = reply.send(exit_confirmed);
            }
            Command::Barrier(_, reply) => {
                let _ = reply.send(());
            }
            Command::Sleep(reply) => {
                let _ = reply.send(Ok(()));
            }
            Command::Wake(reply) => {
                let _ = reply.send(WakeResult {
                    woke: false,
                    status: "exited",
                    session_path: None,
                    cwd: String::new(),
                    backend: None,
                    resume_handle: None,
                });
            }
            _ => {}
        }
    }
}

/// An exit plan main answered (`sidecar.exitPlan`).
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum Plan {
    Word(String),
    Fallback {
        fallback: String,
    },
    BootModel {
        #[serde(rename = "bootModel")]
        boot_model: String,
    },
}

/// What a `sidecar.stopAll` or the core's end asks a lane: how many omps it told to stop, and their exits.
pub struct Stopped {
    pub told: u32,
    pub done: Vec<watch::Receiver<bool>>,
}

type TurnSnapshot = (u64, u64, Option<Bridge>, bool);

pub(super) const PAGE_SEQUENCE: u64 = 1 << 63;

pub enum Msg {
    Seq(u64, Command),
    Desktop(Command),
    WslPrepared {
        seq: u64,
        generation: u64,
        cwd: String,
        result: Result<Option<Box<wsl_lane::Prepared>>, Reason>,
    },
    WslNotice(u64, Notice, oneshot::Sender<()>),
    WslPage {
        generation: u64,
        reference: String,
        seq: u64,
        result: Result<Value, Fault>,
        reply: StockReply,
    },
    /// R14: What the WSL guest did with the first prompt that owns the handoff, sent before the caller hears it
    /// (`reply`: a refusal answered only after the handoff is staged again). Never gated on the generation.
    GuestSettled {
        seq: u64,
        outcome: GuestOutcome,
        reply: Option<(StockReply, Fault)>,
    },
    /// R14: A lost answer's transcript check finished (`ran`: the transcript holds the input).
    HandoffResolved {
        key: handoff::Key,
        ran: bool,
    },
    #[cfg(any(test, feature = "test-support"))]
    OfferGuest {
        reference: String,
        offer: oneshot::Sender<Result<(u64, bool), Fault>>,
    },
    #[cfg(any(test, feature = "test-support"))]
    GuestAnswer(Box<guest_state::Answer>),
    #[cfg(any(test, feature = "test-support"))]
    CancelGuest(u64),
    Resolved {
        ask: u64,
        outcome: String,
        message: Option<String>,
    },
    /// A start's spawn environment was read ([`Lane::read_spawn_base`]).
    SpawnBase {
        seq: u64,
        env: BTreeMap<String, String>,
    },
    OmpPolicyReady {
        generation: u64,
        start: Start,
        bridge_address: Option<String>,
        proof: Option<String>,
        result: Result<Option<tempfile::NamedTempFile>, String>,
    },
    Launched {
        ask: u64,
        start: Option<LaunchInputs>,
        host_tools: Option<Value>,
        error: Option<String>,
    },
    ExitPlan {
        ask: u64,
        plan: Plan,
    },
    Gated {
        ask: u64,
        cwd: Option<String>,
    },
    SlowLog {
        ask: u64,
        lines: Vec<String>,
    },
    SessionFreed {
        ask: u64,
        free: bool,
    },
    StreamDrained(oneshot::Sender<()>),
    Frame {
        spawn_id: u64,
        frame: Decoded,
        bridge: bool,
    },
    BotChecked {
        spawn_id: u64,
        unchanged: bool,
        check: BotCheck,
    },
    BridgeLost {
        spawn_id: u64,
    },
    Stderr {
        spawn_id: u64,
        text: String,
    },
    ChildExit {
        spawn_id: u64,
        exit: Exit,
    },
    Drained {
        generation: u64,
        reason: String,
    },
    BridgeConnected {
        generation: u64,
        result: Result<(), String>,
    },
    EntryIds {
        id: u64,
        generation: u64,
        messages: Option<Value>,
    },
    SlowTimer {
        generation: u64,
        epoch: u64,
    },
    RestartTimer {
        epoch: u64,
    },
    StockTimeout {
        generation: u64,
        id: String,
    },
    NegotiateTimeout {
        generation: u64,
        id: String,
    },
    QueueWaits {
        generation: u64,
    },
    SlotGranted {
        generation: u64,
        slot: Option<Slot>,
    },
    AllExited,
    StopAll(oneshot::Sender<Stopped>),
    Shutdown(oneshot::Sender<Stopped>),
    AgentStarted {
        generation: u64,
        start_epoch: u64,
        result: Result<StartedAgent, Fault>,
        switch_reply: Option<Box<PendingSwitchReply>>,
    },
    AgentEvent {
        generation: u64,
        turn_gen: Option<u64>,
        event: Box<AgentEvent>,
    },
    AgentRoutedSkills {
        generation: u64,
        turn_gen: u64,
        now_ms: u64,
        names: Vec<String>,
    },
    /// The stall watchdog's tick (`agent_lane/stall.rs`).
    AgentStallCheck,
    /// A `steer`'s recorded prompt learned its turn generation: the running turn took it, or the
    /// backend runs it as a new turn (`AgentTranscriptBridge::assign_prompt_turn`). Sent before
    /// anything of that turn.
    AgentPromptTurn {
        generation: u64,
        entry_id: String,
        turn_gen: u64,
    },
    /// A `steer` the backend never took (refused, or another turn won the race): its recorded prompt was never sent
    /// and leaves the transcript (`AgentTranscriptBridge::drop_unsent_prompt`).
    AgentPromptUnsent {
        generation: u64,
        entry_id: String,
    },
    AgentHibernated {
        generation: u64,
        result: Result<HibernatedAgent, Fault>,
        reply: Option<oneshot::Sender<Result<(), Fault>>>,
    },
    AgentCommandDone {
        generation: u64,
        seq: u64,
        reply: Option<StockReply>,
        result: Result<Value, Fault>,
    },
    /// A title request for a tab on another backend ended (`auto_title`): `title` is its answer, `answer` the ✨
    /// request waiting for it.
    AgentTitle {
        epoch: u64,
        force: bool,
        title: Option<String>,
        answer: Option<TitleAnswer>,
    },
    /// The transport could not inject an instruction. Recheck the turn on the lane before admitting it.
    AgentSteerReplacement {
        request: Value,
        generation: u64,
        turn_gen: u64,
        epoch: u64,
        seq: u64,
        reply: Option<StockReply>,
    },
    AgentJudged(Box<super::thinking::Judged>),
    AgentSuggestDone(Box<lane_suggest::SuggestDone>),
    AgentApprovalModeDone {
        generation: u64,
        seq: u64,
        reply: Option<StockReply>,
        next_mode: crate::agent::ApprovalMode,
        canonical: String,
        drop_active_on_error: bool,
        result: Result<Value, Fault>,
    },
    SetSelection {
        account_id: String,
        backend: BackendId,
        model_id: String,
        sub_provider: Option<String>,
        isolated_env: BTreeMap<String, String>,
        custom_base_url: Option<String>,
        reply: oneshot::Sender<Result<(), Fault>>,
    },
    RevokeItem {
        item: String,
        generation: u64,
        session: Option<String>,
        reply: oneshot::Sender<Option<oneshot::Receiver<bool>>>,
    },
    WorktreeLifecycleSettings(BridgeReply),
    /// A setting the core itself pushes to this lane's current omp (`LocalLane::bridge`), outside the mirror's order.
    Bridge {
        method: String,
        params: Option<Box<RawValue>>,
        timeout: Duration,
        reply: BridgeReply,
    },
    TurnTarget(oneshot::Sender<Result<TurnSnapshot, Fault>>),
    SubmitTurn {
        live: Option<tokio::sync::watch::Receiver<()>>,
        person_prompt: bool,
        generation: u64,
        spawn: u64,
        seq: u64,
        command: Box<RawValue>,
        receipt: StockReply,
        reply: LocalReply,
    },
    HostAnswer {
        frame: Box<RawValue>,
        expected_spawn: u64,
        reply: oneshot::Sender<Result<(), Fault>>,
    },
    LocalSpawn(oneshot::Sender<Option<u64>>),
    ItemProcess {
        peer: String,
        tab: String,
        session: String,
        reply: oneshot::Sender<Option<(u32, u64)>>,
    },
    CurrentBot(Option<u64>, BotReply),
    LocalCommand {
        spawn: Option<u64>,
        command: super::LocalCommand,
        timeout: Duration,
        reply: LocalReply,
    },
    GuiAnswer(LocalReply, Value),
    ForgetClosedCommands,
    IsBusy(oneshot::Sender<bool>),
    LiveSnapshot(oneshot::Sender<super::LaneLiveSnapshot>),
}

/// Live OMP turn activity observed directly from stdout frames in `route_frame` (#140).
#[derive(Default)]
struct OmpLiveState {
    output_rate: super::OutputRate,
    /// Currently executing tool calls (`toolCallId`, `toolName`, `args`), in start order.
    active_tools: Vec<(String, String, Value)>,
    /// Most recent tool call of the running turn (`toolName`, `args`).
    last_tool: Option<(String, Value)>,
    /// Current turn phase (`starting`, `thinking`, `responding`, `tool_running`, `compacting`).
    phase: Option<&'static str>,
    /// Last seen model (`provider/id`) from assistant frames.
    model: Option<String>,
}

impl OmpLiveState {
    fn clear_turn(&mut self) {
        self.output_rate = Default::default();
        self.active_tools.clear();
        self.last_tool = None;
        self.phase = None;
    }

    fn note_message_model(&mut self, message: &Value) {
        let Some(id) = message
            .get("model")
            .and_then(Value::as_str)
            .and_then(crate::agent::concrete_model)
        else {
            return;
        };
        let provider = message
            .get("provider")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty());
        self.model = Some(provider.map_or_else(|| id.to_owned(), |p| format!("{p}/{id}")));
    }

    #[cfg(test)]
    fn observe_frame(&mut self, ty: &str, raw: &[u8]) {
        self.observe_frame_at(ty, raw, now_ms());
    }

    #[cfg(test)]
    fn observe_frame_at(&mut self, ty: &str, raw: &[u8], now: u64) {
        self.observe_value(ty, &serde_json::from_slice(raw).unwrap(), now);
    }

    fn observe_value(&mut self, ty: &str, v: &Value, now: u64) {
        self.output_rate.boundary(ty, now);
        match ty {
            "token_rate" if self.phase.is_some() => {
                self.output_rate.observe(ty, v, now);
            }
            "agent_start" => {
                self.active_tools.clear();
                self.last_tool = None;
                self.phase = Some("starting");
            }
            "auto_compaction_start" => {
                self.phase = Some("compacting");
            }
            "auto_compaction_end" => {
                if self.phase == Some("compacting") {
                    self.phase = Some(if self.active_tools.is_empty() {
                        "thinking"
                    } else {
                        "tool_running"
                    });
                }
            }
            "tool_execution_start" => {
                if let Some(name) = v
                    .get("toolName")
                    .and_then(Value::as_str)
                    .filter(|n| !n.is_empty())
                {
                    let id = v
                        .get("toolCallId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let args = v.get("args").cloned().unwrap_or(Value::Null);
                    self.active_tools.retain(|(existing, _, _)| existing != &id);
                    self.active_tools.push((id, name.to_owned(), args.clone()));
                    self.last_tool = Some((name.to_owned(), args));
                    self.phase = Some("tool_running");
                }
            }
            "tool_execution_end" => {
                if let Some(id) = v.get("toolCallId").and_then(Value::as_str) {
                    self.active_tools.retain(|(existing, _, _)| existing != id);
                }
                self.phase = Some(if self.active_tools.is_empty() {
                    "thinking"
                } else {
                    "tool_running"
                });
            }
            "message_start" | "message_end" => {
                if let Some(msg) = v.get("message") {
                    self.note_message_model(msg);
                    if ty == "message_end" && msg["role"] == "assistant" {
                        self.output_rate
                            .commit(msg["usage"]["output"].as_u64().unwrap_or_default(), now);
                    }
                }
            }
            "message_update" => {
                self.output_rate.observe(ty, v, now);
                if let Some(msg) = v.get("message") {
                    self.note_message_model(msg);
                }
                if let Some(kind) = v
                    .pointer("/assistantMessageEvent/type")
                    .and_then(Value::as_str)
                {
                    match kind {
                        "thinking_start" | "thinking_delta" if self.active_tools.is_empty() => {
                            self.phase = Some("thinking");
                        }
                        "text_start" | "text_delta" | "toolcall_start" | "toolcall_delta"
                            if self.active_tools.is_empty() =>
                        {
                            self.phase = Some("responding");
                        }
                        _ => {}
                    }
                }
            }
            "agent_end" => self.clear_turn(),
            _ => {}
        }
    }

    fn snapshot(&self) -> super::LaneLiveSnapshot {
        let tool = self
            .active_tools
            .last()
            .map(|(_, name, args)| (name.clone(), args.clone()))
            .or_else(|| self.last_tool.clone());
        super::LaneLiveSnapshot {
            tool,
            phase: self.phase.map(str::to_owned),
            model: self.model.clone(),
            pending_tokens: self.output_rate.pending_tokens(),
            output_rate: self.output_rate.read(),
            ..Default::default()
        }
    }
}

#[cfg(test)]
pub(crate) fn omp_meter_snapshot() -> super::LaneLiveSnapshot {
    let mut live = OmpLiveState::default();
    live.observe_frame_at("agent_start", b"{}", 0);
    live.observe_frame_at("message_update", br#"{"message":{"role":"assistant"},"assistantMessageEvent":{"type":"thinking_delta","delta":"plan"}}"#, 500);
    live.observe_frame_at("message_update", br#"{"message":{"role":"assistant","usage":{"output":15}},"assistantMessageEvent":{"type":"toolcall_delta","delta":"args"}}"#, 1000);
    live.observe_frame_at("token_rate", br#"{"type":"token_rate","rate":45}"#, 1000);
    live.snapshot()
}

/// What a test sets apart from the app's lanes (`sidecar.open`'s `tuning`).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tuning {
    /// 0: this tab's starts bypass the queue; above 0: the process-wide queue's limit from now on.
    pub starts_at_once: Option<usize>,
    pub start_slot_cap_ms: Option<u64>,
    pub stop_grace_ms: Option<u64>,
    pub kill_wait_ms: Option<u64>,
    pub stderr_drain_ms: Option<u64>,
    pub restart_delays_ms: Option<Vec<u64>>,
    /// How long `negotiate_protocol` may wait for its answer (`COMMAND_TIMEOUT`).
    pub negotiate_timeout_ms: Option<u64>,
}

/// A hosted lane with a new backend needs that backend's process tag, permissions and host options.
#[derive(Clone, Copy, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum SpawnRotation {
    #[default]
    InLane,
    ReopenOnBackendChange,
    AlreadySelected,
}

/// `sidecar.open`'s params.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenParams {
    pub tab: String,
    pub seq: u64,
    pub cwd: String,
    #[serde(default)]
    pub fresh: bool,
    #[serde(default)]
    spawn_rotation: SpawnRotation,
    #[serde(skip)]
    pub(super) spawn_pool: Option<crate::usage::rotation::WorkerPool>,
    #[serde(default)]
    pub event_filter: Vec<String>,
    /// Main's lanes send every event through the hub (`pool/page.rs`); a test's may not.
    #[serde(default)]
    pub route: bool,
    #[serde(default)]
    pub bridge: bool,
    pub ledger_file: Option<String>,
    pub item_worker_tab: Option<String>,
    pub process_tag: Option<String>,
    pub item_worker_peer: Option<String>,
    pub items_file: Option<String>,
    #[serde(default)]
    pub resume_worker: bool,
    #[serde(default)]
    pub worker_scratch: bool,
    /// The journal of the person's queued messages (`held_queue.rs`); absent: kept in memory only (tests).
    pub held_queue_file: Option<String>,
    /// Where a tab on another backend keeps its last prompt suggestion (`suggest_kept.rs`); absent: not kept (tests).
    #[serde(default)]
    pub suggest_file: Option<String>,
    pub start_slow_ms: Option<u64>,
    pub entry_id_timeout_ms: Option<u64>,
    pub tuning: Option<Tuning>,
    /// A re-open after a lost core: the session the tab was on.
    pub session_path: Option<String>,
    /// Legacy stock journal to hand off when there is no enabled OMP account.
    pub stock_history_path: Option<String>,
    pub is_new: Option<bool>,
    wsl_project: Option<wsl_lane::Project>,
    /// Execution backend for this tab; defaults to `BackendId::Omp` for legacy callers.
    #[serde(default)]
    pub backend: Option<BackendId>,
    /// Registered account identifier bound to this tab.
    #[serde(default)]
    pub account_id: Option<String>,
    /// Backend-neutral resume handle persisted across hibernation and restarts.
    #[serde(default)]
    pub resume_handle: Option<ResumeHandle>,
    /// Optional model identifier for non-OMP backends.
    #[serde(default)]
    pub model: Option<String>,
    /// Optional sub-provider identifier (e.g. OpenRouter upstream provider).
    #[serde(default)]
    pub sub_provider: Option<String>,
    #[serde(default)]
    pub control_env: BTreeMap<String, String>,
    /// Optional isolated environment variables bound to `account_id`.
    #[serde(default)]
    pub isolated_env: BTreeMap<String, String>,
    /// Optional Direct LLM API configuration when `backend` is `BackendId::DirectApi(_)`.
    #[serde(default)]
    pub direct_api: Option<DirectApiConfig>,
    /// Optional explicit `<userData>` directory for account-guard checks (falls back to the
    /// process-wide configured profile from `ipc.start` when omitted).
    #[serde(default)]
    pub accounts_dir: Option<String>,
    /// R9 P1-3: Optional profile-neutral conversation history handed off when Main disposes an
    /// older lane and opens a replacement lane on a new account/backend.
    #[serde(default)]
    pub initial_history: Vec<crate::agent::types::HistoryMessage>,
    initial_goal: Option<handoff::Goal>,
    /// A fresh tab's serving speed from its orchestration role (`agent::speed`); a restored tab's handle keeps its own.
    #[serde(default)]
    pub speed: Option<crate::agent::SpeedMode>,
    /// A fresh tab's reasoning effort from its orchestration role (`AccountModelRef.effort`); a restored tab's handle
    /// keeps its own.
    #[serde(default)]
    pub effort: Option<String>,
    pub effort_role: Option<String>,
    /// Explicit approval mode (`tools.approvalMode` string or `ApprovalMode` variant) for non-OMP tabs.
    #[serde(default)]
    pub approval_mode: Option<String>,
    /// Momo's `prefs.json`, which keeps the approval mode of non-OMP tabs (`prefs::powers::momo_approval_mode`).
    #[serde(default)]
    pub prefs_file: Option<String>,
    /// The external omp's agent folder (`~/.omp/agent`), read once for an approval mode an older Momo kept in its
    /// `config.yml` while Momo's own pref is unset; never written.
    #[serde(default)]
    pub agent_dir: Option<String>,
    /// A restored non-OMP tab's title that its saved layout kept (`auto_title`): a name typed before the session had a
    /// handle to carry it. A title on `resume_handle` wins.
    #[serde(default)]
    pub session_title: Option<String>,
    /// Who set `session_title` (`auto`/`user`; anything else counts as the person's).
    #[serde(default)]
    pub session_title_source: Option<String>,
    /// A tab on another backend: pref `nextPromptSuggestions` and whether any window or device shows the tab, as main
    /// knew them when it opened the lane (`suggest.rs`); a change comes later as `next_prompt_set` / `next_prompt_shown`.
    /// Absent: on, shown.
    #[serde(default)]
    pub suggestions: Option<bool>,
    #[serde(default)]
    pub suggest_shown: Option<bool>,
    /// A tab on another backend: Settings › General's conversation language and profile, rendered as omp's bridge puts
    /// them in its system prompt (`agent_lane::PersonSections`); a change comes later as `standing_sections_set`.
    #[serde(default)]
    pub reply_language: Option<String>,
    #[serde(default)]
    pub user_profile: Option<String>,
}

#[derive(Clone, Default, PartialEq, Debug)]
struct Detail {
    code: Option<&'static str>,
    message: Option<String>,
    restart: Option<(u32, u32)>,
    model_fallback: Option<String>,
    session_ended: bool,
    session_held: bool,
    needs_account: bool,
    slow: bool,
    queued: bool,
}

impl Detail {
    fn message(message: impl Into<String>) -> Detail {
        Detail {
            message: Some(message.into()),
            ..Detail::default()
        }
    }

    fn needs_account() -> Detail {
        Detail {
            code: Some("needs_account"),
            message: Some("No account configured. Add an account to start a session.".to_owned()),
            needs_account: true,
            ..Detail::default()
        }
    }

    fn payload(&self, status: &str, cwd: &str) -> Value {
        let mut payload = Map::new();
        payload.insert("status".into(), json!(status));
        payload.insert("cwd".into(), json!(cwd));
        if let Some(code) = self.code {
            payload.insert("code".into(), json!(code));
        }
        if let Some(message) = &self.message {
            payload.insert("message".into(), json!(message));
        }
        if self.needs_account {
            payload.insert(
                "failure".into(),
                json!({
                    "code": self.code.unwrap_or("needs_account"),
                    "message": self
                        .message
                        .as_deref()
                        .unwrap_or("No account configured. Add an account to start a session."),
                }),
            );
        }
        if let Some((attempt, max)) = self.restart {
            payload.insert(
                "restart".into(),
                json!({ "attempt": attempt, "maxAttempts": max }),
            );
        }
        if let Some(model) = &self.model_fallback {
            payload.insert("modelFallback".into(), json!(model));
        }
        for (key, on) in [
            ("sessionEnded", self.session_ended),
            ("sessionHeld", self.session_held),
            ("needsAccount", self.needs_account),
            ("slow", self.slow),
            ("queued", self.queued),
        ] {
            if on {
                payload.insert(key.into(), json!(true));
            }
        }
        Value::Object(payload)
    }
}

/// The live session's identity as last reported by `get_state`.
#[derive(Clone, PartialEq, Debug)]
struct Identity {
    session_id: Option<String>,
    session_file: Option<String>,
    session_name: Option<String>,
    guest_project: Option<(String, Option<String>)>,
}

impl Identity {
    /// Whether both name one conversation: the same id, and never two different files. A title says nothing.
    fn same_session(&self, other: &Identity) -> bool {
        self.session_id.is_some()
            && self.session_id == other.session_id
            && self
                .session_file
                .as_ref()
                .zip(other.session_file.as_ref())
                .is_none_or(|(a, b)| a == b)
    }
}

/// What became of a WSL guest prompt that owns the handoff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestOutcome {
    Ran,
    NotRun,
    /// Sent, but the guest's answer never came back.
    Lost,
}

/// Where a correlated stock response goes after the lane observes it.
enum StockCaller {
    Main(u64, StockReply),
    Local(oneshot::Sender<super::LocalResult>, Duration),
}

impl StockCaller {
    fn is_closed(&self) -> bool {
        match self {
            Self::Main(_, reply) => reply.is_closed(),
            Self::Local(reply, _) => reply.is_closed(),
        }
    }

    fn fail(self, fault: Fault) {
        match self {
            Self::Main(_, reply) => {
                let _ = reply.send(Err(fault));
            }
            Self::Local(reply, _) => {
                let _ = reply.send(Err(fault));
            }
        }
    }

    fn answer(self, lane: &Lane, bytes: Vec<u8>) {
        match self {
            Self::Main(seq, reply) => {
                lane.answer_event(seq, Some(bytes));
                let _ = reply.send(Ok(()));
            }
            Self::Local(reply, _) => {
                let result = serde_json::from_slice(&super::stream::without_bookkeeping(bytes))
                    .map(Some)
                    .map_err(Fault::invalid_params);
                lane.answer_page(reply, result);
            }
        }
    }
}

/// A command omp has not answered, and who waits for the answer.
enum Waiter {
    Caller(StockCaller),
    Queue {
        generation: u64,
        next: Box<Continuation>,
        reply: QueueReply,
        _cancel_timer: oneshot::Sender<()>,
    },
    BotCheck(u64, BotReply),
    /// The lane's own `negotiate_protocol` of that spawn.
    Negotiate(u64),
    /// The lane's own `get_state`, whose answer lets the tab read `ready` (no deadline).
    Answered(u64),
    /// The lane's own `set_model` for an atomic `tabs:set-selection` on a live stock OMP child.
    SetModel {
        reply: oneshot::Sender<Result<(), Fault>>,
        prev_model: Option<String>,
        prev_sub_provider: Option<String>,
        _cancel_timer: oneshot::Sender<()>,
    },
    /// A fire-and-forget command of the lane's.
    Ignore,
}

/// What a command's answer is read against (`#observeResponse`).
#[derive(Clone, Default)]
struct CommandInfo {
    ty: String,
    name: Option<String>,
    session_path: Option<String>,
    /// `open_session`'s target folder.
    session_dir: Option<String>,
}

struct Pending {
    id: String,
    command: CommandInfo,
    waiter: Waiter,
    /// Past it the command counts as timed out: its late answer is a frame and it is no longer `unanswered`.
    deadline: Option<Instant>,
}

/// One omp that runs, and everything that dies with it.
struct Running {
    spawn_id: u64,
    /// Dropping the spawn expires its CLI session proof, including already authenticated sockets.
    _cli_epoch: Arc<crate::control::session::Epoch>,
    bot: Option<BotChat>,
    proc: Arc<Proc>,
    confirmed_exit: watch::Receiver<bool>,
    pending: Vec<Pending>,
    /// Page commands that wait for omp to name its session (`gui_when_named`); they end with this omp.
    unnamed: Vec<lane_gui::UnnamedPage>,
    next_id: u64,
    chips: Chips,
    bridge: Bridge,
    bridge_address: Option<String>,
    item_bridge_proof: Option<String>,
    /// True once the omp's stderr closed.
    drained: watch::Receiver<bool>,
}

struct Stopping {
    done: watch::Receiver<bool>,
    exited: watch::Receiver<bool>,
}

/// Maximum low-priority frames held behind `agent_end` before dropping non-terminal progress noise.
pub(super) const HELD_FRAMES_MAX_COUNT: usize = 2048;
/// Maximum buffered payload bytes held behind `agent_end` before dropping non-terminal progress noise (16 MiB).
const HELD_FRAMES_MAX_BYTES: usize = 16 * 1024 * 1024;

/// High-frequency telemetry/progress frames safe to shed under `Held` backpressure; terminal,
/// turn-lifecycle, message, and response frames are never dropped.
pub(super) fn is_droppable_frame_type(ty: Option<&str>) -> bool {
    matches!(
        ty,
        Some("tool_execution_update" | "token_rate" | "subagent_progress")
    )
}

/// An `agent_end` waiting for its entry ids, and every frame that arrived behind it, responses included. Holding the
/// tail keeps the renderer's frame order (`agent_end` before `prompt_result`/`session_settled`) intact, and a response
/// (`get_state`, a transcript page) never overtakes the run it already reports.
pub(super) struct Held {
    id: u64,
    event: Value,
    pub(super) frames: Vec<(Decoded, Option<u64>)>,
    bytes: usize,
    pub(super) dropped: u64,
}

impl Held {
    pub(super) fn new(id: u64, event: Value) -> Self {
        Self {
            id,
            event,
            frames: Vec::new(),
            bytes: 0,
            dropped: 0,
        }
    }

    pub(super) fn push(&mut self, frame: impl Into<Decoded>, bot_spawn: Option<u64>) -> bool {
        let frame = frame.into();
        let len = frame.bytes;
        let over_budget = self.frames.len() >= HELD_FRAMES_MAX_COUNT
            || self.bytes.saturating_add(len) > HELD_FRAMES_MAX_BYTES;
        if over_budget && is_droppable_frame_type(frame.ty.as_deref()) {
            self.dropped += 1;
            return false;
        }
        self.bytes = self.bytes.saturating_add(len);
        self.frames.push((frame, bot_spawn));
        true
    }
}

enum Ask {
    Resolve {
        seq: u64,
    },
    Launch {
        open: Open,
        model: Option<String>,
        generation: u64,
        bridge_address: Option<String>,
    },
    Exit {
        generation: u64,
        reason: String,
    },
    Gate {
        generation: u64,
        model_fallback: Option<String>,
    },
    Slow {
        generation: u64,
    },
    SessionWait {
        seq: u64,
    },
}

/// Where the `ready` of one spawn has got to: it reads `ready` once the bridge settled, the protocol is negotiated
/// and omp answered its first `get_state`.
struct ReadyProgress {
    generation: u64,
    bridge_settled: bool,
    /// `None`: `negotiate_protocol` unanswered; `Some(with_filter)` once it is (an answer or its timeout).
    negotiated: Option<bool>,
    announced: bool,
    model_fallback: Option<String>,
}

pub struct Lane {
    desktop: Option<Arc<dyn super::DesktopHost>>,
    /// Ordered commands arriving while a native session checkpoints. A message must see
    /// either the preserved live session on failure, or the resume handle on success.
    after_checkpoint: Option<Vec<(u64, Command)>>,
    tab: String,
    inbox: mpsc::UnboundedSender<Msg>,
    events: Events,
    open_reply: Option<oneshot::Sender<Result<(), Fault>>>,
    /// The highest `seq` applied: every event says which state it describes.
    applied: u64,
    cwd: String,
    /// Moves only into the original child. No restart or recovery gets it.
    bot_launch: Option<BotChat>,
    event_filter: Vec<String>,
    bridge_enabled: bool,
    ledger_file: Option<String>,
    item_worker_tab: Option<String>,
    item_worker_peer: Option<String>,
    items_file: Option<String>,
    held_queue_file: Option<std::path::PathBuf>,
    start_slow: Duration,
    entry_id_timeout: Duration,
    tuning: Tuning,
    timing: Timing,
    stderr_drain: Duration,

    status: &'static str,
    detail: Detail,
    /// The session this tab is on, for every spawn of it (`session_open`).
    session_path: Option<String>,
    is_new: bool,
    restart_count: u32,
    restart_epoch: u64,
    /// Spawn-cycle counter, bumped whenever a cycle is torn down or started. Every continuation that outlives the
    /// synchronous spawn captures it and drops itself when it no longer matches, so a dead child can never report
    /// `ready` or reset the crash-loop counter.
    generation: u64,
    /// `start()` calls so far; a superseded resolution must not spawn.
    start_seq: u64,
    spawn_rotation: SpawnRotation,
    spawn_pool: Option<crate::usage::rotation::WorkerPool>,
    spawn_counter: u64,
    /// The stall watchdog's timer of an agent backend's turns runs (`agent_lane/stall.rs`); it ends with the inbox.
    stall_ticker: bool,
    runtime_known: bool,
    /// The spawn environment this tab's omps start over (`momo_base::run::shell_spawn_env_base`), read with each start's
    /// resolve and kept for its crash restarts, with the start it was read for.
    spawn_base: Option<(u64, Arc<BTreeMap<String, String>>)>,
    /// A start main resolved whose spawn environment was still being read: it spawns once that is in.
    base_wait: Option<u64>,
    disposed: bool,
    /// The app is quitting: nothing starts again.
    quit: bool,
    quiet: bool,
    booted: bool,
    boot_model_fallback: Option<String>,
    no_model_boot: Option<String>,
    /// The GUI-executed tools this spawn registers once the protocol is negotiated (main's launch answer).
    host_tools: Option<Value>,
    session: Option<Identity>,
    /// The session omp named last, kept while `session` is unknown: the one a page still shows (`gui_when_named`).
    last_session: Option<Identity>,
    last_stderr: Vec<String>,
    slow: bool,
    slow_log: Vec<String>,
    slow_epoch: u64,
    spawned_at_ms: u64,
    release_slot: Option<Slot>,
    exiting: Vec<Stopping>,
    start_gate: bool,
    held: Option<Held>,
    held_counter: u64,
    run_messages: RunMessageBuffer,
    barriers: Vec<Barrier>,
    /// Page answers use the same ordered answer site as numbered mirror calls.
    page_turns: std::cell::RefCell<BTreeMap<u64, LocalReply>>,
    running: Option<Running>,
    #[cfg(any(test, feature = "test-support"))]
    guest_probe: Option<Probe>,
    wsl_project: Option<wsl_lane::Project>,
    wsl_active: Option<wsl_lane::Active>,
    wsl_fresh: bool,
    wsl_reading: bool,
    /// The per-tab handoff authority (`handoff.rs`): the only code that stages, takes, restores, consumes or drops
    /// the handoff of an OMP lane. Its doc lists every entry point and how it is handled.
    handoff: handoff::Handoff,
    wsl_exit: Option<watch::Receiver<bool>>,
    ask_counter: u64,
    asks: Vec<(u64, Ask)>,
    ready: Option<ReadyProgress>,
    /// What main reads of the frames (`stream.rs`).
    stream: Stream,
    /// Whether an OMP turn (`agent_start` .. `agent_end`) is currently active on this lane.
    omp_turn_active: bool,
    omp_home: Option<StockTurn>,
    /// Live OMP turn state (active tool, phase, model) captured from stdout frames.
    omp_live: OmpLiveState,
    omp_effort: Option<crate::agent::effort::Adaptive>,
    /// Optional per-lane account registry override (when `accountsDir` was passed to `sidecar.open`).

    /// Multi-backend runtime state (defaults to `BackendId::Omp` for legacy sidecar path).
    agent: AgentBackend,
    /// Prompt suggestions of a tab on another backend (`suggest.rs`; omp's bridge makes an OMP tab's).
    suggest: super::suggest::Suggest,
    rewrite: Option<(String, watch::Sender<bool>)>,
    /// How long one suggestion request may take ([`super::suggest::TIMEOUT`]; a test shortens it).
    suggest_timeout: Duration,
    /// Where the last suggestion is kept across a relaunch (`suggest_kept.rs`).
    suggest_file: Option<std::path::PathBuf>,
}

use crate::clock::wall_ms as now_ms;

/// Leading stderr line of the crashed spawn: a fatal message comes first (`dyld: Library not loaded …`, `error:
/// ENOENT …`) and whatever follows is stack or warning noise. The full tail rides on the runtime-log report.
pub fn stderr_excerpt(lines: &[String]) -> String {
    for line in lines {
        let trimmed = js_trim(line);
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.encode_utf16().count() > STDERR_REASON_CHARS {
            return format!(
                "{}…",
                crate::json::utf16_prefix(trimmed, STDERR_REASON_CHARS - 1)
            );
        }
        return trimmed.to_owned();
    }
    String::new()
}

/// The reason an exit is reported with (`Exit code ${code}${signal ? ` (signal: ${signal})` : ""}`).
pub fn exit_reason(exit: &Exit) -> String {
    let code = exit
        .code
        .map_or_else(|| "null".to_owned(), |code| code.to_string());
    match exit.signal {
        Some(signal) => format!("Exit code {code} (signal: {})", signal_name(signal)),
        None => format!("Exit code {code}"),
    }
}

// Commands, timers and shutdown notifications must always be admitted synchronously into
// the common FIFO. Apply backpressure to its high-volume producers instead, including the
// jobs they post to the hub. No spawned senders, dropped frames or second ordering queue.
const STREAM_WINDOW: usize = 4 * 1024 * 1024;
const STREAM_WINDOW_EVENTS: usize = 128;

struct StreamInput<'a> {
    inbox: &'a mpsc::UnboundedSender<Msg>,
    sent: std::sync::atomic::AtomicUsize,
}

impl<'a> StreamInput<'a> {
    fn new(inbox: &'a mpsc::UnboundedSender<Msg>) -> Self {
        Self {
            inbox,
            sent: Default::default(),
        }
    }

    fn send(&self, message: Msg, bytes: usize) -> bool {
        self.sent.fetch_add(
            bytes.max(STREAM_WINDOW / STREAM_WINDOW_EVENTS),
            std::sync::atomic::Ordering::Relaxed,
        );
        self.inbox.send(message).is_ok()
    }

    /// Only the stdout reader may enqueue ChildExit. A child can finish with a full
    /// window while its last lines are still in the pipe. Its exit releases the
    /// reader's credit wait, then only the pipe left open by a descendant can time out.
    async fn stdout(
        &self,
        stdout: tokio::process::ChildStdout,
        spawn_id: u64,
        mut exited: oneshot::Receiver<Exit>,
        wait: Duration,
    ) {
        use std::collections::VecDeque;
        use std::sync::{Mutex, atomic::Ordering};
        use std::task::Poll;

        let decoder = Mutex::new(Decoder::default());
        let emit = |line: &[u8]| {
            if let Some(frame) = decoder.relock().line(line) {
                let bytes = frame.bytes;
                self.send(
                    Msg::Frame {
                        spawn_id,
                        frame,
                        bridge: false,
                    },
                    bytes,
                );
            }
        };
        // pump_stdout splits every line from one cooperative I/O poll synchronously.
        // Once the window fills keep only that poll's excess bytes here, never a
        // burst of decoded trees in the command queue.
        let pending = Mutex::new(VecDeque::new());
        let draining = std::sync::atomic::AtomicBool::new(false);
        let mut reader = std::pin::pin!(pump_stdout(stdout, |line| {
            if self.full() && !draining.load(Ordering::Relaxed) {
                pending.relock().push_back(line.to_vec());
            } else {
                emit(line);
            }
        }));
        let mut eof = false;
        let exit = loop {
            if self.full() && (!eof || !pending.relock().is_empty()) {
                tokio::select! {
                    result = &mut exited => break result,
                    open = self.resume() => if !open { return },
                }
                let mut lines = pending.relock();
                while !self.full() {
                    let Some(line) = lines.pop_front() else { break };
                    emit(&line);
                }
            } else if eof {
                break exited.await;
            } else {
                tokio::select! {
                    result = &mut exited => break result,
                    done = std::future::poll_fn(|cx| match reader.as_mut().poll(cx) {
                        Poll::Ready(()) => Poll::Ready(true),
                        Poll::Pending if self.full() => Poll::Ready(false),
                        Poll::Pending => Poll::Pending,
                    }) => eof = done,
                }
            }
        };
        let Ok(exit) = exit else { return };
        for line in pending.relock().drain(..) {
            emit(&line);
        }
        if !eof {
            // The producer has stopped. Bypass hub credit only for this finite
            // tail. A hung hub must never hold the child-exit notification.
            draining.store(true, Ordering::Relaxed);
            let _ = tokio::time::timeout(wait, reader).await;
        }
        let _ = self.inbox.send(Msg::ChildExit { spawn_id, exit });
    }

    fn full(&self) -> bool {
        self.sent.load(std::sync::atomic::Ordering::Relaxed) >= STREAM_WINDOW
    }

    async fn resume(&self) -> bool {
        let (done, drained) = oneshot::channel();
        if self.inbox.send(Msg::StreamDrained(done)).is_err() || drained.await.is_err() {
            return false;
        }
        self.sent.store(0, std::sync::atomic::Ordering::Relaxed);
        true
    }

    // Stderr and native events have no stdout exit edge. Their readers can
    // simply wait for credit at a cooperative poll boundary.
    async fn pump(&self, reader: impl Future<Output = ()>) {
        use std::task::Poll;
        let mut reader = std::pin::pin!(reader);
        while std::future::poll_fn(|cx| match reader.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(false),
            Poll::Pending if self.full() => Poll::Ready(true),
            Poll::Pending => Poll::Pending,
        })
        .await
        {
            if !self.resume().await {
                return;
            }
        }
    }
}

impl Lane {
    #[allow(clippy::new_ret_no_self)]
    pub(super) fn open(
        params: OpenParams,
        bot_launch: Option<BotChat>,
        events: Events,
        open_reply: oneshot::Sender<Result<(), Fault>>,
        desktop: Option<Arc<dyn super::DesktopHost>>,
    ) -> mpsc::UnboundedSender<Msg> {
        if let Some(path) = &params.session_path {
            crate::agent::ipc::keep_saved_session(path.clone());
        }
        // StreamInput gates the pumps. A saturated pipe must leave room for AllExited.
        let (inbox, mut messages) = mpsc::unbounded_channel();
        let tuning = params.tuning.clone().unwrap_or_default();
        if let Some(limit) = tuning.starts_at_once.filter(|limit| *limit > 0) {
            queue().configure(
                Some(limit),
                tuning.start_slot_cap_ms.map(Duration::from_millis),
            );
        } else if tuning.starts_at_once.is_none() && tuning.start_slot_cap_ms.is_some() {
            queue().configure(None, tuning.start_slot_cap_ms.map(Duration::from_millis));
        }
        let mut timing = Timing::default();
        if let Some(ms) = tuning.stop_grace_ms {
            timing.grace = Duration::from_millis(ms);
        }
        if let Some(ms) = tuning.kill_wait_ms {
            timing.kill_wait = Duration::from_millis(ms);
        }
        let backend = params.backend.unwrap_or(BackendId::Omp);
        let is_omp = backend == BackendId::Omp;
        let approval = params.approval_mode.or_else(|| {
            if is_omp {
                None
            } else {
                crate::agentctl::service::bot_chat_approval(&params.cwd)
            }
        });
        let desktop_chat = desktop.is_some();
        let paired_worker = params.item_worker_peer.is_some();
        let mut lane = Lane {
            desktop,
            after_checkpoint: None,
            tab: params.tab,
            inbox: inbox.clone(),
            events,
            open_reply: Some(open_reply),
            applied: params.seq,
            event_filter: params.event_filter,
            bridge_enabled: params.bridge,
            ledger_file: params.ledger_file,
            item_worker_tab: params.item_worker_tab,
            item_worker_peer: params.item_worker_peer,
            items_file: params.items_file,
            held_queue_file: params.held_queue_file.map(Into::into),
            start_slow: params
                .start_slow_ms
                .or_else(|| {
                    std::env::var("MOMO_START_SLOW_MS")
                        .ok()?
                        .parse::<u64>()
                        .ok()
                        .filter(|ms| *ms > 0)
                })
                .map_or(START_SLOW, Duration::from_millis),
            entry_id_timeout: params
                .entry_id_timeout_ms
                .map_or(ENTRY_ID_TIMEOUT, Duration::from_millis),
            stderr_drain: tuning
                .stderr_drain_ms
                .map_or(STDERR_DRAIN, Duration::from_millis),
            tuning,
            timing,
            status: "asleep",
            detail: Detail::default(),
            session_path: params.session_path.clone(),
            is_new: params.is_new.unwrap_or(params.fresh),
            restart_count: 0,
            restart_epoch: 0,
            generation: 0,
            start_seq: 0,
            spawn_rotation: params.spawn_rotation,
            spawn_pool: params.spawn_pool,
            spawn_counter: 0,
            stall_ticker: false,
            runtime_known: false,
            spawn_base: None,
            base_wait: None,
            disposed: false,
            quit: false,
            quiet: false,
            booted: false,
            boot_model_fallback: None,
            no_model_boot: None,
            host_tools: None,
            session: None,
            last_session: None,
            last_stderr: Vec::new(),
            slow: false,
            slow_log: Vec::new(),
            slow_epoch: 0,
            spawned_at_ms: 0,
            release_slot: None,
            exiting: Vec::new(),
            start_gate: false,
            held: None,
            held_counter: 0,
            run_messages: RunMessageBuffer::default(),
            barriers: Vec::new(),
            page_turns: Default::default(),
            running: None,
            #[cfg(any(test, feature = "test-support"))]
            guest_probe: None,
            wsl_project: if is_omp { params.wsl_project } else { None },
            wsl_active: None,
            wsl_fresh: is_omp && params.is_new.unwrap_or(params.fresh),
            wsl_reading: false,
            handoff: handoff::Handoff::default(),
            wsl_exit: None,
            ask_counter: 0,
            asks: Vec::new(),
            ready: None,
            stream: Stream::default(),
            omp_turn_active: false,
            omp_home: None,
            omp_live: OmpLiveState::default(),
            omp_effort: None,
            agent: {
                let mut agent = AgentBackend::new(
                    backend,
                    params.model,
                    params.direct_api,
                    params.resume_handle,
                )
                .with_saved_title(params.session_title, params.session_title_source.as_deref());
                agent.judge.role = params.effort_role;
                agent.control_env = crate::agent::types::control_env(&params.control_env);
                if let Some(tag) = params.process_tag {
                    agent
                        .control_env
                        .insert(crate::procs::SESSION_TAG_ENV.to_owned(), tag);
                }
                if let Some(dir) = params.accounts_dir.as_deref().map(std::path::Path::new) {
                    agent.accounts_override = Some(crate::accounts::registry_for_dir(dir));
                    agent.registry = Some(Arc::new(
                        crate::agent::AdapterRegistry::with_local_tools_in(
                            dir.join("agent-journals"),
                        ),
                    ));
                }
                agent =
                    agent.with_account(params.account_id, params.sub_provider, params.isolated_env);
                if bot_launch.is_none() {
                    if params.resume_worker && !is_omp {
                        agent.mark_worker(&params.cwd);
                    } else if params.worker_scratch || paired_worker || agent.worker {
                        agent.prepare_scratch(&params.cwd, params.session_path.as_deref());
                    }
                }
                if let Some(speed) = params.speed {
                    agent = agent.with_speed(speed);
                }
                if let Some(effort) = params.effort {
                    agent = agent.with_effort(effort);
                }
                if let Some(dir) = params.agent_dir.as_deref().filter(|d| !d.trim().is_empty()) {
                    agent.agent_dir = Some(std::path::PathBuf::from(dir));
                }
                if let Some(file) = params
                    .prefs_file
                    .as_deref()
                    .filter(|f| !f.trim().is_empty())
                {
                    agent.approval_prefs = Some(std::path::PathBuf::from(file));
                }
                if !is_omp {
                    // Only use the legacy config for the one-time import. This does not attach MCP servers.
                    let legacy = desktop_chat.then(crate::fs::path::omp_agent_dir);
                    agent.configure_open_approval(approval.as_deref(), legacy.as_deref());
                }
                if !is_omp && !params.initial_history.is_empty() {
                    agent.handoff_history = params.initial_history.clone();
                }
                if !is_omp {
                    // What main sent at the open is its own rendering; one it could not have meant reads as unset.
                    agent.person_sections =
                        super::agent_lane::PersonSections::from_command(&json!({
                            "replyLanguage": params.reply_language,
                            "userProfile": params.user_profile,
                        }))
                        .unwrap_or_default();
                }
                agent
            },
            cwd: params.cwd,
            bot_launch,
            rewrite: None,
            suggest: super::suggest::Suggest {
                enabled: params.suggestions.unwrap_or(true),
                shown: params.suggest_shown.unwrap_or(true),
                ..super::suggest::Suggest::default()
            },
            suggest_timeout: super::suggest::TIMEOUT,
            suggest_file: params.suggest_file.map(Into::into),
        };
        if !is_omp {
            lane.suggest_restore();
            if let (Some(file), Some(peer), Some(tab)) = (
                &lane.items_file,
                &lane.item_worker_peer,
                &lane.item_worker_tab,
            ) {
                lane.agent.paired_item = Some((file.clone(), peer.clone(), tab.clone()));
            }
        }
        // R14: An OMP lane's handoff lives in its authority (`handoff.rs`); an agent backend's adapter takes its own.
        if is_omp {
            lane.handoff.stage(params.initial_history);
            lane.handoff.goal = params.initial_goal;
        } else {
            lane.agent.inherited_goal = params.initial_goal;
        }
        tokio::spawn(async move {
            // A reopened stock chat keeps its transcript when the user's only account runs another
            // backend. Hydrate before processing the queued start, outside the global lane lock.
            if !is_omp
                && lane.agent.resume_handle.is_none()
                && lane.agent.handoff_history.is_empty()
                && let Some(file) = params.stock_history_path.filter(|p| p.ends_with(".jsonl"))
                && let Ok(messages) = tokio::task::spawn_blocking(move || {
                    crate::agent::ipc::saved_session_messages(&file)
                })
                .await
            {
                lane.agent
                    .transcript
                    .hydrate_stock_history(&lane.tab, messages);
                lane.agent.handoff_history = lane.agent.transcript.extract_history_messages();
            }
            while let Some(message) = messages.recv().await {
                if lane.handle(message) {
                    break;
                }
            }
            lane.end(&mut messages).await;
            super::untap(&lane.tab);
        });
        inbox
    }

    // ---- events ---------------------------------------------------------------------------------------------------

    fn turn_target(&self) -> Result<TurnSnapshot, Fault> {
        if self.disposed || self.quit || self.status != "ready" || self.after_checkpoint.is_some() {
            return Err(Fault::new("sidecar_not_connected", "Sidecar disconnected"));
        }
        let bridge = self.running.as_ref().map(|r| r.bridge.clone());
        Ok((
            self.generation,
            self.spawn_counter,
            bridge,
            self.agent.is_omp(),
        ))
    }

    /// A page command that bypasses the GUI dispatcher requires a live, unreserved native stock process.
    fn local_command_spawn(&self) -> Option<u64> {
        if self.disposed
            || self.quit
            || self.status != "ready"
            || self.after_checkpoint.is_some()
            || !self.agent.is_omp()
            || self.wsl_active.is_some()
            || self.on_reserved_session()
        {
            return None;
        }
        self.running
            .as_ref()
            .filter(|r| r.proc.running())
            .map(|r| r.spawn_id)
    }

    /// An event about this tab: its id and the highest command applied.
    fn emit(&self, name: &str, body: Value) {
        if self.quiet {
            return;
        }
        self.emit_always(name, body);
    }

    fn emit_always(&self, name: &str, body: Value) {
        let mut data = match body {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        data.insert("tab".into(), json!(self.tab));
        data.insert("cmd".into(), json!(self.applied));
        let data = Value::Object(data);
        super::tap(&self.tab, name, &data, None);
        self.out(name, data, None);
    }

    /// Every event this lane sends main: through the hub once a pool named the lane (`pool/page.rs`), so the pool
    /// takes the tab's frames, in the lane's order, before main does.
    fn out(&self, name: &str, data: Value, bin: Option<Vec<u8>>) {
        if crate::hooks::routed(&self.tab) {
            self.post(name, data, bin, false);
            return;
        }
        match bin {
            Some(bin) => self.events.send_bin(name, &data, bin),
            None => self.events.send(name, &data),
        }
    }

    /// `agent`: the frame is one of the events the hub batches (the lane's event filter).
    fn post(&self, name: &str, data: Value, bin: Option<Vec<u8>>, agent: bool) {
        let lane = self.tab.clone();
        let name = name.to_owned();
        let events = self.events.clone();
        crate::hub::post(move || {
            crate::hooks::lane_event(&lane, &name, data, bin, agent, &events);
        });
    }

    /// The answer to the command main numbered `seq`: omp's response line (none for a barrier), sent in order with the
    /// frames, also by a tab that is over (`quiet`): the call waits for it.
    fn answer_event(&self, seq: u64, response: Option<Vec<u8>>) {
        if seq & PAGE_SEQUENCE != 0 {
            if let Some(reply) = self.page_turns.borrow_mut().remove(&seq) {
                let result = response
                    .map(|bytes| {
                        serde_json::from_slice(&super::stream::without_bookkeeping(bytes))
                            .map_err(Fault::invalid_params)
                    })
                    .transpose();
                self.answer_page(reply, result);
            }
            return;
        }
        // A routed lane's answer is stamped on the hub, after the batch it closes left.
        let data = json!({ "tab": self.tab, "cmd": self.applied, "seq": seq, "pushed": crate::pages::pushed() });
        super::tap(&self.tab, "sidecar.answer", &data, response.as_deref());
        self.out(
            "sidecar.answer",
            data,
            response.map(super::stream::without_bookkeeping),
        );
    }

    fn emit_frame(&mut self, mut frame: Decoded, bot_spawn: Option<u64>) {
        if bot_spawn.is_none() && frame.ty.as_deref().is_some_and(handoff::is_turn_evidence) {
            self.handoff.evidence();
        }
        // R16 B6: The session's command catalog decides which `/name` input is a command (`handoff::carries`).
        if bot_spawn.is_none() && frame.ty.as_deref() == Some("available_commands_update") {
            self.handoff.observe_commands(&frame.value);
        }
        if self.quiet {
            return;
        }
        if bot_spawn.is_none() && frame.ty.as_deref() == Some("host_uri_request") {
            self.refuse_host_uri(&frame.value);
        }
        frame.prepare();
        let mut data = json!({ "tab": self.tab, "cmd": self.applied });
        let agent = frame
            .ty
            .as_deref()
            .is_some_and(|ty| self.event_filter.iter().any(|kind| kind == ty));
        let routed = crate::hooks::routed(&self.tab);
        // The hub batches agent events as values. Only a raw receiver needs bytes.
        let raw = if !routed {
            Some(self.stream.frame(&mut frame))
        } else if !agent
            || (super::TAPPED.load(std::sync::atomic::Ordering::SeqCst) > 0
                && super::TAPS.relock().contains_key(&self.tab))
        {
            Some(frame.wire())
        } else {
            None
        };
        if let Some(raw) = raw.as_deref() {
            super::tap(&self.tab, "sidecar.frame", &data, Some(raw));
        }
        if matches!(
            frame.ty.as_deref(),
            Some("host_tool_call" | "extension_ui_request")
        ) {
            data["laneSpawn"] = json!(self.spawn_counter);
        }
        if let Some(spawn) = bot_spawn
            && self.running.as_ref().is_some_and(|r| {
                r.spawn_id == spawn
                    && r.proc.running()
                    && r.bot.as_ref().is_some_and(BotChat::bound)
            })
        {
            // This metadata is for main's host-tool receiver only, never a subscriber or the child frame.
            data["botCallSpawn"] = json!(spawn);
        }
        if routed {
            // This field is consumed by pool/page.rs before the metadata leaves the core.
            data["frame"] = frame.value;
            self.post("sidecar.frame", data, if agent { None } else { raw }, agent);
        } else if let Some(raw) = raw {
            self.events.send_bin("sidecar.frame", &data, raw);
        }
    }

    /// Momo registers no host URI schemes: the read or write fails at once instead of leaving omp waiting, whether a
    /// window shows the tab or not (was the pool's `hostUriRequest` listener in main).
    fn refuse_host_uri(&self, request: &Value) {
        let url = match &request["url"] {
            Value::String(url) => url.clone(),
            Value::Null if request.get("url").is_none() => "undefined".to_owned(),
            other => other.to_string(),
        };
        let mut refusal = Map::new();
        refusal.insert("type".into(), json!("host_uri_result"));
        if let Some(id) = request.get("id") {
            refusal.insert("id".into(), id.clone());
        }
        refusal.insert("isError".into(), json!(true));
        refusal.insert(
            "error".into(),
            json!(format!("Momo serves no host URI for {url}")),
        );
        let mut line = Value::Object(refusal).to_string().into_bytes();
        line.push(b'\n');
        self.write_line(line);
    }

    fn set_status(&mut self, status: &'static str, detail: Detail) {
        if matches!(status, "asleep" | "exited" | "error") {
            self.agent.revoke_start();
        }
        self.status = status;
        self.detail = detail;
        let payload = self.detail.payload(status, &self.cwd);
        self.emit("sidecar.status", json!({ "payload": payload }));
    }

    fn set_session(&mut self, next: Option<Identity>) {
        if let Some(path) = next.as_ref().and_then(|s| s.session_file.as_deref()) {
            self.agent.home_privacy.attach(&self.tab);
            self.agent.home_privacy.stock_named(path);
        }
        let changed = match (&self.session, &next) {
            (None, None) => false,
            (Some(a), Some(b)) => a.session_id != b.session_id || a.session_file != b.session_file,
            _ => true,
        };
        if next.is_some() {
            self.last_session.clone_from(&next);
        }
        self.session = next;
        if changed {
            let identity = self.session.as_ref().map(|identity| {
                let mut map = Map::new();
                for (key, value) in [
                    ("sessionId", &identity.session_id),
                    ("sessionFile", &identity.session_file),
                    ("sessionName", &identity.session_name),
                ] {
                    if let Some(value) = value {
                        map.insert(key.into(), json!(value));
                    }
                }
                if let Some((cwd, parent)) = &identity.guest_project {
                    map.insert("cwd".into(), json!(cwd));
                    map.insert("openedBySession".into(), json!(parent));
                }
                Value::Object(map)
            });
            self.emit("sidecar.session", json!({ "identity": identity }));
        }
    }

    /// The handle the tab's conversation goes by now. When it moves the chat off the previous one (`moves_conversation`:
    /// a provider naming a pending id, a committed account switch, or agy continuing in a new conversation), the chat's places
    /// follow it (its bot's home and workers, the work items and outboxes naming it) and the old id comes back too, for
    /// the pool to move the sessions this chat opened (`movedFrom` of `sidecar.resumeHandle`).
    fn adopt_native_handle(
        &mut self,
        mut handle: crate::agent::ResumeHandle,
        started: Option<u64>,
    ) -> Value {
        let continued = handle.take_continued();
        let switching = self.agent.switched_from.is_some();
        let moved_from = self
            .agent
            .switched_from
            .take()
            .filter(|old| self.agent.backend == handle.backend && *old != handle.native_id)
            .or_else(|| {
                self.agent
                    .resume_handle
                    .as_ref()
                    .filter(|old| moves_conversation(old, &handle, &continued))
                    .map(|old| old.native_id.clone())
            });
        if moved_from.is_some()
            && let Some(old) = &self.agent.resume_handle
        {
            self.agent.home_privacy.leave(old);
        }
        self.agent.home_privacy.attach(&self.tab);
        // A turn can be the first place the provider names the new conversation. Stamp
        // its owning account before the bot registry and the pool save that identity.
        let generation = started.filter(|_| !switching && continued.is_empty());
        let handle = self.agent.adopt_turn_handle(handle, generation);
        let mut data = json!({ "resumeHandle": handle });
        if let Some(old) = moved_from {
            if self.item_worker_peer.is_none()
                && let Some(file) = self.items_file.as_deref()
            {
                crate::agentctl::service::promote_item_session(
                    file.as_ref(),
                    &old,
                    &handle.native_id,
                );
            }
            crate::agentctl::runtime::promote_bot_home(&self.cwd, &old, &handle);
            // Only a provider continuation keeps the live transcript across two real ids.
            // Peers receive just resumeHandle. Keep this hint off the saved handle's metadata.
            if !switching && continued.contains(&old) {
                data["resumeHandle"]["continuedFromId"] = Value::from(old.as_str());
            }
            data["movedFrom"] = Value::String(old);
        }
        data
    }

    /// The tab's session is the conversation `handle` names (a turn's, a hibernation's): the pool saves it.
    fn adopt_session_handle(&mut self, handle: crate::agent::ResumeHandle, started: Option<u64>) {
        let native_id = handle.native_id.clone();
        let data = self.adopt_native_handle(handle, started);
        self.set_tab_session(Some(native_id), false);
        self.emit("sidecar.resumeHandle", data);
    }

    fn set_tab_session(&mut self, path: Option<String>, is_new: bool) {
        if self.session_path == path && self.is_new == is_new {
            return;
        }
        if self.agent.is_omp() && self.session_path != path {
            if self.session_path.is_some() {
                self.agent.switch_stock_scratch(&self.cwd, path.as_deref());
            } else if let Some(path) = &path {
                self.agent.bind_scratch(path);
            }
        }
        if let Some(path) = &path {
            crate::agent::ipc::keep_saved_session(path.clone());
        }
        self.session_path = path;
        self.is_new = is_new;
        self.emit(
            "sidecar.tabSession",
            json!({ "sessionPath": self.session_path, "isNew": self.is_new }),
        );
    }

    fn ask(&mut self, ask: Ask) -> u64 {
        self.ask_counter += 1;
        self.asks.push((self.ask_counter, ask));
        self.ask_counter
    }

    /// The pending ask `id`, taken: an answer to one asked before it was dropped finds none.
    fn answered(&mut self, id: u64) -> Option<Ask> {
        let at = self.asks.iter().position(|(ask, _)| *ask == id)?;
        Some(self.asks.remove(at).1)
    }

    /// Continuation guard: false once the spawn cycle that captured `generation` has been torn down or replaced.
    fn is_live(&self, generation: u64) -> bool {
        !self.disposed && generation == self.generation
    }

    fn write_line(&self, line: Vec<u8>) {
        if let Some(running) = &self.running {
            let _ = running.proc.stdin.try_send(StdinMsg::Line(line));
        }
    }

    fn prune_exiting(&mut self) {
        self.exiting.retain(|stopping| !*stopping.done.borrow());
    }

    fn revoke_bot(&mut self) {
        self.omp_home = None;
        self.bot_launch = None;
        if let Some(running) = &mut self.running {
            running.bot = None;
        }
    }

    fn current_bot(&mut self) -> Option<&BotChat> {
        let slot = match &mut self.running {
            Some(r) if r.proc.running() => &mut r.bot,
            Some(_) => return None,
            None => &mut self.bot_launch,
        };
        if !slot.as_ref()?.current(&self.cwd) {
            *slot = None;
        }
        slot.as_ref()
    }

    /// The bridge's sticky switch/branch witness can only deny the already observed stock identity.
    fn check_bot_bridge(&self, spawn_id: u64, check: BotCheck) {
        let Some(r) = self
            .running
            .as_ref()
            .filter(|r| r.spawn_id == spawn_id && r.bot.is_some())
        else {
            return;
        };
        let bridge = r.bridge.clone();
        let inbox = self.inbox.clone();
        let new_home = match check {
            BotCheck::Start(_) => r.bot.as_ref().and_then(|bot| bot.new_home(&self.cwd)),
            BotCheck::Call(_) => None,
        };
        tokio::spawn(async move {
            let materialized = match new_home {
                Some(home) => bridge
                    .request(
                        "agent_control.bot_home_persist",
                        Some(home),
                        Some(COMMAND_TIMEOUT),
                    )
                    .await
                    .is_ok(),
                None => true,
            };
            let unchanged = materialized
                && bridge
                    .request("bot_session_unchanged", None, Some(COMMAND_TIMEOUT))
                    .await
                    .is_ok_and(|result| result.is_some_and(|raw| raw.get() == "true"));
            let _ = inbox.send(Msg::BotChecked {
                spawn_id,
                unchanged,
                check,
            });
        });
    }

    // ---- the message loop -----------------------------------------------------------------------------------------

    /// One message; true once the lane is over.
    fn handle(&mut self, message: Msg) -> bool {
        match message {
            Msg::StreamDrained(done) => {
                if crate::hooks::routed(&self.tab) {
                    crate::hub::post(move || {
                        let _ = done.send(());
                    });
                } else {
                    let _ = done.send(());
                }
            }
            Msg::Desktop(command) => self.command(command),
            Msg::Seq(seq, command) => {
                if let Some(pending) = &mut self.after_checkpoint {
                    pending.push((seq, command));
                    return false;
                }
                self.applied = seq;
                self.command(command);
            }
            Msg::WslPrepared {
                seq,
                generation,
                cwd,
                result,
            } => {
                if seq == self.start_seq && self.is_live(generation) && !self.quit {
                    if self.cwd != cwd {
                        self.start();
                    } else {
                        self.wsl_prepared(result);
                    }
                }
            }
            Msg::WslNotice(generation, notice, ack) => {
                if self.is_live(generation) && self.wsl_active.is_some() {
                    self.wsl_notice(notice);
                    let _ = ack.send(());
                }
            }
            Msg::GuestSettled {
                seq,
                outcome,
                reply,
            } => self.guest_settled(seq, outcome, reply),
            Msg::HandoffResolved { key, ran } => {
                let outcome = if ran {
                    handoff::Outcome::Ran
                } else {
                    handoff::Outcome::NotRun
                };
                self.handoff.settle(&key, outcome);
            }
            Msg::WslPage {
                generation,
                reference,
                seq,
                result,
                reply,
            } => {
                self.wsl_reading = false;
                if self.is_live(generation)
                    && self.session_path.as_ref() == Some(&reference)
                    && !reply.is_closed()
                {
                    let _ = reply.send(result.map(|data| {
                        let out = json!({"id":format!("gui-{seq}"),"type":"response","command":"get_transcript_page","success":true,"data":data});
                        self.answer_event(seq, Some(out.to_string().into_bytes()));
                    }));
                } else {
                    let _ = reply.send(Err(disconnected()));
                }
            }
            #[cfg(any(test, feature = "test-support"))]
            Msg::OfferGuest { reference, offer } => {
                if !self.disposed
                    && !self.quit
                    && self.running.is_none()
                    && self.wsl_active.is_none()
                    && self.session_path.as_deref() == Some(reference.as_str())
                    && (self.guest_probe.is_none()
                        || matches!(&self.guest_probe, Some(Probe::Offered(tx)) if tx.is_closed()))
                {
                    self.guest_probe = Some(Probe::Offered(offer));
                } else {
                    let _ = offer.send(Err(disconnected()));
                }
            }
            #[cfg(any(test, feature = "test-support"))]
            Msg::GuestAnswer(answer) => self.guest_answer(*answer),
            #[cfg(any(test, feature = "test-support"))]
            Msg::CancelGuest(seq) => {
                if matches!(&self.guest_probe, Some(Probe::Asked { seq: at, .. }) if *at == seq) {
                    self.guest_probe = None;
                }
            }
            Msg::Resolved {
                ask,
                outcome,
                message,
            } => self.on_resolved(ask, &outcome, message),
            Msg::SpawnBase { seq, env } => self.on_spawn_base(seq, env),
            Msg::OmpPolicyReady {
                generation,
                mut start,
                bridge_address,
                proof,
                result,
            } => {
                if !self.is_live(generation) {
                    return false;
                }
                let ready = result
                    .map_err(Detail::message)
                    .and_then(|policy| self.resolve_omp_account_isolation().map(|_| policy));
                match ready {
                    Ok(policy) => {
                        if let Some(file) = &policy {
                            crate::accounts::omp_policy::append(
                                &mut start.args,
                                file.path(),
                                start.shell,
                            );
                        }
                        self.start_process(generation, &mut start, bridge_address, proof, policy);
                    }
                    Err(detail) => {
                        self.release_slot = None;
                        self.set_status("error", detail);
                    }
                }
            }
            Msg::Launched {
                ask,
                start,
                host_tools,
                error,
            } => self.on_launched(ask, start, host_tools, error),
            Msg::ExitPlan { ask, plan } => self.on_exit_plan(ask, plan),
            Msg::Gated { ask, cwd } => self.on_gated(ask, cwd),
            Msg::SlowLog { ask, lines } => self.on_slow_log(ask, lines),
            Msg::SessionFreed { ask, free } => self.on_session_freed(ask, free),
            Msg::Frame {
                spawn_id,
                frame,
                bridge,
            } => {
                if self
                    .running
                    .as_ref()
                    .is_some_and(|r| r.spawn_id == spawn_id)
                {
                    // Only this launch's stock stdout proves tool execution.
                    // route_frame also receives bridge traffic and replays.
                    if !bridge && !self.quiet && self.agent.is_omp() {
                        self.observe_stock_turn(&frame);
                    }
                    // Private bridge exchange. Never forward prompt/tool samples to the UI or logs.
                    if frame.ty.as_deref() == Some("adaptive_effort") {
                        if bridge
                            && !self.quiet
                            && let Some(run) = self.running.as_ref()
                            && let Ok(round) =
                                serde_json::from_slice::<super::thinking::OmpRound>(&frame.raw)
                        {
                            let level =
                                round.resolve(&self.agent, run.bot.is_some(), &mut self.omp_effort);
                            let bridge = run.bridge.clone();
                            let params = serde_json::value::to_raw_value(
                                &json!({"id": round.id, "level": level}),
                            )
                            .ok();
                            tokio::spawn(async move {
                                let _ = bridge
                                    .request(
                                        "adaptive_effort.resolve",
                                        params,
                                        Some(Duration::from_secs(1)),
                                    )
                                    .await;
                            });
                        }
                    } else if frame.ty.as_deref() == Some("momo_ui_images") {
                        if bridge && !self.quiet {
                            self.snapshot_ui_images(frame.value);
                        }
                    } else if frame.ty.as_deref() == Some("work_context") {
                        if bridge && !self.quiet {
                            self.resolve_work_context(&frame.value);
                        }
                    } else if frame.ty.as_deref() == Some("item_work_check") {
                        if bridge && !self.quiet {
                            self.check_item_tool(&frame);
                        }
                    } else if matches!(
                        frame.ty.as_deref(),
                        Some(
                            "desktop_slot_acquire" | "desktop_slot_touch" | "desktop_slot_release"
                        )
                    ) {
                        if bridge && !self.quiet {
                            let data = json!({"tab": self.tab, "cmd": self.applied, "desktopSpawnId": spawn_id});
                            super::tap(&self.tab, "sidecar.frame", &data, Some(&frame.raw));
                            let mut data = data;
                            if crate::hooks::routed(&self.tab) {
                                data["frame"] = frame.value;
                                self.post("sidecar.frame", data, Some(frame.raw), false);
                            } else {
                                self.events.send_bin("sidecar.frame", &data, frame.raw);
                            }
                        }
                    } else if frame.ty.as_deref() == Some("bot_session_changed") {
                        self.revoke_bot();
                    } else {
                        if bridge && matches!(frame.ty.as_deref(), Some("response" | "ready")) {
                            // Only this child's stdout may answer a stock command for its launch.
                            self.revoke_bot();
                        }
                        let bot_spawn = (!bridge
                            && frame.ty.as_deref() == Some("host_tool_call")
                            && self.current_bot().is_some_and(BotChat::bound))
                        .then_some(spawn_id);
                        self.route_frame(frame, bot_spawn);
                    }
                }
            }
            Msg::BotChecked {
                spawn_id,
                unchanged,
                check,
            } => {
                if let Some(r) = self.running.as_mut().filter(|r| r.spawn_id == spawn_id)
                    && let Some(bot) = &mut r.bot
                    && (!unchanged || !r.proc.running() || !bot.bridge_confirmed(&self.cwd))
                {
                    r.bot = None;
                }
                match check {
                    BotCheck::Start(generation) => self.after_answered(generation),
                    BotCheck::Call(reply) => {
                        let id = self
                            .running
                            .as_ref()
                            .filter(|r| r.spawn_id == spawn_id)
                            .and_then(|r| r.bot.as_ref())
                            .filter(|b| b.bound());
                        let _ = reply.send(id.map(|b| b.id.clone()));
                    }
                }
            }
            Msg::BridgeLost { spawn_id } => {
                if self
                    .running
                    .as_ref()
                    .is_some_and(|r| r.spawn_id == spawn_id)
                {
                    self.revoke_bot();
                    self.emit("sidecar.bridgeLost", json!({}));
                }
            }
            Msg::Stderr { spawn_id, text } => self.on_stderr(spawn_id, &text),
            Msg::ChildExit { spawn_id, exit } => self.on_child_exit(spawn_id, exit),
            Msg::Drained { generation, reason } => self.on_drained(generation, reason),
            Msg::BridgeConnected { generation, result } => {
                self.on_bridge_connected(generation, result)
            }
            Msg::EntryIds {
                id,
                generation,
                messages,
            } => self.on_entry_ids(id, generation, messages),
            Msg::SlowTimer { generation, epoch } => {
                if epoch == self.slow_epoch && self.is_live(generation) {
                    self.start_is_slow(generation);
                }
            }
            Msg::RestartTimer { epoch } => {
                if epoch == self.restart_epoch && !self.disposed {
                    self.spawn();
                }
            }
            Msg::NegotiateTimeout { generation, id } => self.on_negotiate_timeout(generation, &id),
            Msg::StockTimeout { generation, id } => {
                if self.is_live(generation)
                    && let Some(running) = &mut self.running
                    && let Some(at) = running.pending.iter().position(|pending| pending.id == id)
                {
                    let expired = running.pending.remove(at);
                    self.expire_pending(expired);
                }
            }
            Msg::QueueWaits { generation } => {
                if self.is_live(generation) && self.status == "starting" && !self.detail.queued {
                    self.set_status(
                        "starting",
                        Detail {
                            queued: true,
                            ..Detail::default()
                        },
                    );
                }
            }
            Msg::SlotGranted { generation, slot } => self.on_slot(generation, slot),
            Msg::AllExited => return self.on_all_exited(),
            Msg::StopAll(reply) => {
                let stopped = self.stop_all(false);
                let _ = reply.send(stopped);
            }
            Msg::Shutdown(reply) => {
                let stopped = self.stop_all(true);
                let _ = reply.send(stopped);
            }
            Msg::AgentStarted {
                generation,
                start_epoch,
                result,
                switch_reply,
            } => self.on_agent_started(generation, start_epoch, result, switch_reply),
            Msg::AgentEvent {
                generation,
                turn_gen,
                event,
            } => self.on_agent_event(generation, turn_gen, *event),
            Msg::AgentRoutedSkills {
                generation,
                turn_gen,
                now_ms,
                names,
            } => {
                if self.is_live(generation)
                    && matches!(self.agent.turn_flight(), (current, true, _) if current == turn_gen)
                {
                    let scope = self
                        .agent
                        .resume_handle
                        .as_ref()
                        .map_or(self.tab.as_str(), |h| h.native_id.as_str());
                    let frames = self
                        .agent
                        .transcript
                        .record_routed_skills(scope, turn_gen, now_ms, names);
                    self.emit_agent_frames(&frames);
                }
            }
            Msg::AgentStallCheck => self.on_agent_stall_check(),
            Msg::AgentPromptTurn {
                generation,
                entry_id,
                turn_gen,
            } => {
                if self.is_live(generation) {
                    let mut frames = self.agent.sync_turn_observer();
                    if let Some(key) = self.agent.transcript.confirm_aside(&entry_id) {
                        self.agent.asides.delivered(key);
                    }
                    // An accepted instruction is visible even while a long tool produces no events.
                    if self.agent.active_turn_in_flight()
                        && self.agent.current_turn_gen() == turn_gen
                    {
                        self.agent
                            .transcript
                            .assign_prompt_turn(&entry_id, turn_gen);
                        let session = self
                            .agent
                            .resume_handle
                            .as_ref()
                            .map_or(self.tab.as_str(), |h| h.native_id.as_str());
                        self.agent
                            .transcript
                            .deliver_prompts(session, turn_gen, &mut frames);
                    } else {
                        self.agent
                            .transcript
                            .deliver_late_instruction(&entry_id, &mut frames);
                    }
                    self.emit_agent_frames(&frames);
                }
            }
            Msg::AgentPromptUnsent {
                generation,
                entry_id,
            } => {
                if self.is_live(generation) {
                    self.agent.transcript.drop_unsent_prompt(&entry_id);
                }
            }
            Msg::AgentHibernated {
                generation,
                result,
                reply,
            } => {
                let pending = self.after_checkpoint.take().unwrap_or_default();
                self.on_agent_hibernated(generation, result, reply);
                for (seq, command) in pending {
                    self.handle(Msg::Seq(seq, command));
                }
            }
            Msg::AgentCommandDone {
                generation,
                seq,
                reply,
                result,
            } => self.on_agent_command_done(generation, seq, reply, result),
            Msg::AgentTitle {
                epoch,
                force,
                title,
                answer,
            } => self.on_agent_title(epoch, force, title, answer),
            Msg::AgentSteerReplacement {
                request,
                generation,
                turn_gen,
                epoch,
                seq,
                mut reply,
            } => {
                if !self.is_live(generation)
                    || self.agent.current_turn_gen() != turn_gen
                    || self.agent.judge.epoch != epoch
                {
                    self.on_agent_command_done(
                        generation,
                        seq,
                        reply,
                        Err(Fault::new("busy", "Steer was superseded")),
                    );
                } else if request["type"] == "agent_control_aside" {
                    // The transport changed or the turn ended. Re-enter the
                    // private aside path without another mid-turn attempt.
                    self.dispatch_held_turn(request, seq, reply);
                } else if self.agent.active_turn_in_flight() {
                    let response = json!({
                        "type":"response", "command":request["type"], "success":true,
                        "id":request["id"].as_str().map_or_else(|| format!("gui-{seq}"), str::to_owned),
                    });
                    self.agent.enqueue_instruction(request, seq, now_ms());
                    let frames = self.agent.take_outbox();
                    self.emit_agent_frames(&frames);
                    self.on_agent_command_done(generation, seq, reply, Ok(response));
                } else if !self.agent.start_judge(
                    &request,
                    seq,
                    generation,
                    self.inbox.clone(),
                    &mut reply,
                ) {
                    self.dispatch_held_turn(request, seq, reply);
                }
            }
            Msg::AgentJudged(done) => self.agent_judged(done),
            Msg::AgentSuggestDone(done) => self.on_suggest_done(*done),
            Msg::AgentApprovalModeDone {
                generation,
                seq,
                reply,
                next_mode,
                canonical,
                drop_active_on_error,
                result,
            } => self.on_agent_approval_mode_done(
                generation,
                seq,
                reply,
                next_mode,
                canonical,
                drop_active_on_error,
                result,
            ),
            Msg::SetSelection {
                account_id,
                backend,
                model_id,
                sub_provider,
                isolated_env,
                custom_base_url,
                reply,
            } => {
                self.on_set_selection(
                    account_id,
                    backend,
                    model_id,
                    sub_provider,
                    isolated_env,
                    custom_base_url,
                    reply,
                );
            }
            Msg::RevokeItem {
                item,
                generation,
                session,
                reply,
            } => {
                let current = self
                    .session
                    .as_ref()
                    .and_then(|s| s.session_file.as_deref())
                    .or(self.session_path.as_deref());
                if self.item_worker_peer.is_none()
                    && session.as_deref().is_none_or(|s| current == Some(s))
                    && self.items_file.as_deref().is_some_and(|file| {
                        crate::agentctl::service::launch_assignment(
                            file.as_ref(),
                            self.item_worker_tab.as_deref(),
                            current,
                        ) == Some((item.clone(), generation))
                    })
                {
                    let mut exits: Vec<_> = self.exiting.iter().map(|p| p.exited.clone()).collect();
                    if let Some(running) = &self.running {
                        exits.push(running.confirmed_exit.clone());
                    }
                    exits.extend(self.wsl_exit.clone());
                    let starting = self.agent.start_in_flight;
                    let native = self.agent.active.as_ref().map(|a| Arc::clone(&a.session));
                    self.command(Command::Kill);
                    let (mut receipt, exited) = oneshot::channel();
                    let _ = reply.send(Some(exited));
                    tokio::spawn(async move {
                        let confirmed = async {
                            if starting {
                                return false;
                            }
                            for mut exit in exits {
                                if exit.wait_for(|gone| *gone).await.is_err() {
                                    return false;
                                }
                            }
                            if let Some(native) = native {
                                let Some(lifetime) = native.lock().await.runtime_lifetime.clone()
                                else {
                                    return false;
                                };
                                while lifetime.strong_count() != 0 {
                                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                                }
                            }
                            // A sleeping lane has no roots left to wait for. The caller still checks the tag.
                            true
                        };
                        tokio::select! {
                            _ = receipt.closed() => {}
                            gone = confirmed => { let _ = receipt.send(gone); }
                        }
                    });
                } else {
                    let _ = reply.send(None);
                }
            }
            Msg::WorktreeLifecycleSettings(reply) => self.command(Command::Bridge {
                spawn_id: None,
                method: "worktree_lifecycle_settings".into(),
                params: None,
                timeout: Some(super::WORKTREE_EXIT_TIMEOUT),
                reply,
            }),
            Msg::Bridge {
                method,
                params,
                timeout,
                reply,
            } => self.command(Command::Bridge {
                spawn_id: None,
                method,
                params,
                timeout: Some(timeout),
                reply,
            }),
            Msg::TurnTarget(reply) => {
                let _ = reply.send(self.turn_target());
            }
            Msg::SubmitTurn {
                live,
                person_prompt,
                generation,
                spawn,
                seq,
                command,
                receipt,
                reply,
            } => {
                if !receipt.is_closed() && live.is_none_or(|guard| guard.has_changed().is_ok()) {
                    match self.turn_target() {
                        Ok((current, process, _, _))
                            if generation == current && spawn == process =>
                        {
                            self.page_turns.borrow_mut().insert(seq, reply);
                            // The page waiter owns the deadline. Letting the
                            // inner stock timer drop the receipt first would report
                            // a disconnect and prematurely release the start guard.
                            // Only this synchronous admission can start a person turn. A
                            // rejected or queued prompt leaves no credit for the next one.
                            self.agent.person_prompt_seq = person_prompt.then_some(seq);
                            self.stock(seq, &command, None, receipt);
                            self.agent.person_prompt_seq = None;
                        }
                        _ => {
                            let _ = receipt.send(Err(Fault::new(
                                "sidecar_not_connected",
                                "Sidecar disconnected",
                            )));
                        }
                    }
                }
            }
            Msg::HostAnswer {
                frame,
                expected_spawn,
                reply,
            } => {
                let result = if self.quit
                    || self.disposed
                    || self.after_checkpoint.is_some()
                    || !matches!(self.status, "starting" | "ready")
                    || expected_spawn != self.spawn_counter
                    || (self.agent.is_omp()
                        && self.wsl_active.is_none()
                        && self
                            .running
                            .as_ref()
                            .is_none_or(|r| r.spawn_id != expected_spawn || !r.proc.running()))
                {
                    Err(disconnected())
                } else {
                    self.command(Command::Send(frame));
                    Ok(())
                };
                let _ = reply.send(result);
            }
            Msg::LocalSpawn(reply) => {
                let _ = reply.send(self.local_command_spawn());
            }
            Msg::ItemProcess {
                peer,
                tab,
                session,
                reply,
            } => {
                let live = (|| {
                    if self.item_worker_peer.as_ref() != Some(&peer)
                        || self.item_worker_tab.as_ref() != Some(&tab)
                        || self.held_session().as_ref() != Some(&session)
                    {
                        return None;
                    }
                    let (_, spawn, _, omp) = self.turn_target().ok()?;
                    let pid = if omp {
                        let run = self.running.as_ref()?;
                        if self.local_command_spawn() != Some(spawn)
                            || run.item_bridge_proof.is_none()
                        {
                            return None;
                        }
                        run.proc.pid?
                    } else {
                        // Direct APIs and per-turn CLIs may have no persistent PID.
                        // A Codex server swap, however, invalidates the old lease.
                        self.agent.active.as_ref()?;
                        if !self.agent.paired_session_visible() {
                            return None;
                        }
                        match self.agent.backend {
                            BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex) => {
                                self.agent.pid()?
                            }
                            _ => self.agent.pid().unwrap_or_default(),
                        }
                    };
                    Some((pid, spawn))
                })();
                let _ = reply.send(live);
            }
            Msg::CurrentBot(spawn_id, reply) => self.command(Command::BotQuery { spawn_id, reply }),
            Msg::LocalCommand {
                spawn,
                command,
                timeout,
                reply,
            } => {
                let current = self.local_command_spawn();
                let super::LocalCommand(command, gui) = command;
                let kind = command["type"].as_str().unwrap_or_default();
                if self.disposed || self.quit || (spawn.is_some() && spawn != current) {
                    let _ = reply.send(Err(disconnected()));
                } else if kind == "get_recovery_goal" {
                    let goal = command["session"]
                        .as_str()
                        .and_then(|session| self.recovery(session, None))
                        .and_then(|request| request.export_goal());
                    let _ = reply.send(Ok(goal.map(|goal| json!(goal))));
                } else if !self.agent.is_omp()
                    && let Some(read) = self.agent.computer_read(&command)
                {
                    // Usage and catalog reads of this computer's accounts: no session state, so a lane that is
                    // still starting answers them too.
                    tokio::spawn(async move {
                        let _ = reply.send(read.await.map(Some));
                    });
                } else if !self.agent.is_omp() && reply.is_closed() && adapter_read(kind) {
                    // Its caller's wait ran out while it stood in the inbox: answering it would only hold up the
                    // commands behind it (#877). A change is never left out here, whoever still waits for it.
                } else if !self.agent.is_omp()
                    && self.status == "ready"
                    && self.after_checkpoint.is_none()
                    && (adapter_read(kind)
                        || matches!(
                            kind,
                            "set_session_name" | "abort_and_restore_queue" | "set_goal"
                        ))
                {
                    // A lifecycle Stop waits for the end of the run in the pool,
                    // even when the adapter defers its interrupt acknowledgement.
                    let answer = self.agent.dispatch_request(
                        &command,
                        &self.tab,
                        &self.cwd,
                        0,
                        self.generation,
                        now_ms(),
                        self.inbox.clone(),
                        &mut None,
                        false,
                    );
                    if matches!(kind, "abort_and_restore_queue" | "set_goal") {
                        let outbox = self.agent.take_outbox();
                        self.emit_agent_frames(&outbox);
                    }
                    if kind == "set_session_name" && answer.is_ok() {
                        self.agent_title_named();
                    }
                    match answer {
                        Ok(DispatchOutcome::Immediate(frame)) => StockCaller::Local(reply, timeout)
                            .answer(self, frame.to_string().into_bytes()),
                        Ok(DispatchOutcome::Deferred) if kind == "abort_and_restore_queue" => {
                            let _ = reply.send(Ok(None));
                        }
                        Ok(DispatchOutcome::Deferred) => {
                            let _ = reply.send(Err(Fault::internal("An adapter read deferred")));
                        }
                        Err(fault) => {
                            let _ = reply.send(Err(fault));
                        }
                    }
                } else if let Some(current) = current {
                    if !reply.is_closed() {
                        if let Some(gui) = gui {
                            self.gui_when_named(current, gui, command, reply);
                        } else {
                            self.internal(
                                command,
                                Waiter::Caller(StockCaller::Local(reply, timeout)),
                                Some(timeout),
                            );
                        }
                    }
                } else {
                    let _ = reply.send(Ok(None));
                }
            }
            Msg::GuiAnswer(reply, response) => self.barrier(Barrier::Page(reply, response)),
            Msg::ForgetClosedCommands => {
                self.page_turns
                    .borrow_mut()
                    .retain(|_, reply| !reply.is_closed());
                if let Some(running) = self.running.as_mut() {
                    running.unnamed.retain(|page| !page.reply.is_closed());
                    // A session change still moves the tab when omp answers it, whoever stopped waiting (`on_response`):
                    // until then nothing may take the session omp named before it for the one it is on.
                    running.pending.retain(|pending| match &pending.waiter {
                        _ if SESSION_CHANGING_COMMANDS.contains(&pending.command.ty.as_str()) => {
                            true
                        }
                        Waiter::Caller(StockCaller::Local(reply, _)) => !reply.is_closed(),
                        Waiter::Caller(StockCaller::Main(seq, reply))
                            if seq & PAGE_SEQUENCE != 0 =>
                        {
                            !reply.is_closed()
                        }
                        _ => true,
                    });
                }
            }
            Msg::IsBusy(reply) => {
                let _ = reply.send(self.is_busy());
            }
            Msg::LiveSnapshot(reply) => {
                let snapshot = if !self.agent.is_omp() {
                    self.agent.live_snapshot()
                } else {
                    self.omp_live.snapshot()
                };
                let _ = reply.send(snapshot);
            }
        }
        false
    }

    /// The lane is over: whatever still waits on it is told.
    async fn end(&mut self, messages: &mut mpsc::UnboundedReceiver<Msg>) {
        let exit_confirmed = self.wsl_exit.as_ref().is_none_or(|proof| *proof.borrow())
            && self.agent.stopping.iter().all(|done| *done.borrow());
        self.flush_barriers();
        super::finish(&self.tab, exit_confirmed);
        crate::hooks::lane_ended(&self.tab);
        // A concurrent send can be accepted before close but publish after try_recv sees an
        // empty queue. Drain to EOF so a caller holding its inbox never keeps its own reply
        // sender alive. Unbounded send is synchronous, so a sender cannot hold a
        // permit across an await. Closing rejects all new sends.
        messages.close();
        drain_closed_inbox(exit_confirmed, |cx| messages.poll_recv(cx)).await;

        // Finish the open request only after every numbered exit waiter has received
        // its proof. A watch already handed to another task owns its own reply.
        if let Some(reply) = self.open_reply.take() {
            let _ = reply.send(Ok(()));
        }
    }

    fn is_busy(&self) -> bool {
        self.agent.is_streaming()
            || self.agent.compacts_on_request()
            || self.omp_turn_active
            || self.held.is_some()
    }

    #[allow(clippy::too_many_arguments)]
    fn on_set_selection(
        &mut self,
        account_id: String,
        backend: BackendId,
        model_id: String,
        sub_provider: Option<String>,
        isolated_env: BTreeMap<String, String>,
        custom_base_url: Option<String>,
        reply: oneshot::Sender<Result<(), Fault>>,
    ) {
        if self.is_busy() {
            let _ = reply.send(Err(Fault::new(
                "busy",
                "Cannot switch account or model while a turn is actively running.",
            )));
            return;
        }
        let (model_id, sub_provider) = match self.agent.requested_selection(
            Some(&account_id),
            backend,
            &model_id,
            sub_provider,
        ) {
            Ok(selection) => selection,
            Err(fault) => {
                let _ = reply.send(Err(fault));
                return;
            }
        };
        let was_omp = self.agent.is_omp();
        let prev_model = self.agent.model.clone();
        let prev_sub_provider = self.agent.sub_provider.clone();
        let target_model = model_id.clone();
        let target_sub_provider = sub_provider.clone();
        let switched = match self.agent.apply_selection(
            account_id,
            backend,
            model_id,
            sub_provider,
            isolated_env,
            custom_base_url,
        ) {
            Ok(switched) => switched,
            Err(fault) => {
                let _ = reply.send(Err(fault));
                return;
            }
        };
        if switched
            && was_omp
            && let Some(path) = self.held_session()
        {
            self.agent.home_privacy.leave_stock(&path);
        }
        if let Some(handle) = self.agent.take_changed_handle() {
            self.emit("sidecar.resumeHandle", json!({ "resumeHandle": handle }));
        }
        if switched && was_omp && self.running.is_some() {
            self.stop_child(None);
        } else if !switched && self.agent.is_omp() && self.running.is_some() {
            // Same OMP account: forward `set_model` directly to the live stock OMP session and
            // await its correlated response or timeout — propagating rejections/timeouts faithfully.
            let (provider, effective_model_id) = match target_sub_provider
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(sub) => (sub.to_owned(), target_model),
                None => {
                    if let Some((prov, id)) = target_model.split_once('/')
                        && !prov.is_empty()
                        && !id.is_empty()
                    {
                        let id = crate::agent::concrete_model(id).unwrap_or(&target_model);
                        (prov.to_owned(), id.to_owned())
                    } else {
                        let fallback_prov = self
                            .agent
                            .structured_model_info()
                            .and_then(|info| {
                                info.get("provider")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                            })
                            .unwrap_or_else(|| "omp".to_owned());
                        (fallback_prov, target_model)
                    }
                }
            };
            let cmd = json!({
                "type": "set_model",
                "provider": provider,
                "modelId": effective_model_id,
            });
            let Value::Object(map) = cmd else {
                self.agent.model = prev_model;
                self.agent.sub_provider = prev_sub_provider;
                let _ = reply.send(Err(Fault::new(
                    "set_model_failed",
                    "Failed to build set_model command",
                )));
                return;
            };
            let info = CommandInfo {
                ty: "set_model".to_owned(),
                name: None,
                session_path: None,
                session_dir: None,
            };
            let raw: std::collections::BTreeMap<String, Box<RawValue>> = map
                .into_iter()
                .filter_map(|(key, value)| {
                    Some((key, RawValue::from_string(value.to_string()).ok()?))
                })
                .collect();
            let (cancel_tx, cancel_rx) = oneshot::channel();
            let waiter = Waiter::SetModel {
                reply,
                prev_model,
                prev_sub_provider,
                _cancel_timer: cancel_tx,
            };
            let generation = self.generation;
            match self.send_command(raw, info, waiter, Some(COMMAND_TIMEOUT)) {
                Ok(id) => {
                    let inbox = self.inbox.clone();
                    tokio::spawn(async move {
                        tokio::select! {
                            _ = cancel_rx => {}
                            () = tokio::time::sleep(COMMAND_TIMEOUT) => {
                                let _ = inbox.send(Msg::StockTimeout { generation, id });
                            }
                        }
                    });
                }
                Err(Waiter::SetModel {
                    reply,
                    prev_model,
                    prev_sub_provider,
                    ..
                }) => {
                    self.agent.model = prev_model;
                    self.agent.sub_provider = prev_sub_provider;
                    let _ = reply.send(Err(disconnected()));
                }
                Err(_) => {}
            }
            return;
        }
        if !self.agent.is_omp() {
            self.emit_model_changed();
        }
        if switched {
            self.set_status("asleep", Detail::default());
        }
        let _ = reply.send(Ok(()));
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Start => self.start(),
            Command::Restart {
                cwd,
                resume_session_path,
            } => self.restart(cwd, resume_session_path),
            Command::Kill => {
                if !self.agent.is_omp() {
                    self.stop_agent();
                    self.set_status("exited", Detail::default());
                } else {
                    self.stop_child(None);
                }
            }
            Command::SleepStock { spawn, reply } => {
                let ready = self.status == "ready"
                    && !self.quit
                    && !self.disposed
                    && !self.is_busy()
                    && self.agent.is_omp()
                    && self.wsl_active.is_none()
                    && self
                        .running
                        .as_ref()
                        .is_some_and(|r| Some(r.spawn_id) == spawn && r.proc.running());
                if ready {
                    self.revoke_bot();
                    self.sleep_omp();
                }
                let _ = reply.send(ready);
            }
            Command::Sleep(reply) => {
                self.revoke_bot();
                self.sleep(reply);
            }
            Command::Wake(reply) => {
                let result = self.wake();
                let _ = reply.send(result);
            }
            Command::Dispose {
                stdin_grace,
                quitting,
            } => {
                // Window close can reach this lane before stopAll finishes
                // notifying earlier lanes. The desktop already knows why.
                self.quit |= quitting;
                self.dispose(stdin_grace);
            }
            Command::Cwd(cwd) => {
                if !self.on_reserved_session() {
                    if self.cwd != cwd {
                        self.revoke_bot();
                    }
                    self.cwd = cwd;
                }
            }
            Command::Gate => {
                self.revoke_bot();
                self.start_gate = true;
            }
            Command::Refused => {}
            Command::Stock {
                seq,
                command,
                timeout,
                reply,
            } => self.stock(seq, &command, timeout, reply),
            Command::Queue {
                spawn_id,
                command,
                bridge_connected,
                reply,
            } => {
                if !self
                    .running
                    .as_ref()
                    .is_some_and(|r| r.spawn_id == spawn_id)
                {
                    let _ = reply.send(Err(disconnected()));
                    return;
                }
                // Consume the sequence even when the GUI's command cannot be decoded.
                let command: Value = match serde_json::from_str(command.get()) {
                    Ok(command) => command,
                    Err(error) => {
                        let _ = reply.send(Err(queue_json_error(error)));
                        return;
                    }
                };
                let session = self.held_session();
                let held = held_queue::command(
                    &command,
                    self.held_queue_file.as_deref(),
                    session.as_deref(),
                    now_ms(),
                );
                let step = match held {
                    Some(step) => step,
                    None => {
                        let Some(running) = self.running.as_mut() else {
                            let _ = reply.send(Err(disconnected()));
                            return;
                        };
                        queue_commands::start(
                            command,
                            &mut running.chips,
                            bridge_connected,
                            now_ms(),
                        )
                    }
                };
                self.queue_step(step, reply);
            }
            Command::Send(frame) => {
                if !self.agent.is_omp() {
                    if let Ok(request) = serde_json::from_str::<Value>(frame.get())
                        && self.suggest_command(&request).is_some()
                    {
                        return;
                    }
                    let mut no_reply = None;
                    let dispatched = self.agent.dispatch_command(
                        frame.get(),
                        &self.tab,
                        &self.cwd,
                        self.applied,
                        self.generation,
                        now_ms(),
                        self.inbox.clone(),
                        &mut no_reply,
                    );
                    let outbox = self.agent.take_outbox();
                    self.emit_agent_frames(&outbox);
                    if let Err(fault) = dispatched {
                        self.on_agent_event(
                            self.generation,
                            None,
                            AgentEvent::Error {
                                code: fault.code.into_owned(),
                                message: fault.message,
                                retryable: false,
                            },
                        );
                    }
                    return;
                }
                let frame = cleaned_omp_frame(&frame).unwrap_or(frame);
                let ty = head_of(frame.get()).and_then(|(ty, _)| ty);
                let changes_session = ty
                    .as_deref()
                    .is_some_and(|ty| SESSION_CHANGING_COMMANDS.contains(&ty));
                // R14: A raw frame has no answer the handoff authority could settle on: an input or a session change
                // is not written while a handoff is held (it goes through `sidecar.command`).
                if self.handoff.held()
                    && (changes_session
                        || ty.as_deref().is_some_and(|ty| INPUT_COMMANDS.contains(&ty)))
                {
                    super::tap(
                        &self.tab,
                        "sidecar.sendRefused",
                        &json!({ "type": ty, "reason": "handoff_held" }),
                        None,
                    );
                    return;
                }
                if changes_session && self.running.as_ref().is_some_and(|r| r.bot.is_some()) {
                    self.revoke_bot();
                }
                let mut line = frame.get().as_bytes().to_vec();
                line.push(b'\n');
                self.write_line(line);
            }
            Command::BotQuery {
                spawn_id: None,
                reply,
            } => {
                let _ = reply.send(self.current_bot().map(|b| b.id.clone()));
            }
            Command::BotQuery {
                spawn_id: Some(spawn),
                reply,
            } => {
                if self.running.as_ref().is_some_and(|r| r.spawn_id == spawn)
                    && self.current_bot().is_some_and(BotChat::bound)
                    && let Some(id) = self.internal(
                        json!({ "type": "get_state" }),
                        Waiter::BotCheck(spawn, reply),
                        Some(COMMAND_TIMEOUT),
                    )
                {
                    let generation = self.generation;
                    let inbox = self.inbox.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(COMMAND_TIMEOUT).await;
                        let _ = inbox.send(Msg::StockTimeout { generation, id });
                    });
                }
            }
            Command::DesktopProcess {
                spawn_id,
                action,
                reply,
            } => {
                let Some(running) = self.running.as_ref().filter(|r| r.spawn_id == spawn_id) else {
                    let _ = reply.send(false);
                    return;
                };
                match action {
                    DesktopProcessAction::Watch => {
                        let mut proof = running.confirmed_exit.clone();
                        tokio::spawn(async move {
                            let confirmed = proof.wait_for(|gone| *gone).await.is_ok();
                            let _ = reply.send(confirmed);
                        });
                    }
                    DesktopProcessAction::Abort | DesktopProcessAction::Restart => {
                        self.internal(
                            json!({ "type": "abort" }),
                            Waiter::Ignore,
                            Some(COMMAND_TIMEOUT),
                        );
                        if matches!(action, DesktopProcessAction::Restart) {
                            self.restart(None, None);
                        }
                        let _ = reply.send(true);
                    }
                }
            }
            Command::Bridge {
                ref method, reply, ..
            } if method.starts_with("item_work.") => {
                let _ = reply.send(Err(no_bridge()));
            }
            Command::SpawnBridge { spawn_id, reply } => {
                if let Some(running) = self.running.as_ref().filter(|r| r.spawn_id == spawn_id) {
                    let _ = reply.send((running.bridge.clone(), self.cwd.clone()));
                }
            }
            Command::Bridge {
                spawn_id,
                method,
                params,
                timeout,
                reply,
            } => {
                let Some(running) = self
                    .running
                    .as_ref()
                    .filter(|r| spawn_id.is_none_or(|id| id == r.spawn_id))
                else {
                    let _ = reply.send(Err(no_bridge()));
                    return;
                };
                let bridge = running.bridge.clone();
                if matches!(
                    method.as_str(),
                    "sessions.switch_leaf" | "sessions.fork_from"
                ) {
                    self.revoke_bot();
                }
                // R15-1: A guided goal starts its turn in the bridge, not through stock's `prompt`: it carries the handoff
                // as `context` in front of its kickoff, and owns it until the bridge says whether the turn started.
                let mut params = params;
                let mut carried = None;
                // R16 B5: Another session's mail that wakes the tab (`agent_control.mail` with `triggerTurn`, or as an
                // aside) is read by the model the same way, so it carries the handoff in front of its content.
                let mail_turn = method == handoff::MAIL
                    && params.as_deref().is_some_and(|raw| {
                        serde_json::from_str::<Value>(raw.get())
                            .is_ok_and(|v| v["triggerTurn"] == true || v["deliverAs"] == "aside")
                    });
                if (method == handoff::GUIDED_GOAL || mail_turn)
                    && !self.handoff.staged().is_empty()
                    && let Some(mut object) =
                        params
                            .as_deref()
                            .map_or(Some(serde_json::Map::new()), |raw| {
                                serde_json::from_str::<serde_json::Map<String, Value>>(raw.get())
                                    .ok()
                            })
                {
                    object.insert(
                        "context".into(),
                        handoff::prefix(self.handoff.staged()).into(),
                    );
                    if let Ok(raw) = serde_json::value::to_raw_value(&object)
                        && let Some(history) = self.handoff.take()
                    {
                        params = Some(raw);
                        let key = handoff::Key::Bridge(self.applied);
                        self.handoff.own(key.clone(), history, None);
                        carried = Some(key);
                    }
                }
                let inbox = self.inbox.clone();
                tokio::spawn(async move {
                    let answer = bridge.request(&method, params, timeout).await;
                    if let Some(key) = carried {
                        let _ = inbox.send(Msg::HandoffResolved {
                            key,
                            ran: handoff::bridge_ran(&answer),
                        });
                    }
                    let _ = reply.send(answer);
                });
            }
            Command::Barrier(seq, reply) => self.barrier(Barrier::Main(seq, reply)),
            Command::WhenExited(reply) => {
                self.prune_exiting();
                let mut exits: Vec<watch::Receiver<bool>> = self
                    .exiting
                    .iter()
                    .map(|stopping| stopping.done.clone())
                    .collect();
                if let Some(running) = &self.running {
                    exits.push(running.proc.exited.clone());
                }
                if let Some(guest) = &self.wsl_active {
                    exits.push(guest.done.clone());
                }
                let mut proofs = self.agent.stopping.clone();
                proofs.extend(self.wsl_exit.clone());
                tokio::spawn(async move {
                    wait_all(exits).await;
                    for mut proof in proofs {
                        if proof.wait_for(|stopped| *stopped).await.is_err() {
                            let _ = reply.send(false);
                            return;
                        }
                    }
                    let _ = reply.send(true);
                });
            }
        }
    }

    // ---- start, resolve, spawn, launch ----------------------------------------------------------------------------
    fn on_reserved_session(&self) -> bool {
        self.session_path
            .as_deref()
            .is_some_and(|p| crate::wsl_copy::reference::parse_ref(p).is_some())
    }

    fn refuse_reserved_start(&mut self) -> bool {
        if let Some(fault) = self.session_path.as_deref().and_then(guest_state::refusal) {
            if self
                .session
                .as_ref()
                .is_some_and(|s| s.session_file != self.session_path)
            {
                self.set_session(None);
            }
            self.set_status("error", Detail::message(fault.message));
            return true;
        }
        false
    }

    fn enforce_explicit_account_binding(&self) -> bool {
        #[cfg(not(any(test, feature = "test-support")))]
        {
            true
        }
        #[cfg(any(test, feature = "test-support"))]
        {
            self.agent.accounts_override.is_some()
        }
    }

    fn resolve_omp_account_isolation(&self) -> Result<Option<BTreeMap<String, String>>, Detail> {
        if let Some(account_id) = self.agent.account_id.as_deref() {
            let resolved = if let Some(reg) = &self.agent.accounts_override {
                reg.resolve_session(account_id)
            } else {
                crate::accounts::resolve_session_isolation(account_id)
            };
            match resolved {
                Ok(res) => {
                    if res.backend != BackendId::Omp {
                        return Err(Detail::message(format!(
                            "Account `{account_id}` belongs to backend `{}` (expected `omp`).",
                            res.backend
                        )));
                    }
                    Ok(Some(res.isolated_env))
                }
                Err(err) => Err(Detail::message(err)),
            }
        } else if self.enforce_explicit_account_binding() {
            Err(Detail::needs_account())
        } else {
            Ok(None)
        }
    }

    fn start(&mut self) {
        if self.disposed || self.quit {
            return;
        }
        if let Some(bot) = &self.agent.bot
            && !crate::agentctl::journal::ownership::Ledger::load(self.agent.accounts().user_data())
                .is_ok_and(|ledger| !ledger.blocked(&bot.id))
        {
            self.set_status("error", Detail::message("Bot ownership unavailable"));
            return;
        }
        // Zero-auto-login & explicit-account-binding guard (fail closed BEFORE and AFTER profile init):
        // An unspecified tab (`account_id: None`) MUST NOT auto-spawn stock OMP against host ~/.omp
        // or launch a backend without an explicit registered account binding, even when OMP accounts
        // exist in the store.
        if self.agent.account_id.is_none() {
            let has_custom_registry = !self.agent.is_omp() && self.agent.registry.is_some();
            if !has_custom_registry && self.enforce_explicit_account_binding() {
                self.set_status("error", Detail::needs_account());
                return;
            }
        }
        self.agent.restore_model(&self.cwd);
        // Only a fresh lane can move without a history snapshot. Restores use the #58 switch at prompt submission.
        if self.start_seq == 0
            && self.spawn_rotation != SpawnRotation::AlreadySelected
            && self.is_new
            && self.session_path.is_none()
            && self.agent.resume_handle.is_none()
            && self.agent.handoff_history.is_empty()
            && self.handoff.staged().is_empty()
            && self.enforce_explicit_account_binding()
            && let Some(account_id) = self.agent.account_id.clone()
        {
            let req = crate::usage::rotation::Request {
                account_id,
                provider: self.agent.sub_provider.clone(),
                model: self.agent.model.clone(),
                error: None,
                phase: Some(crate::usage::rotation::RotationPhase::Spawn),
                strategy: None,
                exclude_account_ids: Vec::new(),
                exclude_routes: Vec::new(),
            };
            match crate::usage::rotation::registered(&self.agent.accounts(), &req) {
                Ok(d) if d["action"] == "switch" => {
                    let target = d["accountId"].as_str().unwrap_or_default();
                    let binding = match self.agent.accounts().resolve_session(target) {
                        Ok(binding) => binding,
                        Err(err) => {
                            self.set_status("error", Detail::message(err));
                            return;
                        }
                    };
                    let (model, provider) = req
                        .selected_model(&d)
                        .map(|(id, sub)| (id.to_owned(), sub.map(str::to_owned)))
                        .unzip();
                    let provider = provider.flatten();
                    if self.spawn_rotation == SpawnRotation::ReopenOnBackendChange
                        && self.agent.backend != binding.backend
                    {
                        self.emit("sidecar.agentBackend", json!({
                            "accountId":target, "backend":binding.backend, "model":model, "subProvider":provider,
                            "quotaSwitchLabel":d["label"], "reopenForRotation":true
                        }));
                        return;
                    }
                    if let Err(fault) = self.agent.apply_selection(
                        binding.account_id,
                        binding.backend,
                        model.clone().unwrap_or_default(),
                        provider,
                        binding.isolated_env,
                        binding.custom_base_url,
                    ) {
                        self.set_status("error", Detail::message(fault.message));
                        return;
                    }
                    self.agent.model = model;
                    self.emit("sidecar.agentBackend",json!({"accountId":self.agent.account_id,"backend":self.agent.backend,
                        "model":self.agent.model,"subProvider":self.agent.sub_provider,"quotaSwitchLabel":d["label"]}));
                }
                Ok(d) if d["action"] == "stop" && d["authExpired"] == true => {
                    self.set_status(
                        "error",
                        Detail::message(crate::usage::rotation::SIGN_IN_AGAIN),
                    );
                    return;
                }
                Ok(d) if d["action"] == "stop" => {
                    let mut message = "No eligible account has available quota.".to_owned();
                    if let Some(at) = d["resetAtMs"].as_u64() {
                        message
                            .push_str(&format!(" Next reset: {}", crate::care::iso_of(at as f64)));
                    }
                    self.set_status("error", Detail::message(message));
                    return;
                }
                Err(fault) => {
                    self.set_status("error", Detail::message(fault.message));
                    return;
                }
                _ => {}
            }
        }
        if self.start_seq != 0 {
            self.revoke_bot();
        }
        // omp + env resolution takes up to a few seconds. A restart()/start() landing inside that window supersedes
        // this pending spawn — it already killed whatever child existed (nothing yet) — so spawning on its answer
        // would orphan the newer child and tear it down with the session it just opened.
        self.start_seq += 1;
        if !self.agent.is_omp() {
            self.start_agent_backend();
            return;
        }
        if self.wsl_active.is_some() {
            return;
        }
        // Enforce registered/enabled OMP account verification BEFORE entering the Windows WSL path
        // too! Isolated OMP accounts cannot guarantee isolated-home / ambient-auth scrubbing inside
        // a shared WSL guest profile, so never silently run an isolated account over WSL.
        let omp_iso = match self.resolve_omp_account_isolation() {
            Ok(iso) => iso,
            Err(detail) => {
                self.set_status("error", detail);
                return;
            }
        };
        if cfg!(windows)
            && (self.on_reserved_session()
                || (self.session_path.is_none()
                    && (self.wsl_fresh
                        || self.wsl_project.as_ref().is_some_and(|p| p.resume_pending))))
            && let Some(project) = self.wsl_project.clone()
        {
            if omp_iso.as_ref().is_some_and(|env| !env.is_empty()) {
                if self.on_reserved_session() {
                    self.set_status(
                        "error",
                        Detail::message(
                            "Isolated OMP accounts cannot run inside a shared WSL guest profile.",
                        ),
                    );
                    return;
                }
                // Fresh/unbound WSL candidate: fall back to native Windows launch where isolated
                // `OMP_AGENT_DIR` / `PI_CODING_AGENT_DIR` and ambient auth scrubbing are enforced.
                self.wsl_fresh = false;
                self.start_direct();
                return;
            }
            if self.session_path.is_none() {
                match project.tab_record() {
                    Ok(Some((_, true))) => {
                        self.wsl_fresh = false;
                        self.start_direct();
                        return;
                    }
                    Ok(Some((reference, false))) => self.set_tab_session(Some(reference), false),
                    Ok(None) => (),
                    Err(_) => {
                        self.set_status(
                            "error",
                            Detail::message("The previous WSL host could not be verified."),
                        );
                        return;
                    }
                }
            }
            self.set_status("starting", Detail::default());
            let (seq, generation) = (self.start_seq, self.generation);
            let (inbox, path, cwd) = (
                self.inbox.clone(),
                self.session_path.clone(),
                self.cwd.clone(),
            );
            let exits = self.exiting.iter().map(|s| s.done.clone()).collect();
            tokio::spawn(async move {
                wait_all(exits).await;
                let result = project
                    .prepare(&cwd, path.as_deref())
                    .await
                    .map(|p| p.map(Box::new));
                let _ = inbox.send(Msg::WslPrepared {
                    seq,
                    generation,
                    cwd,
                    result,
                });
            });
            return;
        }
        self.start_direct();
    }

    fn start_agent_backend(&mut self) {
        self.stop_agent();
        if self.item_worker_peer.is_some() && self.assignment().is_none() {
            self.set_status(
                "error",
                Detail::message("The managed worker receipt is unavailable."),
            );
            return;
        }
        self.generation += 1;
        self.set_status("starting", Detail::default());
        self.agent.spawn_start(
            self.tab.clone(),
            self.cwd.clone(),
            self.generation,
            self.inbox.clone(),
        );
    }

    /// An adapter can refuse the sign-in before it opens a session. There is no
    /// turn to continue yet. Only a fresh host-routed worker can be rebound here.
    fn retry_worker_start(&mut self, fault: &mut Fault) -> bool {
        use crate::usage::rotation::{self, Request, RotationPhase};
        let Some(worker) = self.spawn_pool.as_ref() else {
            return false;
        };
        if !self.is_new
            || self.spawn_counter != 0
            || self.session_path.is_some()
            || self.agent.resume_handle.is_some()
            || !self.agent.handoff_history.is_empty()
            || !self.agent.judge.queue.is_empty()
            || self.agent.judge.admitted.is_some()
            || !rotation::auth_required(&fault.code, &fault.message)
        {
            return false;
        }
        let Some(account_id) = self.agent.account_id.clone() else {
            return false;
        };
        let registry = self.agent.accounts();
        let mut request = Request {
            account_id,
            provider: self.agent.sub_provider.clone(),
            model: self.agent.model.clone(),
            phase: Some(RotationPhase::Error),
            error: Some(json!({"code":"authentication_error"})),
            ..Default::default()
        };
        *fault = Fault::new("needs_account", rotation::SIGN_IN_AGAIN);
        if rotation::record_rejection(&registry, &request).is_err() {
            return false;
        }
        request.error = None;
        let Ok(next) = rotation::registered_for_worker(&registry, &request, Some(worker)) else {
            return false;
        };
        let Some(account) = next["accountId"].as_str() else {
            return false;
        };
        let Some((model, provider)) = request.selected_model(&next) else {
            return false;
        };
        let Ok(binding) = registry.resolve_session(account) else {
            return false;
        };
        if let Err(error) = self.agent.apply_selection(
            binding.account_id,
            binding.backend,
            model.into(),
            provider.map(str::to_owned),
            binding.isolated_env,
            binding.custom_base_url,
        ) {
            *fault = error;
            return false;
        }
        // Stock starts a child process and never calls on_agent_started to
        // publish the replacement binding to the desktop pool.
        if self.agent.is_omp() {
            self.spawn_pool = None;
            self.emit(
                "sidecar.agentBackend",
                json!({"accountId":self.agent.account_id,"backend":self.agent.backend,
                    "model":self.agent.model,"subProvider":self.agent.sub_provider}),
            );
        }
        self.start();
        true
    }

    fn on_agent_started(
        &mut self,
        generation: u64,
        start_epoch: u64,
        result: Result<StartedAgent, Fault>,
        switch_reply: Option<Box<PendingSwitchReply>>,
    ) {
        if !self.is_live(generation) || self.quit {
            if let Ok(started) = result {
                self.agent.stop_unattached(started.adapter, started.session);
            }
            if let Some(sr) = switch_reply
                && let Some(reply) = sr.reply
            {
                let _ = reply.send(Err(disconnected()));
            }
            return;
        }
        // R7/R8/R9 P1-2 & P1-8: Drop any late-completing adapter (success or failure) from a
        // superseded start epoch AND explicitly reply `superseded` to any deferred `set_model` caller!
        if start_epoch != self.agent.current_start_epoch() {
            if let Ok(started) = result {
                self.agent.stop_unattached(started.adapter, started.session);
            }
            if let Some(sr) = switch_reply {
                self.on_agent_command_done(
                    generation,
                    sr.seq,
                    sr.reply,
                    Err(Fault::new(
                        "superseded",
                        "Model/account switch was superseded by a newer request",
                    )),
                );
            }
            return;
        }
        self.agent.start_in_flight = false;
        let switch_binding = self.agent.switch_binding.take();
        let judge_boot = std::mem::take(&mut self.agent.judge.booting);
        match result {
            Ok(started) => {
                self.spawn_pool = None;
                // R8/R9 P1-2, P1-8 & P1-11: Commit replacement account metadata ONLY on successful
                // start AND re-verify the target account is still enabled before attaching; on
                // rejection, reply `Err("account_disabled")` directly to `set_model`!
                if let Some(sw) = started.committed_switch {
                    let account_still_enabled = match &self.agent.accounts_override {
                        Some(reg) => reg.resolve_session(&sw.account_id).is_ok(),
                        None => {
                            !crate::accounts::is_profile_configured()
                                || crate::accounts::resolve_session_isolation(&sw.account_id)
                                    .is_ok()
                        }
                    };
                    if !account_still_enabled {
                        self.agent.stop_unattached(started.adapter, started.session);
                        if let Some(sr) = switch_reply {
                            self.on_agent_command_done(
                                generation,
                                sr.seq,
                                sr.reply,
                                Err(Fault::new(
                                    "account_disabled",
                                    format!(
                                        "Account `{}` was disabled or removed before attachment",
                                        sw.account_id
                                    ),
                                )),
                            );
                        }
                        return;
                    }
                    self.agent.stop_active(Vec::new());
                    self.agent.commit_switch(*sw, switch_binding);
                } else if let Some(acct) = self.agent.account_id.clone() {
                    let account_still_enabled = match &self.agent.accounts_override {
                        Some(reg) => reg.resolve_session(&acct).is_ok(),
                        None => {
                            !crate::accounts::is_profile_configured()
                                || crate::accounts::resolve_session_isolation(&acct).is_ok()
                        }
                    };
                    if !account_still_enabled {
                        self.agent.stop_unattached(started.adapter, started.session);
                        self.set_status(
                            "error",
                            Detail::message(format!("Account `{acct}` is disabled or removed.")),
                        );
                        if judge_boot {
                            self.fail_admitted_prompt(&Fault::new(
                                "account_disabled",
                                "Account disabled during startup",
                            ));
                        }
                        if let Some(sr) = switch_reply {
                            self.on_agent_command_done(
                                generation,
                                sr.seq,
                                sr.reply,
                                Err(Fault::new(
                                    "account_disabled",
                                    format!("Account `{acct}` is disabled or removed."),
                                )),
                            );
                        }
                        return;
                    }
                }
                // R10 P1-1: Take `handoff_history` before clearing so CLI adapters (which return
                // empty `started.history` on a fresh thread) still seed the lane's shared
                // transcript — preserving A's turns across multi-hop switches (A -> B -> C)!
                let handoff_history = std::mem::take(&mut self.agent.handoff_history);
                let pid = started.session.pid();
                let capabilities = started.session.capabilities().clone();
                let backend = started.session.backend();
                if let Some(mut handle) = started.session.resume_handle().cloned() {
                    if let Some(acct) = &self.agent.account_id {
                        handle.set_account_id(acct.clone());
                    }
                    // R16 B3: The session's journal exists from its start (a switch seeds it with the prior conversation):
                    // the pool saves its handle now, so a quit before the first turn reopens this journal, not a new one.
                    self.adopt_session_handle(handle, None);
                }
                // A session reopened with its title (a restart, a wake, a reopened tab) shows it at once.
                if self.agent.title().is_some() {
                    let frame = super::auto_title::title_frame(self.agent.session_title());
                    self.emit_frame(value_frame(&frame), None);
                }
                let session_scope = self
                    .agent
                    .resume_handle
                    .as_ref()
                    .map_or(self.tab.as_str(), |h| h.native_id.as_str())
                    .to_owned();
                let hydrate_messages = if !started.history.is_empty() {
                    started.history
                } else {
                    handoff_history
                        .into_iter()
                        .filter(|m| !m.content.trim().is_empty())
                        .map(|m| {
                            json!({
                                "role": m.role,
                                "content": [{ "type": "text", "text": m.content }],
                            })
                        })
                        .collect()
                };
                self.agent
                    .transcript
                    .hydrate_history(&session_scope, hydrate_messages);
                let _ = self.agent.restore_mail(true);
                let streaming = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let session_id = started.session.id().to_owned();
                let session = Arc::new(tokio::sync::Mutex::new(started.session));
                self.agent.active = Some(ActiveAgent {
                    adapter: started.adapter,
                    session_id,
                    session,
                    pid,
                    capabilities: capabilities.clone(),
                    streaming,
                });
                if let Some(mut events) = started.events {
                    let inbox = self.inbox.clone();
                    tokio::spawn(async move {
                        let input = StreamInput::new(&inbox);
                        input
                            .pump(async {
                                while let Some((turn_gen, event)) = events.recv_tagged().await {
                                    if !input.send(
                                        Msg::AgentEvent {
                                            generation,
                                            turn_gen,
                                            event: Box::new(event),
                                        },
                                        0,
                                    ) {
                                        break;
                                    }
                                }
                            })
                            .await;
                    });
                }
                self.start_stall_ticker();
                self.spawn_counter += 1;
                self.emit(
                    "sidecar.spawned",
                    json!({
                        "spawnId": self.spawn_counter,
                        "wrapped": false,
                        "executionHost": "agent",
                        "pid": pid,
                    }),
                );
                self.emit(
                    "sidecar.agentBackend",
                    json!({
                        "backend": backend,
                        "kind": backend.kind(),
                        "pid": pid,
                        "capabilities": capabilities,
                        "speed": self.agent.speed,
                        "accountId": self.agent.account_id,
                        "model": self.agent.model,
                        "subProvider": self.agent.sub_provider,
                    }),
                );
                self.set_status("ready", Detail::default());
                if let Some(judged) = self.agent.judge.ready.take() {
                    self.agent_judged(judged);
                } else if judge_boot {
                    self.start_next_prompt();
                } else if self.agent.active_turn_in_flight() {
                    // A lazy start sent its initial prompt before the lane had a session to steer.
                    // Reuse promotion's lossless fallback if the transport cannot take it yet.
                    let pending: Vec<_> = self
                        .agent
                        .judge
                        .queue
                        .iter()
                        .take_while(|item| item.steering())
                        .map(|item| (item.seq, item.id()))
                        .collect();
                    for (seq, id) in pending {
                        let _ = self.agent.dispatch_request(
                            &json!({"type":"queue_move","queueId":id,"toLane":"steering"}),
                            &self.tab,
                            &self.cwd,
                            seq,
                            self.generation,
                            now_ms(),
                            self.inbox.clone(),
                            &mut None,
                            true,
                        );
                    }
                    let frames = self.agent.take_outbox();
                    self.emit_agent_frames(&frames);
                }
                // R9 P1-2: Reply `success` to `set_model` ONLY AFTER final attachment has committed!
                if let Some(sr) = switch_reply {
                    self.emit_model_changed();
                    self.on_agent_command_done(
                        generation,
                        sr.seq,
                        sr.reply,
                        Ok(sr.response_payload),
                    );
                }
            }
            Err(mut fault) => {
                if switch_reply.is_none()
                    && self.agent.active.is_none()
                    && !judge_boot
                    && self.retry_worker_start(&mut fault)
                {
                    return;
                }
                // R8/R9 P1-2 & P1-8: Only transition to error if there is NO live session (initial boot).
                // Always deliver the failure to any deferred `set_model` caller!
                if self.agent.active.is_none() {
                    self.set_status("error", Detail::message(fault.message.clone()));
                }
                if judge_boot {
                    self.fail_admitted_prompt(&fault);
                    self.start_next_prompt();
                }
                if let Some(sr) = switch_reply {
                    self.on_agent_command_done(generation, sr.seq, sr.reply, Err(fault));
                }
            }
        }
    }

    fn agent_judged(&mut self, mut done: Box<super::thinking::Judged>) {
        if self.agent.judge.booting
            && self.is_live(done.generation)
            && self.agent.judge.epoch == done.epoch
        {
            self.agent.judge.ready = Some(done);
            return;
        }
        if !self.is_live(done.generation) || !self.agent.finish_judge(&done) {
            self.on_agent_command_done(
                done.generation,
                done.seq,
                done.reply.take(),
                Err(Fault::new("superseded", "Turn was superseded")),
            );
        } else {
            self.dispatch_held_turn(done.request, done.seq, done.reply);
        }
    }

    fn fail_admitted_prompt(&mut self, fault: &Fault) {
        if let Some((turn_gen, turn_id)) = self.agent.judge.admitted.clone() {
            self.agent.judge.cancel();
            self.on_agent_event(
                self.generation,
                Some(turn_gen),
                AgentEvent::Error {
                    code: fault.code.to_string(),
                    message: fault.message.clone(),
                    retryable: false,
                },
            );
            self.on_agent_event(
                self.generation,
                Some(turn_gen),
                AgentEvent::TurnFinished {
                    turn_id: Some(turn_id),
                    reason: crate::agent::TurnFinishReason::Error,
                    resume_handle: None,
                },
            );
        }
    }

    fn dispatch_held_turn(&mut self, request: Value, seq: u64, mut reply: Option<StockReply>) {
        if reply.as_ref().is_some_and(StockReply::is_closed) {
            self.on_agent_command_done(
                self.generation,
                seq,
                reply,
                Err(Fault::new("cancelled", "Request was cancelled")),
            );
            return;
        }
        let result = self.agent.dispatch_request(
            &request,
            &self.tab,
            &self.cwd,
            seq,
            self.generation,
            now_ms(),
            self.inbox.clone(),
            &mut reply,
            false,
        );
        let frames = self.agent.take_outbox();
        self.emit_agent_frames(&frames);
        match result {
            Ok(DispatchOutcome::Deferred) => {}
            Ok(DispatchOutcome::Immediate(value)) => {
                self.on_agent_command_done(self.generation, seq, reply, Ok(value))
            }
            Err(fault) if reply.is_none() && self.agent.judge.admitted.is_some() => {
                self.fail_admitted_prompt(&fault)
            }
            Err(fault) => self.on_agent_command_done(self.generation, seq, reply, Err(fault)),
        }
    }

    fn on_agent_command_done(
        &mut self,
        generation: u64,
        seq: u64,
        reply: Option<StockReply>,
        result: Result<Value, Fault>,
    ) {
        if !self.is_live(generation) {
            if let Some(reply) = reply {
                let _ = reply.send(Err(disconnected()));
            }
            return;
        }
        let mut result = result;
        if self.agent.settle_promotion(seq, &mut result) {
            let frames = self.agent.take_outbox();
            self.emit_agent_frames(&frames);
        }
        match result {
            Ok(response) => {
                if let Some(reply) = reply {
                    self.answer_event(seq, Some(response.to_string().into_bytes()));
                    let _ = reply.send(Ok(()));
                }
            }
            Err(fault) => {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(fault));
                }
            }
        }
    }

    /// `new_session` (⌘N) on a tab of another backend: the backend starts again on a fresh conversation in the tab's own
    /// folder (`AgentBackend::begin_new_session`), and main hydrates the empty tab from the answer, as after omp's.
    fn agent_new_session(&mut self, seq: u64, request: &Value, reply: StockReply) {
        let old_session = self.suggest_session();
        if let Err(fault) = self
            .agent
            .begin_new_session_with_scratch(self.scratch_can_close())
        {
            let _ = reply.send(Err(fault));
            return;
        }
        // Nothing the old conversation was suggested for stays, in memory or on disk.
        self.cancel_rewrite();
        self.suggest_start_over(&old_session);
        self.set_tab_session(None, true);
        // The old conversation's handle goes from main and the pool too, before anything starts: a backend whose new
        // conversation has no handle until its first prompt (Antigravity) would otherwise reopen the old one after a
        // restart.
        self.emit("sidecar.resumeHandle", json!({ "resumeHandle": null }));
        // And its title: the new conversation is untitled until its first turn names it.
        self.emit_frame(value_frame(&super::auto_title::title_frame(None)), None);
        self.start_agent_backend();
        let id = request["id"]
            .as_str()
            .map_or_else(|| format!("gui-{seq}"), str::to_owned);
        let response = json!({
            "id": id,
            "type": "response",
            "command": "new_session",
            "success": true,
            "data": { "cancelled": false },
        });
        self.answer_event(seq, Some(response.to_string().into_bytes()));
        let _ = reply.send(Ok(()));
    }

    #[allow(clippy::too_many_arguments)]
    fn on_agent_approval_mode_done(
        &mut self,
        generation: u64,
        seq: u64,
        reply: Option<StockReply>,
        next_mode: crate::agent::ApprovalMode,
        canonical: String,
        drop_active_on_error: bool,
        result: Result<Value, Fault>,
    ) {
        if !self.is_live(generation) {
            if let Some(reply) = reply {
                let _ = reply.send(Err(disconnected()));
            }
            return;
        }
        match result {
            Ok(response) => {
                let frames = self.agent.commit_approval_setting(next_mode, &canonical);
                self.emit_agent_frames(&frames);
                if let Some(reply) = reply {
                    self.answer_event(seq, Some(response.to_string().into_bytes()));
                    let _ = reply.send(Ok(()));
                }
            }
            Err(fault) => {
                if drop_active_on_error {
                    let withdrawn = self.agent.withdraw_approvals();
                    self.emit_agent_frames(&withdrawn);
                    let cards_withdrawn = self.agent.withdraw_control_cards();
                    self.emit_agent_frames(&cards_withdrawn);
                    self.agent.revoke_start();
                    self.agent.active = None;
                }
                if let Some(reply) = reply {
                    let _ = reply.send(Err(fault));
                }
            }
        }
    }

    /// Stops the tab's non-OMP session; the approval cards it still held close.
    fn stop_agent(&mut self) {
        self.cancel_rewrite();
        let withdrawn = self.agent.stop();
        self.emit_agent_frames(&withdrawn);
    }

    fn emit_model_changed(&mut self) {
        self.emit_frame(value_frame(&json!({"type": "model_changed"})), None);
    }

    fn emit_agent_frames(&mut self, frames: &[Value]) {
        for frame in frames {
            self.emit_frame(value_frame(frame), None);
        }
    }

    fn on_agent_event(&mut self, generation: u64, turn_gen: Option<u64>, mut event: AgentEvent) {
        if !self.is_live(generation) {
            return;
        }
        let Some(event_gen) = self.agent.accept_event(turn_gen, &event) else {
            self.drop_superseded_event(&event);
            return;
        };
        if matches!(event, AgentEvent::TurnStarted { .. }) {
            self.cancel_rewrite();
        }
        if let AgentEvent::Usage { usage } = &mut event
            && usage.model.is_none()
        {
            usage.model = self.agent.usage_model().map(str::to_owned);
        }
        self.agent.stall.observe(&event, event_gen, now_ms());
        if self.agent.is_compact_turn(event_gen) {
            self.on_compact_event(generation, event);
            return;
        }
        self.agent.settle_turn(&event);
        if let Some(active) = &self.agent.active {
            match &event {
                AgentEvent::TurnStarted { resume_handle, .. } => {
                    active
                        .streaming
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    if let Some(handle) = resume_handle.as_deref().cloned() {
                        self.adopt_session_handle(handle, Some(event_gen));
                    }
                }
                AgentEvent::TurnFinished {
                    reason,
                    resume_handle,
                    ..
                } => {
                    active
                        .streaming
                        .store(false, std::sync::atomic::Ordering::Relaxed);
                    if *reason == crate::agent::TurnFinishReason::Completed {
                        crate::usage::note_account_turn_succeeded(self.agent.account_id.as_deref());
                    }
                    if let Some(handle) = resume_handle.as_deref().cloned() {
                        self.adopt_session_handle(handle, None);
                    }
                }
                _ => {}
            }
        }
        // A delivered worker contract rewrote a handle no event brought: the pool saves it.
        if let Some(handle) = self.agent.take_changed_handle() {
            self.emit("sidecar.resumeHandle", json!({ "resumeHandle": handle }));
        }
        let session_id = self
            .agent
            .resume_handle
            .as_ref()
            .map_or(self.tab.as_str(), |h| h.native_id.as_str())
            .to_owned();
        // The generation checked above, never the current one re-read: a `steer` run as a new turn may have advanced
        // it since, and this event is then the replaced turn's.
        let Some(translated) = self
            .agent
            .translate_event(&event, event_gen, &session_id, now_ms())
        else {
            self.drop_superseded_event(&event);
            return;
        };
        let turn_began = matches!(
            event,
            AgentEvent::TurnStarted { .. } | AgentEvent::TurnFinished { .. }
        );
        self.emit_agent_frames(&translated);
        self.suggest_on_event(&event);
        self.emit(
            "sidecar.agentEvent",
            json!({
                "backend": self.agent.backend,
                "event": event,
            }),
        );
        // An untitled session is named once its first turn started (or, when the backend reports no start, ended),
        // off the lane: the stream never waits for it.
        if turn_began {
            self.start_agent_title(None);
        }
        if matches!(event, AgentEvent::TurnFinished { .. }) {
            self.agent.judge.admitted = None;
            self.start_next_prompt();
        }
    }

    /// An event of a compaction the person asked for (`agent_lane/compact.rs`): no part of the conversation.
    fn on_compact_event(&mut self, generation: u64, event: AgentEvent) {
        if let AgentEvent::TurnStarted { resume_handle, .. }
        | AgentEvent::TurnFinished { resume_handle, .. } = &event
            && let Some(handle) = resume_handle.as_deref().cloned()
        {
            self.adopt_session_handle(handle, None);
        }
        let (frames, done) = self.agent.on_compact_event(&event, now_ms());
        self.emit_agent_frames(&frames);
        if matches!(event, AgentEvent::Usage { .. }) {
            // The summary's call is billed to the chat like any other.
            self.emit(
                "sidecar.agentEvent",
                json!({ "backend": self.agent.backend, "event": event }),
            );
        }
        if let Some(done) = done {
            self.on_agent_command_done(generation, done.seq, done.reply, done.result);
            self.start_next_prompt();
        }
    }

    /// One tick per lane, for as long as the lane takes messages.
    fn start_stall_ticker(&mut self) {
        if self.stall_ticker {
            return;
        }
        self.stall_ticker = true;
        let inbox = self.inbox.clone();
        tokio::spawn(async move {
            let every = super::agent_lane::stall::CHECK_EVERY;
            let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticks.tick().await;
                if inbox.send(Msg::AgentStallCheck).is_err() {
                    break;
                }
            }
        });
    }

    /// The stall watchdog's check of the running turn: a turn whose backend task is gone, or that stays silent too
    /// long, ends here instead of running forever (`agent_lane/stall.rs`).
    fn on_agent_stall_check(&mut self) {
        use super::agent_lane::stall;
        let Some(active) = &self.agent.active else {
            return;
        };
        let liveness = active.adapter.turn_liveness(&active.session_id);
        let (turn_gen, in_flight, turn_id) = self.agent.turn_flight();
        let waiting = self.agent.waits_on_person();
        let step = self
            .agent
            .stall
            .check(now_ms(), turn_gen, in_flight, waiting, liveness);
        let backend = crate::agent::backend_display_name(self.agent.backend);
        let Some(verdict) = stall::verdict(step, backend, turn_id) else {
            return;
        };
        eprintln!("[lane {}] turn {turn_gen}: {}", self.tab, verdict.log);
        if verdict.interrupt {
            let (adapter, session) = (active.adapter.clone(), active.session.clone());
            tokio::spawn(async move {
                if let Ok(guard) =
                    tokio::time::timeout(Duration::from_secs(10), session.lock()).await
                {
                    let _ = adapter.interrupt(&guard).await;
                }
            });
        }
        let generation = self.generation;
        for event in verdict.events {
            self.on_agent_event(generation, Some(turn_gen), event);
        }
    }

    fn start_next_prompt(&mut self) {
        if self.agent.judge.booting || self.agent.active_turn_in_flight() {
            return;
        }
        // A steer racing startup resumes the interrupted request before other
        // sessions' messages. Those still precede explicit after-turn follow-ups.
        if !self
            .agent
            .judge
            .queue
            .front()
            .is_some_and(|item| item.steering())
            && let Some(asides) = self.agent.asides.take_prompt()
        {
            match self.agent.dispatch_request(
                &asides,
                &self.tab,
                &self.cwd,
                0,
                self.generation,
                now_ms(),
                self.inbox.clone(),
                &mut None,
                true,
            ) {
                Ok(_) => return,
                Err(fault) => {
                    let notice = json!({"type":"notice","level":"error","code":fault.code,"message":fault.message});
                    self.emit_frame(value_frame(&notice), None);
                }
            }
        }
        while let Some(item) = self.agent.next_queued(&self.tab, now_ms()) {
            if item.queued_at.is_some() {
                self.agent.queue_changed();
                let frames = self.agent.take_outbox();
                self.emit_agent_frames(&frames);
            }
            // A queued steer has already been admitted. Resolve it at dispatch too.
            let judge = !item.steering();
            let (seq, next) = (item.seq, item.request);
            let dispatched = self.agent.dispatch_request(
                &next,
                &self.tab,
                &self.cwd,
                seq,
                self.generation,
                now_ms(),
                self.inbox.clone(),
                &mut None,
                judge,
            );
            let frames = self.agent.take_outbox();
            self.emit_agent_frames(&frames);
            match dispatched {
                Ok(_) => break,
                Err(fault) => {
                    let notice = json!({"type":"notice","level":"error","code":fault.code,"message":fault.message});
                    self.emit_frame(value_frame(&notice), None);
                }
            }
        }
    }

    /// Starts the title request due for this tab's session (`AgentBackend::title_job`). `answer` is a ✨ request,
    /// answered when the request ends, or at once when none can start.
    fn start_agent_title(&mut self, mut answer: Option<TitleAnswer>) {
        let home =
            crate::agentctl::runtime::native_bot_home(&self.cwd, self.agent.resume_handle.as_ref());
        let Some(job) = (!home)
            .then(|| self.agent.title_job(answer.is_some()))
            .flatten()
        else {
            if let Some(answer) = answer {
                self.answer_title(answer, Err("none"));
            }
            return;
        };
        let inbox = self.inbox.clone();
        tokio::spawn(async move {
            let (epoch, force, cancel) = (job.epoch, job.force, job.cancel.clone());
            let run = job.run();
            tokio::pin!(run);
            // A ✨ caller that gave up (its own deadline, a closed window) calls the request off: it stops its model
            // and applies nothing, so no title changes after the caller was told it failed.
            let title = match answer.as_mut() {
                Some((_, _, reply)) => tokio::select! {
                    title = &mut run => title,
                    () = reply.closed() => {
                        cancel.cancel();
                        run.await
                    }
                },
                None => run.await,
            };
            let _ = inbox.send(Msg::AgentTitle {
                epoch,
                force,
                title,
                answer,
            });
        });
    }

    fn on_agent_title(
        &mut self,
        epoch: u64,
        force: bool,
        title: Option<String>,
        answer: Option<TitleAnswer>,
    ) {
        if crate::agentctl::runtime::native_bot_home(&self.cwd, self.agent.resume_handle.as_ref()) {
            self.agent.cancel_title();
        }
        let outcome = self.agent.finish_title(epoch, force, title);
        if outcome.is_ok() {
            self.agent_title_named();
        }
        if let Some(answer) = answer {
            self.answer_title(answer, outcome);
        }
    }

    /// The bridge's `regenerate_title` answer (`TitleRegenerateResult`): the saved title, or why there is none.
    fn answer_title(&mut self, (seq, id, reply): TitleAnswer, outcome: Result<String, &str>) {
        let data = match outcome {
            Ok(title) => json!({ "title": title }),
            Err(reason) => json!({ "title": null, "reason": reason }),
        };
        let response = json!({
            "id": id,
            "type": "response",
            "command": "regenerate_session_title",
            "success": true,
            "data": data,
        });
        self.answer_event(seq, Some(response.to_string().into_bytes()));
        let _ = reply.send(Ok(()));
    }

    /// The tab's session got its title (or lost it): the pool saves the handle that carries it first, then every
    /// window, the pool and a paired computer learn the title, so no window ever holds the new title beside the old
    /// handle (a tab closed then would reopen under its old title).
    fn agent_title_named(&mut self) {
        if let Some(handle) = self.agent.take_changed_handle() {
            self.emit("sidecar.resumeHandle", json!({ "resumeHandle": handle }));
        }
        let frame = super::auto_title::title_frame(self.agent.session_title());
        self.emit_frame(value_frame(&frame), None);
    }

    /// A superseded turn's request is never shown, so nobody can approve it. A conversation it moved the chat off
    /// stays moved (agy continued it in a new one, [`crate::agent::ResumeHandle::CONTINUES_KEY`]): the chat and its
    /// places follow its handle, or they would stay on a conversation whose journal goes.
    fn drop_superseded_event(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::ApprovalRequested { request_id, .. } => {
                self.agent.decline_unshown(request_id);
            }
            AgentEvent::TurnStarted {
                resume_handle: Some(handle),
                ..
            }
            | AgentEvent::TurnFinished {
                resume_handle: Some(handle),
                ..
            } if self
                .agent
                .resume_handle
                .as_ref()
                .is_some_and(|old| handle.continued().contains(&old.native_id.as_str())) =>
            {
                self.adopt_session_handle((**handle).clone(), None);
            }
            _ => {}
        }
    }

    fn on_agent_hibernated(
        &mut self,
        generation: u64,
        result: Result<HibernatedAgent, Fault>,
        reply: Option<oneshot::Sender<Result<(), Fault>>>,
    ) {
        if !self.is_live(generation) {
            if let Some(reply) = reply {
                let _ = reply.send(Err(disconnected()));
            }
            return;
        }
        match result {
            Ok(hibernated) => {
                self.agent.active = None;
                if let Some(handle) = hibernated.handle {
                    self.adopt_session_handle(handle, None);
                }
                self.set_status("asleep", Detail::default());
                if let Some(reply) = reply {
                    let _ = reply.send(Ok(()));
                }
            }
            Err(fault) => {
                // Never convert a checkpoint failure into an `asleep` success state: propagate the
                // checkpoint error while keeping the active session and its handle intact.
                let event = AgentEvent::Error {
                    code: fault.code.clone().into_owned(),
                    message: fault.message.clone(),
                    retryable: false,
                };
                self.on_agent_event(generation, None, event);
                if let Some(reply) = reply {
                    let _ = reply.send(Err(fault));
                }
            }
        }
    }

    fn wsl_prepared(&mut self, result: Result<Option<Box<wsl_lane::Prepared>>, Reason>) {
        let bound = self.on_reserved_session();
        self.wsl_fresh = false;
        match result {
            Ok(Some(p)) => {
                // Re-verify account status & isolation right before starting the WSL guest process
                // (defense-in-depth in case the account was disabled, removed, or switched while
                // WSL prepare was in flight).
                match self.resolve_omp_account_isolation() {
                    Ok(Some(iso)) if !iso.is_empty() => {
                        if bound {
                            self.set_status(
                                "error",
                                Detail::message(
                                    "Isolated OMP accounts cannot run inside a shared WSL guest profile.",
                                ),
                            );
                        } else {
                            self.start_direct();
                        }
                        return;
                    }
                    Err(detail) => {
                        self.set_status("error", detail);
                        return;
                    }
                    Ok(_) => {}
                }
                let Ok((active, reference, cwd)) = p.start(self.generation, self.inbox.clone())
                else {
                    self.set_status(
                        "error",
                        Detail::message("The WSL session could not be reserved.".to_owned()),
                    );
                    return;
                };
                self.wsl_exit = Some(active.confirmed.clone());
                self.wsl_active = Some(active);
                self.cwd = cwd;
                self.set_tab_session(Some(reference), false);
            }
            Ok(None) if !bound => self.start_direct(),
            Err(reason) if !bound => self.wsl_fallback(reason),
            _ => self.set_status(
                "error",
                Detail::message("The assigned WSL session is unavailable.".to_owned()),
            ),
        }
    }

    fn wsl_fallback(&mut self, reason: Reason) {
        self.emit("sidecar.wslFallback", json!({"reason":reason.wire()}));
        self.start_direct();
    }

    fn wsl_notice(&mut self, notice: Notice) {
        match notice {
            Notice::Ready(state) => {
                self.spawn_counter += 1;
                self.emit(
                    "sidecar.spawned",
                    json!({"spawnId":self.spawn_counter,"wrapped":false,"executionHost":"wsl"}),
                );
                self.observe_guest_state(&state);
                self.emit("sidecar.bridgeState", json!({"connected":true}));
                self.finish_ready(None);
            }
            Notice::Frame(frame) => self.emit_frame(value_frame(&frame), None),
            Notice::Commands(update) => self.handoff.observe_commands(&update),
            Notice::Answer(seq, value, reply) => {
                if value["command"] == "get_state" {
                    self.observe_guest_state(&value);
                }
                // R16 B7 (WSL): A snapshot while the handoff is pending is A, then the guest's own turns.
                let text = value.to_string();
                let text =
                    if value["command"] == "get_messages" && !self.handoff.pending().is_empty() {
                        handoff::merge_snapshot(self.handoff.pending(), &text).unwrap_or(text)
                    } else {
                        text
                    };
                self.answer_event(seq, Some(text.into_bytes()));
                let _ = reply.send(Ok(()));
            }
            Notice::Closed { reason, fallback } => {
                self.wsl_active = None;
                if fallback {
                    self.set_tab_session(None, true);
                    self.wsl_fallback(reason);
                } else {
                    self.emit("sidecar.bridgeState", json!({"connected":false}));
                    self.set_status(
                        "error",
                        Detail::message(
                            "The assigned WSL session stopped or could not be verified.".to_owned(),
                        ),
                    );
                }
            }
        }
    }

    fn observe_guest_state(&mut self, state: &Value) {
        let command = CommandInfo {
            ty: "get_state".into(),
            name: None,
            session_path: None,
            session_dir: None,
        };
        let _ = self.observe(&command, &state.to_string(), true);
    }

    /// A native answer always goes to the original inbox. Even if a probe finishes after
    /// restart, the ordinary ask id and generation fences discard its result.
    fn answer_desktop(&self, answer: impl Future<Output = Msg> + Send + 'static) {
        let inbox = self.inbox.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = inbox.closed() => {}
                message = answer => { let _ = inbox.send(message); }
            }
        });
    }

    fn start_direct(&mut self) {
        if self.refuse_reserved_start() {
            #[cfg(any(test, feature = "test-support"))]
            {
                self.guest_probe = None;
            }
            return;
        }
        self.set_status("starting", Detail::default());
        let seq = self.start_seq;
        self.read_spawn_base(seq);
        let ask = self.ask(Ask::Resolve { seq });
        if let Some(host) = self.desktop.clone() {
            let session = self.session_path.clone();
            self.answer_desktop(async move {
                let (outcome, message) = match host.resolve(session).await {
                    Ok(true) => ("ok", None),
                    Ok(false) => ("owned", None),
                    Err(error) => ("waiting", Some(error.message)),
                };
                Msg::Resolved {
                    ask,
                    outcome: outcome.into(),
                    message,
                }
            });
            return;
        }
        self.emit(
            "sidecar.resolve",
            json!({ "ask": ask, "sessionPath": self.session_path }),
        );
    }

    /// Reads the spawn environment start `seq`'s omps run over beside main's resolve (was main's `shellEnv` input, the
    /// core's `tools.spawnEnvOver {includeProxy}` asked back over the wire): every start reads it again, so a changed
    /// rc file reaches the next Restart. A read past [`START_INPUT`] goes on with the core's own variables, as main went
    /// on with its own.
    fn read_spawn_base(&mut self, seq: u64) {
        self.base_wait = None;
        let inbox = self.inbox.clone();
        tokio::spawn(async move {
            let env = tokio::time::timeout(START_INPUT, momo_base::run::shell_spawn_env_base())
                .await
                .unwrap_or_else(|_| {
                    eprintln!(
                        "[sidecar] the spawn environment was not read within {} s",
                        START_INPUT.as_secs()
                    );
                    momo_base::run::without_selectors(std::env::vars().collect())
                });
            let _ = inbox.send(Msg::SpawnBase { seq, env });
        });
    }

    fn on_spawn_base(&mut self, seq: u64, env: BTreeMap<String, String>) {
        if seq != self.start_seq {
            return;
        }
        self.spawn_base = Some((seq, Arc::new(env)));
        if self.base_wait.take() == Some(seq) && !self.disposed {
            self.runtime_known = true;
            self.spawn();
        }
    }

    fn on_resolved(&mut self, ask: u64, outcome: &str, message: Option<String>) {
        let Some(Ask::Resolve { seq }) = self.answered(ask) else {
            return;
        };
        if self.disposed || seq != self.start_seq {
            return;
        }
        if matches!(outcome, "waiting" | "owned") {
            self.revoke_bot();
        }
        match outcome {
            "owned" => {
                let message = message.unwrap_or_else(|| OWNED_TEXT.to_owned());
                self.set_status(
                    "error",
                    Detail {
                        message: Some(message),
                        session_held: true,
                        ..Detail::default()
                    },
                );
                self.when_session_let_go(seq);
            }
            // No usable omp: nothing ran, nothing failed. Machine setup installs it and main starts this tab then.
            "waiting" => self.set_status("waiting", Detail::message(message.unwrap_or_default())),
            _ if !matches!(&self.spawn_base, Some((at, _)) if *at == seq) => {
                self.base_wait = Some(seq);
            }
            _ => {
                self.runtime_known = true;
                self.spawn();
            }
        }
    }

    /// A tab left `error` because another omp keeps its session starts by itself once that omp lets go (it may close
    /// minutes later: a terminal, or a last launch still finishing a long tool), so the person never has to notice and
    /// press Restart. Each round is another `sessionFree` wait; a Restart, a new start or dispose ends it.
    fn when_session_let_go(&mut self, seq: u64) {
        let Some(path) = self.session_path.clone() else {
            return;
        };
        let ask = self.ask(Ask::SessionWait { seq });
        if let Some(host) = self.desktop.clone() {
            self.answer_desktop(async move {
                Msg::SessionFreed {
                    ask,
                    free: host.free(path).await,
                }
            });
            return;
        }
        self.emit(
            "sidecar.sessionWait",
            json!({ "ask": ask, "sessionPath": path }),
        );
    }

    fn on_session_freed(&mut self, ask: u64, free: bool) {
        let Some(Ask::SessionWait { seq }) = self.answered(ask) else {
            return;
        };
        if self.disposed || seq != self.start_seq || self.status != "error" {
            return;
        }
        if free {
            self.start();
        } else {
            self.when_session_let_go(seq);
        }
    }

    /// Starts the next omp of this tab once every omp it stopped has exited (a replacement never overlaps its
    /// predecessor on the session) and the app's start queue gave it a place. Meanwhile a `starting` tab reads `queued`:
    /// waiting its turn, never a deadline (a paired device mirrors it instead of timing the start out).
    // formal/tab-session `Spawn`: the launch is built from `session_open(path, is_new)` (see `launch`, `start_process`).
    fn spawn(&mut self) {
        // One live child per lane. `running` is only ever set by `start_process`, so anything still attached means a
        // previous spawn was never retired: stop it through the normal teardown instead of letting it run parser-less.
        if self.running.is_some() {
            let superseded = self.cleanup();
            if let Some(superseded) = superseded {
                self.stop_proc(&superseded.proc, Duration::ZERO);
            }
        }
        if !self.runtime_known {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        self.prune_exiting();
        if !self.exiting.is_empty() {
            self.queue_waits(generation);
        }
        let exits: Vec<_> = self
            .exiting
            .iter()
            .map(|stopping| stopping.done.clone())
            .collect();
        let inbox = self.inbox.clone();
        let bypass = self.tuning.starts_at_once == Some(0);
        tokio::spawn(async move {
            wait_all(exits).await;
            let slot = if bypass {
                None
            } else {
                let waits = inbox.clone();
                Some(
                    queue()
                        .acquire(move || {
                            let _ = waits.send(Msg::QueueWaits { generation });
                        })
                        .await,
                )
            };
            let _ = inbox.send(Msg::SlotGranted { generation, slot });
        });
    }

    fn queue_waits(&mut self, generation: u64) {
        if self.is_live(generation) && self.status == "starting" && !self.detail.queued {
            self.set_status(
                "starting",
                Detail {
                    queued: true,
                    ..Detail::default()
                },
            );
        }
    }

    fn on_slot(&mut self, generation: u64, slot: Option<Slot>) {
        if !self.is_live(generation) {
            if let Some(slot) = slot {
                slot.release();
            }
            return;
        }
        self.release_slot = slot;
        if self.detail.queued {
            self.set_status("starting", Detail::default());
        }
        self.launch(generation);
    }

    /// Keep the session and model for this generation while main reads the machine-specific launch inputs.
    fn launch(&mut self, generation: u64) {
        if self.refuse_reserved_start() {
            self.release_slot = None;
            return;
        }
        self.last_stderr.clear();
        self.slow_log.clear();
        self.spawned_at_ms = now_ms();
        self.booted = false;
        self.set_session(None);
        let open = session_open(self.session_path.as_deref(), self.is_new, file_exists);
        if self.bot_launch.is_some()
            && !matches!(
                (&open, &self.session_path),
                (Open::New, None) | (Open::Session(_), Some(_))
            )
        {
            self.revoke_bot();
        }
        let bridge_address = match self.bridge_enabled.then(new_address).transpose() {
            Ok(address) => address,
            Err(error) => {
                self.release_slot = None;
                self.set_status(
                    "error",
                    Detail::message(format!("Momo bridge socket: {error}")),
                );
                return;
            }
        };
        let model = self
            .no_model_boot
            .clone()
            .or_else(|| {
                self.boot_model_fallback
                    .as_ref()
                    .map(|_| DEFAULT_MODEL_SELECTOR.to_owned())
            })
            .or_else(|| {
                omp_model_selector(
                    self.agent.model.as_deref(),
                    self.agent.sub_provider.as_deref(),
                )
            });
        let no_title = self
            .spawn_base
            .as_ref()
            .and_then(|(_, base)| super::launch::shell_no_title(base))
            .map(str::to_owned);
        let event = self.desktop.is_none().then(||json!({
            "open": open, "model": model, "bridgeAddress": bridge_address, "shellNoTitle": no_title,
        }));
        let ask = self.ask(Ask::Launch {
            generation,
            bridge_address: bridge_address.clone(),
            open,
            model,
        });
        if let Some(host) = self.desktop.clone() {
            let cwd = self.cwd.clone();
            let account = self.agent.account_id.clone();
            self.answer_desktop(async move {
                match host.launch(cwd, bridge_address, account, no_title).await {
                    Ok((start, tools)) => Msg::Launched {
                        ask,
                        start: Some(start),
                        host_tools: Some(tools),
                        error: None,
                    },
                    Err(error) => Msg::Launched {
                        ask,
                        start: None,
                        host_tools: None,
                        error: Some(error.message),
                    },
                }
            });
        } else if let Some(mut event) = event {
            event["ask"] = json!(ask);
            self.emit("sidecar.launch", event);
        }
    }

    fn assignment(&self) -> Option<(String, u64)> {
        let file = self.items_file.as_deref()?;
        let tab = self.item_worker_tab.as_deref();
        let session = self.session_path.as_deref();
        match self.item_worker_peer.as_deref() {
            Some(peer) => {
                crate::agentctl::service::paired_item::assignment(file.as_ref(), peer, tab, session)
            }
            None => crate::agentctl::service::launch_assignment(file.as_ref(), tab, session),
        }
    }

    fn on_launched(
        &mut self,
        ask: u64,
        start: Option<LaunchInputs>,
        host_tools: Option<Value>,
        error: Option<String>,
    ) {
        let Some(Ask::Launch {
            open,
            model,
            generation,
            bridge_address,
        }) = self.answered(ask)
        else {
            return;
        };
        if !self.is_live(generation) {
            return;
        }
        match (start, error) {
            (Some(inputs), None) => {
                let base = match &self.spawn_base {
                    Some((_, base)) => Arc::clone(base),
                    None => Arc::new(momo_base::run::without_selectors(
                        std::env::vars().collect(),
                    )),
                };
                let mut start = inputs.start(&open, model, &base);
                crate::agentctl::resources::limit_build_jobs_with_cli(
                    &mut start.env,
                    self.agent
                        .control_env
                        .get("MOMO_CLI_COMMAND")
                        .map(String::as_str),
                );
                crate::agent::backends::detect::worktree_cargo_env(
                    std::path::Path::new(&start.cwd),
                    &mut start.env,
                );
                let scratch = crate::agent::worker_scratch::ENV;
                if let Some(path) = self.agent.control_env.get(scratch) {
                    start.env.insert(scratch.into(), path.clone());
                }
                start.env.remove("MOMO_ITEM_WORK");
                let mut proof = None;
                let assignment = self.assignment();
                if self.item_worker_peer.is_some() && assignment.is_none() {
                    self.release_slot = None;
                    self.set_status(
                        "error",
                        Detail::message("The managed worker receipt is unavailable."),
                    );
                    return;
                }
                if let Some((item, generation)) = assignment {
                    let mut random = [0u8; 32];
                    if crate::sys::random(&mut random).is_ok() {
                        let secret = crate::hex(&random);
                        let core = crate::hex(&Sha256::digest(secret.as_bytes()));
                        start.env.insert(
                            "MOMO_ITEM_WORK".into(),
                            json!({"item":item,"generation":generation,"core":core}).to_string(),
                        );
                        proof = Some(secret);
                    } else if self.item_worker_peer.is_some() {
                        self.release_slot = None;
                        self.set_status(
                            "error",
                            Detail::message("Could not authenticate the managed worker."),
                        );
                        return;
                    } else {
                        start.env.insert("MOMO_ITEM_WORK".into(), "invalid".into());
                    }
                }
                // Apply isolated OMP account environment (PI_CODING_AGENT_DIR / OMP_AGENT_DIR)
                // and scrub ambient host auth env vars so isolated OMP accounts never leak host auth.
                // Fail closed both before and after profile init: never launch unbound host OMP or
                // accept an unregistered/disabled account_id.
                if self.agent.is_omp() {
                    match self.resolve_omp_account_isolation() {
                        Ok(Some(iso_env)) => {
                            let isolated_dir = iso_env
                                .get("PI_CODING_AGENT_DIR")
                                .or_else(|| iso_env.get("OMP_AGENT_DIR"))
                                .cloned();
                            if let Some(dir) = isolated_dir {
                                crate::agent::backends::detect::scrub_ambient_auth_map(
                                    &mut start.env,
                                );
                                for (k, v) in iso_env {
                                    start.env.insert(k, v);
                                }
                                self.host_tools = host_tools;
                                let inbox = self.inbox.clone();
                                tokio::spawn(async move {
                                    use crate::accounts::omp_policy;
                                    let mut args = omp_policy::GET.map(String::from).to_vec();
                                    args.extend(omp_policy::config_args(&start.args, start.shell));
                                    let probe = process::omp_command(
                                        &start.bin,
                                        &args,
                                        start.shell,
                                        &start.cwd,
                                        &start.env,
                                    );
                                    let result =
                                        omp_policy::overlay(std::path::Path::new(&dir), probe)
                                            .await;
                                    let _ = inbox.send(Msg::OmpPolicyReady {
                                        generation,
                                        start,
                                        bridge_address,
                                        proof,
                                        result,
                                    });
                                });
                                return;
                            }
                        }
                        Ok(None) => {}
                        Err(detail) => {
                            self.release_slot = None;
                            self.set_status("error", detail);
                            return;
                        }
                    }
                }
                start
                    .env
                    .retain(|k, _| !crate::control::session::is_proof(k));
                self.host_tools = host_tools;
                self.start_process(generation, &mut start, bridge_address, proof, None)
            }
            (_, error) => {
                // spawn() throws synchronously (EBADF/ENOENT) — surface it as a sidecar failure + retry, never an
                // uncaught main-process exception.
                self.release_slot = None;
                let reason = error.unwrap_or_else(|| "The launch gave no way to start omp".into());
                self.attempt_restart(&reason);
            }
        }
    }

    fn check_item_tool(&self, frame: &Decoded) {
        #[derive(serde::Deserialize)]
        struct Check {
            request: String,
            #[serde(flatten)]
            work: crate::agentctl::service::paired_item::Check,
        }
        let Some(run) = self
            .running
            .as_ref()
            .filter(|run| run.item_bridge_proof.is_some())
        else {
            return;
        };
        let Ok(check) = serde_json::from_slice::<Check>(&frame.raw) else {
            return;
        };
        if check.request.len() != 36 || check.work.item.len() > 200 {
            return;
        }
        let Some(pid) = run
            .proc
            .pid
            .filter(|_| self.held_session().as_ref() == Some(&check.work.session))
        else {
            return;
        };
        let peer = self.item_worker_peer.as_ref().map(|peer| {
            (
                peer.clone(),
                self.items_file.clone(),
                self.item_worker_tab.clone(),
            )
        });
        let bridge = run.bridge.clone();
        tokio::spawn(async move {
            let granted = match peer {
                Some((peer, Some(file), Some(tab))) => tokio::time::timeout(
                    Duration::from_millis(1500),
                    crate::agentctl::service::paired_item::permitted(
                        file.as_ref(),
                        &peer,
                        &tab,
                        pid,
                        &check.work,
                    ),
                )
                .await
                .unwrap_or(false),
                Some(_) => false,
                None => crate::agentctl::service::permits_item_tool(pid, &check.work),
            };
            let params = serde_json::value::to_raw_value(&json!({
                "request":check.request,
                "validMs":if granted { 2_000 } else { 0 },
                "mailKey":check.work.mail.filter(|_| granted).map(|mail| mail.key)
            }))
            .ok();
            let _ = bridge
                .request("item_work.verdict", params, Some(Duration::from_secs(2)))
                .await;
        });
    }

    fn start_process(
        &mut self,
        generation: u64,
        start: &mut Start,
        bridge_address: Option<String>,
        item_bridge_proof: Option<String>,
        policy: Option<tempfile::NamedTempFile>,
    ) {
        let bot = self.bot_launch.take().filter(|_| start.cwd == self.cwd);
        // Main assembles argv. Keep an opaque reference out even if its launch flags name a second session.
        for arg in &start.args {
            let value = arg.trim_matches('"');
            let value = value
                .strip_prefix("--session=")
                .unwrap_or(value)
                .trim_matches('"');
            if let Some(fault) = guest_state::refusal(value) {
                self.release_slot = None;
                self.set_status("error", Detail::message(fault.message));
                return;
            }
        }
        self.spawn_counter += 1;
        let spawn_id = self.spawn_counter;
        let cli_epoch = Arc::new(crate::control::session::Epoch::new(spawn_id));
        start
            .env
            .retain(|key, _| !crate::control::session::is_proof(key));
        if self.agent.control_env.contains_key("MOMO_CLI_COMMAND")
            && let Err(error) = crate::control::session::issue_for_lane(
                &self.tab,
                BackendId::Omp,
                spawn_id,
                &cli_epoch,
                bot.is_some()
                    || (start.cwd == self.cwd
                        && self.session_path.as_deref().is_some_and(|path| {
                            crate::agentctl::service::registered_bot_chat(&start.cwd, path)
                        })),
                &mut start.env,
            )
        {
            self.release_slot = None;
            self.set_status("error", Detail::message(error.to_string()));
            return;
        }
        let inbox = self.inbox.clone();
        let (exit_tx, exit_rx) = oneshot::channel();
        let wait = self.stderr_drain;
        let started = process::start(start, self.timing, move |exit| {
            drop(policy);
            let _ = exit_tx.send(exit);
        });
        let started = match started {
            Ok(started) => started,
            Err(message) => {
                if let Some(address) = &bridge_address {
                    remove_address(address);
                }
                self.release_slot = None;
                self.attempt_restart(&message);
                return;
            }
        };
        let proc = Arc::clone(&started.proc);
        // The pipes: stdout's lines become frames in order, stderr's chunks the tail.
        {
            let inbox = inbox.clone();
            tokio::spawn(async move {
                StreamInput::new(&inbox)
                    .stdout(started.stdout, spawn_id, exit_rx, wait)
                    .await;
            });
        }
        let (drain_signal, drain_wait) = watch::channel(false);
        {
            let inbox = inbox.clone();
            let proc = Arc::clone(&proc);
            tokio::spawn(async move {
                let input = StreamInput::new(&inbox);
                input
                    .pump(pump_stderr(started.stderr, proc, |text| {
                        let bytes = text.len();
                        input.send(Msg::Stderr { spawn_id, text }, bytes);
                    }))
                    .await;
                drain_signal.send_replace(true);
            });
        }
        // The pid ledger: named from the spawn to the exit, in that order.
        if let (Some(file), Some(pid)) = (self.ledger_file.clone(), proc.pid) {
            let mut exited = proc.exited.clone();
            tokio::spawn(async move {
                if let Err(fault) = crate::hooks::record_spawn(&file, pid).await {
                    eprintln!("[omp-processes] {file} not saved: {}", fault.message);
                }
                let _ = exited.wait_for(|exited| *exited).await;
                if let Err(fault) = crate::hooks::record_exit(&file, pid).await {
                    eprintln!("[omp-processes] {file} not saved: {}", fault.message);
                }
            });
        }
        let sink: Sink = {
            let inbox = inbox.clone();
            Arc::new(move |out| {
                let _ = inbox.send(match out {
                    Out::Event(frame) => Msg::Frame {
                        spawn_id,
                        frame: frame.into(),
                        bridge: true,
                    },
                    Out::Lost => Msg::BridgeLost { spawn_id },
                });
            })
        };
        let bridge = Bridge::new(bridge_address.clone(), sink);
        self.running = Some(Running {
            spawn_id,
            _cli_epoch: cli_epoch,
            bot,
            proc: Arc::clone(&proc),
            confirmed_exit: started.confirmed_exit,
            pending: Vec::new(),
            unnamed: Vec::new(),
            next_id: 0,
            chips: Chips::default(),
            bridge,
            bridge_address,
            item_bridge_proof,
            drained: drain_wait,
        });
        self.arm_slow_timer(generation);
        let mut spawned = json!({ "pid": proc.pid, "spawnId": spawn_id, "wrapped": cfg!(windows) && start.shell });
        if let Some(error) = started.priority_error {
            spawned["priorityError"] = error.to_string().into();
        }
        self.emit("sidecar.spawned", spawned);
    }

    fn arm_slow_timer(&mut self, generation: u64) {
        self.slow_epoch += 1;
        let (epoch, wait, inbox) = (self.slow_epoch, self.start_slow, self.inbox.clone());
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            let _ = inbox.send(Msg::SlowTimer { generation, epoch });
        });
    }

    // ---- commands and frames --------------------------------------------------------------------------------------

    /// Writes one command to omp (`{...cmd, id}`) and remembers who waits for the answer. Returns the id.
    fn send_command(
        &mut self,
        mut command: std::collections::BTreeMap<String, Box<RawValue>>,
        info: CommandInfo,
        waiter: Waiter,
        timeout: Option<Duration>,
    ) -> Result<String, Waiter> {
        let Some(running) = self.running.as_mut() else {
            return Err(waiter);
        };
        if SESSION_CHANGING_COMMANDS.contains(&info.ty.as_str()) {
            running.bot = None;
            self.omp_home = None;
        } else if info.ty == "abort" {
            self.omp_home = None;
        }
        let mut incremented = false;
        let id = command
            .get("id")
            .and_then(|raw| serde_json::from_str::<String>(raw.get()).ok())
            .filter(|id| id.starts_with("gui-m-") && !running.pending.iter().any(|p| p.id == *id))
            .unwrap_or_else(|| {
                running.next_id += 1;
                incremented = true;
                format!("gui-{}", running.next_id)
            });
        let Ok(id_raw) = serde_json::value::to_raw_value(&id) else {
            if incremented {
                running.next_id -= 1;
            }
            return Err(waiter);
        };
        command.insert("id".into(), id_raw);
        let mut line = serde_json::to_vec(&command).unwrap_or_default();
        line.push(b'\n');
        // R11 P1-3: A line omp never receives is never answered: a waiter whose sender handles the refusal (main's
        // call restores its handoff, `set_model` its model) hears it now; the lane's own waiters stay pending and are
        // failed with the child's exit, as before.
        if running.proc.stdin.try_send(StdinMsg::Line(line)).is_err()
            && matches!(waiter, Waiter::Caller(..) | Waiter::SetModel { .. })
        {
            if incremented {
                running.next_id -= 1;
            }
            return Err(waiter);
        }
        running.pending.push(Pending {
            id: id.clone(),
            command: info,
            waiter,
            deadline: timeout.map(|timeout| Instant::now() + timeout),
        });
        Ok(id)
    }

    /// A command of the lane's own.
    fn internal(
        &mut self,
        mut command: Value,
        waiter: Waiter,
        timeout: Option<Duration>,
    ) -> Option<String> {
        clean_omp_model(&mut command);
        let Value::Object(map) = command else {
            return None;
        };
        let info = CommandInfo {
            ty: map
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            // Desktop and paired renames use this path. Stock acknowledges
            // set_session_name without echoing the title that observe needs.
            name: map.get("name").and_then(Value::as_str).map(str::to_owned),
            session_path: None,
            session_dir: None,
        };
        let raw: std::collections::BTreeMap<String, Box<RawValue>> = map
            .into_iter()
            .filter_map(|(key, value)| Some((key, RawValue::from_string(value.to_string()).ok()?)))
            .collect();
        self.send_command(raw, info, waiter, timeout).ok()
    }

    /// The guest's settlement of the prompt `seq` that owns the handoff; a refusal's caller hears it after.
    fn guest_settled(
        &mut self,
        seq: u64,
        outcome: GuestOutcome,
        reply: Option<(StockReply, Fault)>,
    ) {
        let key = handoff::Key::Guest(seq);
        match outcome {
            GuestOutcome::Ran => self.handoff.settle(&key, handoff::Outcome::Ran),
            GuestOutcome::NotRun => self.handoff.settle(&key, handoff::Outcome::NotRun),
            GuestOutcome::Lost => self.handoff_lost(key),
        }
        if let Some((reply, fault)) = reply {
            let _ = reply.send(Err(fault));
        }
    }

    /// The answer of the request `key` that owns the handoff is lost: turn evidence decides, else the transcript.
    fn handoff_lost(&mut self, key: handoff::Key) {
        if !self.handoff.owns(&key) {
            return;
        }
        if self.handoff.has_evidence(&key) {
            self.handoff.settle(&key, handoff::Outcome::Ran);
            return;
        }
        let Some(sent) = self.handoff.sent(&key).map(str::to_owned) else {
            self.handoff.settle(&key, handoff::Outcome::NotRun);
            return;
        };
        let inbox = self.inbox.clone();
        let guest = matches!(key, handoff::Key::Guest(_));
        let (project, reference, cwd) = (
            self.wsl_project.clone(),
            self.session_path.clone(),
            self.cwd.clone(),
        );
        let file = self
            .session
            .as_ref()
            .and_then(|s| s.session_file.clone())
            .or_else(|| self.session_path.clone());
        tokio::task::spawn_blocking(move || {
            let messages = if guest {
                project
                    .zip(reference)
                    .and_then(|(project, reference)| {
                        let request =
                            json!({"type": "get_transcript_page", "fromEnd": true, "limit": 50});
                        project.page(&reference, &cwd, &request).ok()
                    })
                    .and_then(|page| page["messages"].as_array().cloned())
                    .unwrap_or_default()
            } else {
                file.map(|file| stock_session_tail(&file))
                    .unwrap_or_default()
            };
            let ran = handoff::transcript_holds(&messages, &sent);
            let _ = inbox.send(Msg::HandoffResolved { key, ran });
        });
    }

    /// Whether a successful session change put the tab on another session: another target than the current session
    /// commits at once; a same-place `open_session` waits for the next identity; a same-file `switch_session` is a
    /// reopen (no-op).
    fn session_change_settled(&mut self, key: &handoff::Key, command: &CommandInfo) {
        let current = self
            .session
            .as_ref()
            .and_then(|s| s.session_file.clone())
            .or_else(|| self.session_path.clone());
        let before: handoff::Identity = self.session.as_ref().map_or((None, None), |s| {
            (s.session_id.clone(), s.session_file.clone())
        });
        match command.ty.as_str() {
            "switch_session"
                if command.session_path.is_some() && command.session_path == current =>
            {
                self.handoff.settle(key, handoff::Outcome::NotRun);
            }
            "open_session"
                if before != (None, None)
                    && current
                        .as_deref()
                        .and_then(|file| std::path::Path::new(file).parent())
                        .zip(command.session_dir.as_deref())
                        .is_some_and(|(dir, target)| dir == std::path::Path::new(target)) =>
            {
                self.handoff.verify(key, before);
            }
            _ => self.handoff.commit(),
        }
    }

    /// Asks omp for its session identity (a session change's verification, the tab's path after a late answer, a page
    /// command that came while it was unknown).
    fn ask_identity(&mut self) {
        let _ = self.internal(
            json!({ "type": "get_state" }),
            Waiter::Ignore,
            Some(COMMAND_TIMEOUT),
        );
    }

    fn cancel_rewrite(&mut self) {
        if let Some((_, cancel)) = self.rewrite.take() {
            let _ = cancel.send(true);
        }
    }

    // Separate from automatic suggestions. An edit in one viewer must not cancel
    // a newer request in another. Do not put the draft in the turn or journal.
    fn rewrite_prompt(&mut self, seq: u64, request: &Value, mut reply: StockReply) {
        let id = request["requestId"].as_str().unwrap_or_default();
        let response = json!({"type":"response","command":request["type"],"id":request["id"],"success":true,"data":null});
        if request["type"] == "cancel_prompt_rewrite" {
            if self
                .rewrite
                .as_ref()
                .is_some_and(|(active, _)| active == id)
            {
                self.cancel_rewrite();
            }
            self.on_agent_command_done(self.generation, seq, Some(reply), Ok(response));
            return;
        }
        self.cancel_rewrite();
        let Ok(helper) = self.prompt_helper() else {
            self.on_agent_command_done(self.generation, seq, Some(reply), Ok(response));
            return;
        };
        let prompt = format!(
            "{}\n{}",
            request["system"].as_str().unwrap_or_default(),
            json!({"draft":request["draft"]})
        );
        let (cancel, cancelled) = watch::channel(false);
        self.rewrite = Some((id.to_owned(), cancel.clone()));
        let inbox = self.inbox.clone();
        let generation = self.generation;
        tokio::spawn(async move {
            let generate =
                super::single_shot::generate(helper, prompt, cancelled, Duration::from_secs(18));
            tokio::pin!(generate);
            let answer = tokio::select! {
                _ = reply.closed() => {
                    let _ = cancel.send(true);
                    let _ = generate.await;
                    return;
                }
                answer = &mut generate => answer,
            };
            let mut response = response;
            if !*cancel.borrow()
                && let Ok(text) = answer
            {
                response["data"] = Value::String(text);
            }
            let _ = inbox.send(Msg::AgentCommandDone {
                generation,
                seq,
                reply: Some(reply),
                result: Ok(response),
            });
        });
    }

    /// `sidecar.command`: a stock command of main's, answered with omp's correlated response.
    fn stock(
        &mut self,
        seq: u64,
        command: &RawValue,
        timeout: Option<Duration>,
        reply: StockReply,
    ) {
        // R14: Cancellation is checked atomically at dequeue (from the ordering buffer), before anything is written:
        // a caller that already gave up never runs (its handoff stays staged).
        if reply.is_closed() {
            return;
        }
        if !self.agent.is_omp() {
            if let Ok(request) = serde_json::from_str::<Value>(command.get()) {
                if let Some(step) = held_queue::command(
                    &request,
                    self.held_queue_file.as_deref(),
                    self.agent
                        .resume_handle
                        .as_ref()
                        .map(|handle| handle.native_id.as_str()),
                    now_ms(),
                ) {
                    let result = match step {
                        Step::Done(data) => Ok(
                            json!({"type":"response","id":request["id"],"command":request["type"],"success":true,"data":data}),
                        ),
                        Step::Fail(fault) => Err(fault),
                        _ => unreachable!("held queue commands settle locally"),
                    };
                    self.on_agent_command_done(self.generation, seq, Some(reply), result);
                    return;
                }
                if request["type"] == "new_session" {
                    self.agent_new_session(seq, &request, reply);
                    return;
                }
                if matches!(
                    request["type"].as_str(),
                    Some("rewrite_prompt" | "cancel_prompt_rewrite")
                ) {
                    self.rewrite_prompt(seq, &request, reply);
                    return;
                }
                // ✨ on a tab with no bridge: the core names the session itself.
                if request["type"] == "regenerate_session_title" {
                    let id = request["id"]
                        .as_str()
                        .map_or_else(|| format!("gui-{seq}"), str::to_owned);
                    self.start_agent_title(Some((seq, id, reply)));
                    return;
                }
                // The bridge's next-prompt commands: this lane makes the suggestions itself (`suggest.rs`).
                match self.suggest_command(&request) {
                    Some(Ok(response)) => {
                        self.answer_event(seq, Some(response.to_string().into_bytes()));
                        let _ = reply.send(Ok(()));
                        return;
                    }
                    Some(Err(fault)) => {
                        let _ = reply.send(Err(fault));
                        return;
                    }
                    None => {}
                }
            }
            let mut reply = Some(reply);
            let dispatched = self.agent.dispatch_command(
                command.get(),
                &self.tab,
                &self.cwd,
                seq,
                self.generation,
                now_ms(),
                self.inbox.clone(),
                &mut reply,
            );
            let outbox = self.agent.take_outbox();
            self.emit_agent_frames(&outbox);
            match dispatched {
                Ok(DispatchOutcome::Immediate(response)) => {
                    if response["command"] == "set_model" {
                        self.emit_model_changed();
                    }
                    // A typed name: the handle that keeps it is saved first, then every window and a paired computer
                    // learn it, as after omp's own rename.
                    if response["command"] == "set_session_name" {
                        self.agent_title_named();
                    }
                    if matches!(
                        response["command"].as_str(),
                        Some("set_model" | "set_fast_mode" | "set_ultrafast_mode")
                    ) {
                        self.emit("sidecar.speed", json!({"speed":self.agent.speed}));
                    }
                    // A speed change (or a model change that reset it) rewrote the handle: the pool saves it.
                    if let Some(handle) = self.agent.take_changed_handle() {
                        self.emit("sidecar.resumeHandle", json!({ "resumeHandle": handle }));
                    }
                    self.answer_event(seq, Some(response.to_string().into_bytes()));
                    if let Some(reply) = reply {
                        let _ = reply.send(Ok(()));
                    }
                }
                Ok(DispatchOutcome::Deferred) => {}
                Err(fault) => {
                    if let Some(reply) = reply {
                        let _ = reply.send(Err(fault));
                    }
                }
            }
            return;
        }
        let cleaned = cleaned_omp_frame(command);
        let command = cleaned.as_deref().unwrap_or(command);
        // R11 P1-2: Before its first prompt an OMP lane's own transcript is empty: a snapshot for a re-switch reads the
        // handoff it has not delivered yet, so `A -> OMP -> C` keeps A's context. R15-4: also while the first input that
        // carries it is in flight (sent, not yet admitted), when another switch can still be made. R16 B7: a running
        // omp (native or the WSL guest) is asked as well, and its answer is merged behind A (`handoff::merge_snapshot`):
        // a slash command's turn that ran while A stayed staged is part of the conversation too. A guest that cannot
        // take the read answers A alone.
        if !self.handoff.pending().is_empty()
            && let Some(guest) = &self.wsl_active
            && let Ok(request) = serde_json::from_str::<Value>(command.get())
            && request["type"] == "get_messages"
        {
            let Err((reply, _)) = guest.request(seq, command, reply, None) else {
                return;
            };
            let out = handoff::merge_snapshot(
                self.handoff.pending(),
                &json!({"id":format!("gui-{seq}"),"type":"response","command":"get_messages","success":false}).to_string(),
            )
            .unwrap_or_default();
            self.answer_event(seq, Some(out.into_bytes()));
            let _ = reply.send(Ok(()));
            return;
        }
        if !self.handoff.pending().is_empty()
            && self.running.is_none()
            && let Ok(request) = serde_json::from_str::<Value>(command.get())
            && request["type"] == "get_messages"
        {
            let messages: Vec<Value> = self
                .handoff
                .pending()
                .iter()
                .filter(|m| !m.content.trim().is_empty())
                .map(|m| json!({"role": m.role, "content": [{"type": "text", "text": m.content}]}))
                .collect();
            let out = json!({"id":format!("gui-{seq}"),"type":"response","command":"get_messages","success":true,"data":{"messages":messages}});
            self.answer_event(seq, Some(out.to_string().into_bytes()));
            let _ = reply.send(Ok(()));
            return;
        }
        if self.on_reserved_session()
            && let (Some(project), Some(reference)) = (&self.wsl_project, &self.session_path)
            && let Ok(request) = serde_json::from_str::<Value>(command.get())
            && request["type"] == "get_transcript_page"
        {
            if self.wsl_reading {
                let _ = reply.send(Err(Fault::new(
                    "wsl_transcript_busy",
                    "A verified transcript read is in progress.",
                )));
                return;
            }
            self.wsl_reading = true;
            let (project, reference, cwd, generation, inbox) = (
                project.clone(),
                reference.clone(),
                self.cwd.clone(),
                self.generation,
                self.inbox.clone(),
            );
            tokio::task::spawn_blocking(move || {
                let result = project.page(&reference, &cwd, &request);
                let _ = inbox.send(Msg::WslPage {
                    generation,
                    reference,
                    seq,
                    result,
                    reply,
                });
            });
            return;
        }
        if let Some(guest) = &self.wsl_active {
            // R10 P1-2: Also prepend `handoff_history` onto the first prompt sent to a WSL stock OMP lane.
            if !self.handoff.staged().is_empty()
                && let Ok(mut map) = serde_json::from_str::<
                    std::collections::BTreeMap<String, Box<RawValue>>,
                >(command.get())
                && map
                    .get("type")
                    .and_then(|raw| serde_json::from_str::<String>(raw.get()).ok())
                    .as_deref()
                    .is_some_and(|t| matches!(t, "prompt" | "abort_and_prompt"))
                && let Some(msg) = map
                    .get("message")
                    .and_then(|raw| serde_json::from_str::<String>(raw.get()).ok())
                && self.handoff.carries(&msg)
            {
                let augmented =
                    crate::agent::types::format_history_handoff_prompt(self.handoff.staged(), &msg);
                if let Ok(raw_msg) = serde_json::value::to_raw_value(&augmented)
                    && let Some(_) = map.insert("message".into(), raw_msg)
                    && let Ok(serialized) = serde_json::to_string(&map)
                    && let Ok(rewritten) = RawValue::from_string(serialized)
                {
                    // R13/R14: The caller's own reply goes into the guest queue, so a cancelled caller is seen atomically
                    // at dequeue; the queue settles the handoff (`Msg::GuestSettled`) before any refusal reaches the
                    // caller, whatever became of the caller or the lane's generation.
                    let Some(history) = self.handoff.take() else {
                        return;
                    };
                    self.handoff
                        .own(handoff::Key::Guest(seq), history, Some(augmented));
                    let owner = wsl_lane::Owner::new(seq, self.inbox.clone());
                    if let Err((reply, fault)) = guest.request(seq, &rewritten, reply, Some(owner))
                    {
                        // Refused before the queue: staged again before the caller hears it.
                        self.handoff
                            .settle(&handoff::Key::Guest(seq), handoff::Outcome::NotRun);
                        let _ = reply.send(Err(fault));
                    }
                    return;
                }
            }
            if let Err((reply, fault)) = guest.request(seq, command, reply, None) {
                let _ = reply.send(Err(fault));
            }
            return;
        }
        let offline = self.running.is_none();
        #[cfg(any(test, feature = "test-support"))]
        let offline = offline && self.guest_probe.is_none();
        if offline {
            let _ = reply.send(Err(disconnected()));
            return;
        }
        let Ok(mut map) = serde_json::from_str::<std::collections::BTreeMap<String, Box<RawValue>>>(
            command.get(),
        ) else {
            let _ = reply.send(Err(Fault::new(
                "invalid_params",
                "A stock command is a JSON object",
            )));
            return;
        };
        if let Some(fault) = guest_state::command_refusal(|key| map.get(key).map(Box::as_ref)) {
            let _ = reply.send(Err(fault));
            return;
        }
        let text = |key: &str| {
            map.get(key)
                .and_then(|raw| serde_json::from_str::<String>(raw.get()).ok())
        };
        let info = CommandInfo {
            ty: text("type").unwrap_or_default(),
            name: text("name"),
            session_path: text("sessionPath"),
            session_dir: text("sessionDir"),
        };
        // R10 P1-2 / R14: A first input carries the handoff (prepended to its message); a session change holds it
        // while in flight. Either owns it by its request id until its answer (`handoff.rs`).
        let mut carried: Option<(Vec<crate::agent::types::HistoryMessage>, Option<String>)> = None;
        if INPUT_COMMANDS.contains(&info.ty.as_str())
            && !self.handoff.staged().is_empty()
            && let Some(msg) = text("message")
            && self.handoff.carries(&msg)
        {
            let augmented =
                crate::agent::types::format_history_handoff_prompt(self.handoff.staged(), &msg);
            if let Ok(raw_msg) = serde_json::value::to_raw_value(&augmented)
                && let Some(history) = self.handoff.take()
            {
                map.insert("message".into(), raw_msg);
                carried = Some((history, Some(augmented)));
            }
        }
        if carried.is_none()
            && SESSION_CHANGING_COMMANDS.contains(&info.ty.as_str())
            && let Some(history) = self.handoff.take()
        {
            carried = Some((history, None));
        }
        #[cfg(any(test, feature = "test-support"))]
        if self.running.is_none() {
            if let Some((history, _)) = carried {
                self.handoff.give_back(history);
            }
            if info.ty == "get_state"
                && matches!(self.guest_probe, Some(Probe::Offered(_)))
                && let Some(Probe::Offered(offer)) = self.guest_probe.take()
            {
                let brief = map.get("brief").is_some_and(|v| v.get() == "true");
                if offer.send(Ok((seq, brief))).is_ok() {
                    self.guest_probe = Some(Probe::Asked {
                        seq,
                        reply,
                        deadline: timeout.map(|t| Instant::now() + t),
                    });
                    return;
                }
            }
            let _ = reply.send(Err(disconnected()));
            return;
        }
        match self.send_command(
            map,
            info,
            Waiter::Caller(StockCaller::Main(seq, reply)),
            timeout,
        ) {
            Ok(id) => {
                if let (Some((history, sent)), Some(spawn)) =
                    (carried, self.running.as_ref().map(|r| r.spawn_id))
                {
                    self.handoff
                        .own(handoff::Key::Stock { spawn, id }, history, sent);
                }
            }
            Err(Waiter::Caller(caller)) => {
                if let Some((history, _)) = carried {
                    self.handoff.give_back(history);
                }
                caller.fail(disconnected());
            }
            Err(_) => {}
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    fn guest_answer(&mut self, mut answer: guest_state::Answer) {
        if !matches!(&self.guest_probe, Some(Probe::Asked { seq, .. }) if *seq == answer.seq) {
            let _ = answer.done.send(Err(disconnected()));
            return;
        }
        let Some(Probe::Asked {
            seq,
            reply,
            deadline,
        }) = self.guest_probe.take()
        else {
            return;
        };
        if reply.is_closed()
            || answer.done.is_closed()
            || deadline.is_some_and(|d| Instant::now() >= d)
        {
            let _ = reply.send(Err(disconnected()));
            let _ = answer.done.send(Err(disconnected()));
            return;
        }
        let state = match answer.project() {
            Ok(state) => state,
            Err(fault) => {
                let _ = reply.send(Err(fault.clone()));
                let _ = answer.done.send(Err(fault));
                return;
            }
        };
        let text = state.to_string();
        let registration = answer.writer.registration();
        self.cwd.clone_from(&registration.cwd);
        if let Err(fault) = self.observe(
            &CommandInfo {
                ty: "get_state".into(),
                ..CommandInfo::default()
            },
            &text,
            true,
        ) {
            let _ = reply.send(Err(fault.clone()));
            let _ = answer.done.send(Err(fault));
            return;
        }
        self.answer_event(seq, Some(text.into_bytes()));
        let _ = reply.send(Ok(()));
        let _ = answer.done.send(Ok(answer.writer));
    }

    fn queue_step(&mut self, step: Step, reply: QueueReply) {
        match step {
            Step::Done(value) => {
                let _ =
                    reply.send(serde_json::value::to_raw_value(&value).map_err(queue_json_error));
            }
            Step::Fail(fault) => {
                let _ = reply.send(Err(fault));
            }
            Step::DequeueBridge => {
                let Some(bridge) = self.running.as_ref().map(|r| r.bridge.clone()) else {
                    let _ = reply.send(Err(disconnected()));
                    return;
                };
                tokio::spawn(async move {
                    let result = bridge
                        .request("composer.dequeue", None, None)
                        .await
                        .and_then(|raw| {
                            let messages = raw.filter(|v| v.get() != "null");
                            // Only wrap stock's payload: images and message text do not need decoding.
                            #[derive(serde::Serialize)]
                            struct Popped<'a> {
                                messages: &'a [Box<RawValue>],
                            }
                            serde_json::value::to_raw_value(&Popped {
                                messages: messages.as_slice(),
                            })
                            .map_err(queue_json_error)
                        });
                    let _ = reply.send(result);
                });
            }
            Step::Stock(command, next) => {
                let generation = self.generation;
                let (cancel, cancelled) = oneshot::channel();
                let waiter = Waiter::Queue {
                    generation,
                    next: Box::new(next),
                    reply,
                    _cancel_timer: cancel,
                };
                if let Some(id) = self.internal(command, waiter, Some(QUEUE_STOCK_TIMEOUT)) {
                    let inbox = self.inbox.clone();
                    tokio::spawn(async move {
                        tokio::select! {
                            _ = cancelled => {}
                            () = tokio::time::sleep(QUEUE_STOCK_TIMEOUT) => {
                                let _ = inbox.send(Msg::StockTimeout { generation, id });
                            }
                        }
                    });
                }
            }
        }
    }

    fn expire_pending(&mut self, pending: Pending) {
        match pending.waiter {
            Waiter::Caller(StockCaller::Local(reply, timeout)) => {
                let _ = reply.send(Err(super::command_timeout(timeout, &pending.command.ty)));
            }
            Waiter::Queue { reply, .. } => {
                let _ = reply.send(Err(Fault::new(
                    "queue_error",
                    format!(
                        "RPC timeout ({}ms): {}",
                        QUEUE_STOCK_TIMEOUT.as_millis(),
                        pending.command.ty
                    ),
                )));
            }
            Waiter::SetModel {
                reply,
                prev_model,
                prev_sub_provider,
                ..
            } => {
                self.agent.model = prev_model;
                self.agent.sub_provider = prev_sub_provider;
                let _ = reply.send(Err(Fault::new(
                    "timeout",
                    format!(
                        "RPC timeout ({}ms): {}",
                        COMMAND_TIMEOUT.as_millis(),
                        pending.command.ty
                    ),
                )));
            }
            _ => {}
        }
    }

    fn route_frame(&mut self, mut frame: Decoded, bot_spawn: Option<u64>) {
        // R14: Turn activity is evidence for the handoff owner as soon as omp writes it, also when held back.
        if bot_spawn.is_none() && frame.ty.as_deref().is_some_and(handoff::is_turn_evidence) {
            self.handoff.evidence();
        }
        if let Some(held) = self.held.as_mut() {
            held.push(frame, bot_spawn);
            return;
        }
        let ty = frame.ty.clone().unwrap_or_default();
        if ty != "response" {
            self.omp_live.observe_value(&ty, &frame.value, now_ms());
            match ty.as_str() {
                "goal_updated" => {
                    let goal = &frame.value["goal"];
                    self.handoff.goal = None;
                    self.handoff.active_goal = goal["objective"]
                        .as_str()
                        .filter(|_| goal["status"] == "active")
                        .map(super::bot_rules::masked_goal);
                }
                "agent_start" => {
                    self.omp_turn_active = true;
                }
                "message_end" => {
                    if let Some(message) = frame.value.get("message")
                        && (message.is_object() || message.is_array())
                    {
                        self.run_messages.push(message.clone(), frame.bytes);
                    }
                }
                "agent_end" => {
                    self.omp_turn_active = false;
                    self.omp_live.clear_turn();
                    let delivered = self.run_messages.take_all();
                    if self.running.is_some()
                        && let Some(terminal) =
                            frame.value.get("messages").and_then(Value::as_array)
                    {
                        // Stock's agent_end can omit part of the run it already streamed (messages.rs).
                        if let Some(completed) = complete_run_messages(&delivered, terminal) {
                            frame.value["messages"] = Value::Array(completed);
                        }
                        self.hold_for_entry_ids(frame.value);
                        return;
                    }
                }
                "session_info_update" => self.set_session(None),
                _ => {}
            }
        }
        self.dispatch_frame(frame, bot_spawn);
    }

    /// Stock `agent_end` messages carry no `entryId`, which the renderer needs to reconcile committed messages. Let
    /// the bridge match persisted ids with stock persistence helpers, then release the event and everything behind it.
    fn hold_for_entry_ids(&mut self, event: Value) {
        self.held_counter += 1;
        let id = self.held_counter;
        let params = json!({ "messages": event.get("messages") });
        self.held = Some(Held::new(id, event));
        let generation = self.generation;
        let Some(bridge) = self.running.as_ref().map(|running| running.bridge.clone()) else {
            return;
        };
        let (inbox, timeout) = (self.inbox.clone(), self.entry_id_timeout);
        tokio::spawn(async move {
            let params = RawValue::from_string(params.to_string()).ok();
            let answer = tokio::time::timeout(
                timeout,
                bridge.request("sessions.attach_entry_ids", params, None),
            )
            .await;
            let messages = match answer {
                Ok(Ok(Some(raw))) => serde_json::from_str::<Value>(raw.get())
                    .ok()
                    .and_then(|result| result.get("messages").filter(|m| m.is_array()).cloned()),
                _ => None,
            };
            let _ = inbox.send(Msg::EntryIds {
                id,
                generation,
                messages,
            });
        });
    }

    fn on_entry_ids(&mut self, id: u64, generation: u64, messages: Option<Value>) {
        if !self.is_live(generation) || self.held.as_ref().is_none_or(|held| held.id != id) {
            return;
        }
        let Some(held) = self.held.take() else {
            return;
        };
        let mut event = held.event;
        if let Some(messages) = messages {
            event["messages"] = messages;
        }
        self.dispatch_frame(Decoded::from_value(event, Vec::new()), None);
        for (frame, bot_spawn) in held.frames {
            self.route_frame(frame, bot_spawn);
        }
        self.release_barriers();
    }

    fn release_barriers(&mut self) {
        if self.held.is_none() {
            self.flush_barriers();
        }
    }

    /// Release a held `agent_end` and its tail unchanged (the spawn is going away).
    fn release_held(&mut self) {
        let Some(held) = self.held.take() else {
            return;
        };
        self.dispatch_frame(Decoded::from_value(held.event, Vec::new()), None);
        for (frame, _) in held.frames {
            if frame.ty.as_deref() != Some("ready") {
                self.dispatch_frame(frame, None);
            }
        }
        self.release_barriers();
    }

    fn dispatch_frame(&mut self, mut frame: Decoded, bot_spawn: Option<u64>) {
        match frame.ty.as_deref() {
            Some("ready") => {
                self.handle_ready(&frame.value);
                return;
            }
            // A response nobody waits for is a frame like any other.
            Some("response") if self.take_response(&frame) => return,
            Some("queue_update") => {
                if let Some(raw) = self
                    .running
                    .as_mut()
                    .and_then(|r| r.chips.project(&frame.raw, now_ms()))
                {
                    frame.value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
                    frame.raw = raw;
                }
                self.note_held_queue();
            }
            _ => {}
        }
        self.emit_frame(frame, bot_spawn);
    }

    fn current_stock_session(&self) -> Option<&Identity> {
        let run = self.running.as_ref()?;
        let identity = self.session.as_ref()?;
        if run.bot.as_ref().is_some_and(|bot| !bot.current(&self.cwd))
            || self.held_session().as_deref() != Some(identity.session_file.as_deref()?)
            || run
                .pending
                .iter()
                .any(|p| SESSION_CHANGING_COMMANDS.contains(&p.command.ty.as_str()))
        {
            return None;
        }
        Some(identity)
    }

    fn observe_stock_turn(&mut self, frame: &Decoded) {
        let Some(ty) = frame.ty.as_deref() else {
            return;
        };
        if ty == "message_end" && frame.value["message"]["role"] == "user" {
            let session = self
                .current_stock_session()
                .and_then(|s| s.session_file.clone());
            StockTurn::owner_input(
                &mut self.agent.home_privacy,
                &self.tab,
                session.as_deref(),
                &frame.value["message"],
            );
            if self.agent.home_privacy.waiting() {
                self.omp_home = None;
            }
        }
        match ty {
            "agent_start" => {
                self.omp_home = self
                    .current_stock_session()
                    .and_then(|s| s.session_file.as_deref())
                    .and_then(|session| {
                        crate::agentctl::service::native_lane(
                            &self.tab,
                            BackendId::Omp,
                            Some(session),
                        )
                    })
                    .and_then(|(control, tab)| control.home_turn(&tab).ok())
                    .map(StockTurn::new);
            }
            "agent_end" => {
                if let Some(turn) = self.omp_home.take()
                    && let Some(session) = self
                        .current_stock_session()
                        .and_then(|s| s.session_file.as_deref())
                    && let Some(record) = turn.finish(session, &frame.value)
                {
                    tokio::spawn(record);
                }
            }
            _ => {
                if let Some(turn) = &mut self.omp_home {
                    turn.observe(ty, &frame.value);
                }
            }
        }
    }

    fn recovery(&self, session: &str, bot: Option<&str>) -> Option<handoff::Recovery> {
        if !self.agent.is_omp() {
            return (self.agent.resume_handle.as_ref()?.native_id == session)
                .then(|| self.agent.recovery(&self.tab))?;
        }
        let pinned = self.running.as_ref()?.bot.as_ref().map(|b| b.id.as_str());
        let identity = self.current_stock_session()?;
        if identity.session_file.as_deref() != Some(session)
            || pinned.zip(bot).is_some_and(|(a, b)| a != b)
        {
            return None;
        }
        self.handoff.stock_recovery(
            &self.tab,
            session.to_owned(),
            identity.session_id.as_deref()?,
            pinned.or(bot).map(str::to_owned),
        )
    }

    /// Hold the request to the stock session that sent it, even if this spawn
    /// switched to another conversation before we received its bridge event.
    fn snapshot_ui_images(&self, mut frame: Value) {
        let (Some(run), Some(id)) = (
            &self.running,
            frame["id"].as_str().filter(|s| s.len() == 36),
        ) else {
            return;
        };
        let id = id.to_owned();
        let messages = frame["messages"].take();
        let bridge = run.bridge.clone();
        let lane = self.tab.clone();
        let session = self.held_session().filter(|session| {
            frame["session"].as_str() == Some(session.as_str())
                && self
                    .session
                    .as_ref()
                    .and_then(|s| s.session_id.as_deref())
                    .is_none_or(|id| frame["sessionId"].as_str() == Some(id))
                && !run
                    .pending
                    .iter()
                    .any(|p| SESSION_CHANGING_COMMANDS.contains(&p.command.ty.as_str()))
        });
        tokio::spawn(async move {
            let params = match crate::agentctl::service::a2ui::bridge_images(
                &lane,
                session.as_deref(),
                messages,
            )
            .await
            {
                Ok(images) => json!({"id": id, "imageSnapshots": images}),
                Err(error) => json!({"id": id, "errors": [error]}),
            };
            let _ = bridge
                .request(
                    "momo_ui.images",
                    serde_json::value::to_raw_value(&params).ok(),
                    Some(Duration::from_secs(2)),
                )
                .await;
        });
    }

    /// Private exchange with the requesting spawn only. No snapshot or journal
    /// entry can retain this model-only tail across a change of authority.
    fn resolve_work_context(&self, frame: &Value) {
        let (Some(run), Some(id), Some(session)) = (
            &self.running,
            frame["id"].as_str(),
            frame["session"].as_str(),
        ) else {
            return;
        };
        let request = self
            .session
            .as_ref()
            .filter(|s| s.session_id.as_deref() == frame["sessionId"].as_str())
            .and_then(|_| self.recovery(session, frame["bot"].as_str()));
        let bridge = run.bridge.clone();
        let id = id.to_owned();
        let memory = frame["memory"] == true;
        let bot = frame["bot"].as_str().map(str::to_owned);
        let cursor = frame.get("cursor").cloned();
        tokio::spawn(async move {
            let params = if memory {
                let update = tokio::task::spawn_blocking(move || {
                    request?.memory(bot.as_deref()?, cursor.as_ref())
                })
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
                json!({"id":id,"note":update["note"],"cursor":update["cursor"]})
            } else {
                let note = match request {
                    Some(request) => request.current().await,
                    None => None,
                };
                json!({"id":id,"note":note})
            };
            let params = serde_json::value::to_raw_value(&params).ok();
            let _ = bridge
                .request("work_context.resolve", params, Some(Duration::from_secs(1)))
                .await;
        });
    }

    /// The session the person's queued messages belong to: the tab's, else the one omp named.
    fn held_session(&self) -> Option<String> {
        self.session_path
            .clone()
            .or_else(|| self.session.as_ref()?.session_file.clone())
    }

    /// Journals the live omp's queue as stock just reported it (`held_queue.rs`).
    fn note_held_queue(&self) {
        let (Some(running), Some(session)) = (&self.running, self.held_session()) else {
            return;
        };
        let texts = |lane| {
            running
                .chips
                .lane(lane)
                .iter()
                .map(|chip| chip.text.clone())
                .collect()
        };
        held_queue::note(
            self.held_queue_file.as_deref(),
            &session,
            &held_queue::spawn_owner(&self.tab, running.spawn_id),
            held_queue::Lanes {
                steering: texts(ChipLane::Steering),
                follow_up: texts(ChipLane::FollowUp),
            },
            now_ms(),
        );
    }

    /// Routes an omp response to its waiting command; false when nobody waits (it was never asked, timed out or its
    /// caller gave up).
    fn on_response(&mut self, frame: &Decoded) -> bool {
        let text = String::from_utf8_lossy(&frame.raw);
        let Some(id) = frame.value.get("id").and_then(Value::as_str) else {
            return guest_state::unclaimed_reference(&text);
        };
        let Some(running) = self.running.as_mut() else {
            return guest_state::unclaimed_reference(&text);
        };
        let Some(at) = running.pending.iter().position(|pending| pending.id == id) else {
            return guest_state::unclaimed_reference(&text);
        };
        // R13/R14: The answer settles the handoff whatever became of the caller (gone, timed out), from what omp said
        // (`handoff::ran`): an input or session change that did not run gives the handoff back; a session change that
        // ran commits only if the session actually changed.
        let key = handoff::Key::Stock {
            spawn: running.spawn_id,
            id: running.pending[at].id.clone(),
        };
        let session_change =
            SESSION_CHANGING_COMMANDS.contains(&running.pending[at].command.ty.as_str());
        let owned = self.handoff.owns(&key);
        let mut ask_identity = false;
        if session_change || owned {
            let ran = handoff::ran(&frame.value);
            if session_change && ran {
                let command = running.pending[at].command.clone();
                self.session_change_settled(&key, &command);
                ask_identity = true;
            } else if owned {
                let outcome = if ran {
                    handoff::Outcome::Ran
                } else {
                    handoff::Outcome::NotRun
                };
                self.handoff.settle(&key, outcome);
            }
        }
        let Some(running) = self.running.as_mut() else {
            return guest_state::unclaimed_reference(&text);
        };
        let expired = running.pending[at]
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline);
        let abandoned =
            matches!(&running.pending[at].waiter, Waiter::Caller(caller) if caller.is_closed());
        if expired || abandoned {
            let removed = running.pending.remove(at);
            // R14: A late answer still moves the tab: its session identity is observed before the waiter expires.
            if let Err(fault) = self.observe(&removed.command, &text, false) {
                self.expire_pending(removed);
                self.stop_child(None);
                self.set_status("error", Detail::message(fault.message));
                return true;
            }
            self.expire_pending(removed);
            if ask_identity {
                self.ask_identity();
            }
            return guest_state::unclaimed_reference(&text);
        }
        let pending = running.pending.remove(at);
        if ask_identity {
            self.ask_identity();
        }
        let initial = matches!(pending.waiter, Waiter::Answered(_));
        let state = match self.observe(&pending.command, &text, false) {
            Ok(state) => state,
            Err(fault) => {
                match pending.waiter {
                    Waiter::Caller(caller) => caller.fail(fault.clone()),
                    Waiter::Queue { reply, .. } => {
                        let _ = reply.send(Err(fault.clone()));
                    }
                    Waiter::SetModel {
                        reply,
                        prev_model,
                        prev_sub_provider,
                        ..
                    } => {
                        self.agent.model = prev_model;
                        self.agent.sub_provider = prev_sub_provider;
                        let _ = reply.send(Err(fault.clone()));
                    }
                    _ => {}
                }
                self.stop_child(None);
                self.set_status("error", Detail::message(fault.message));
                return true;
            }
        };
        if pending.command.ty == "get_state"
            && let Some(r) = &mut self.running
            && let Some(bot) = &mut r.bot
        {
            let observed = state
                && self.session.as_ref().is_some_and(|s| {
                    bot.observe(initial, s.session_file.as_deref(), s.session_id.as_deref())
                });
            if !observed {
                r.bot = None;
            }
        }
        match pending.waiter {
            Waiter::Caller(caller) => {
                // R16 B7: A snapshot while the handoff is pending is A, then the session's own turns.
                let text =
                    if pending.command.ty == "get_messages" && !self.handoff.pending().is_empty() {
                        handoff::merge_snapshot(self.handoff.pending(), &text)
                            .unwrap_or_else(|| text.into_owned())
                    } else {
                        text.into_owned()
                    };
                caller.answer(self, text.into_bytes());
            }
            Waiter::Queue {
                generation,
                next,
                reply,
                ..
            } => {
                if !self.is_live(generation) {
                    let _ = reply.send(Err(disconnected()));
                } else if let Some(r) = self.running.as_mut() {
                    let step = next.answer(&text, &mut r.chips, now_ms());
                    self.queue_step(step, reply);
                }
            }
            Waiter::BotCheck(spawn, reply) => self.check_bot_bridge(spawn, BotCheck::Call(reply)),
            Waiter::Negotiate(generation) => self.after_negotiate(generation, true),
            Waiter::Answered(generation) => {
                if let Some(r) = self.running.as_ref().filter(|r| r.bot.is_some()) {
                    self.check_bot_bridge(r.spawn_id, BotCheck::Start(generation));
                } else {
                    self.after_answered(generation);
                }
            }
            Waiter::SetModel {
                reply,
                prev_model,
                prev_sub_provider,
                ..
            } => {
                let ok = frame.value.get("success").and_then(Value::as_bool) == Some(true);
                if ok {
                    let _ = reply.send(Ok(()));
                } else {
                    self.agent.model = prev_model;
                    self.agent.sub_provider = prev_sub_provider;
                    let msg = frame
                        .value
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("Stock OMP rejected set_model")
                        .to_owned();
                    let _ = reply.send(Err(Fault::new("set_model_failed", msg)));
                }
            }
            Waiter::Ignore => {}
        }
        true
    }

    /// Track the session identity through the responses every hydrate already requests.
    // formal/tab-session `Observe`, `Switch(f)`, `NewSession` (findings F1, F2; CORRESPONDENCE A5).
    fn observe(
        &mut self,
        command: &CommandInfo,
        response: &str,
        guest: bool,
    ) -> Result<bool, Fault> {
        #[derive(Deserialize)]
        struct Response<'a> {
            success: Option<bool>,
            #[serde(borrow)]
            command: Option<&'a RawValue>,
            #[serde(borrow)]
            data: Option<&'a RawValue>,
        }
        let Ok(response) = serde_json::from_str::<Response>(response) else {
            if !guest && command.ty == "get_state" && guest_state::unclaimed_reference(response) {
                return Err(Fault::new(
                    "invalid_guest_state",
                    "Stock reported a reserved session.",
                ));
            }
            return Ok(false);
        };
        if response.success != Some(true) {
            return Ok(false);
        }
        if command.ty == "get_state" {
            use std::collections::BTreeMap;
            let Some(raw) = response.data else {
                return Ok(false);
            };
            // Like JSON.parse, duplicate keys keep the last value; arrays have no named identity fields.
            let fields = match raw.get().as_bytes().first() {
                Some(b'{') => {
                    let Ok(map) = serde_json::from_str::<BTreeMap<String, &RawValue>>(raw.get())
                    else {
                        return Ok(false);
                    };
                    map
                }
                Some(b'[') => Default::default(),
                _ => return Ok(false),
            };
            let text = |key: &str| serde_json::from_str::<String>(fields.get(key)?.get()).ok();
            let next = Identity {
                session_id: text("sessionId"),
                session_file: text("sessionFile"),
                session_name: text("sessionName"),
                guest_project: guest
                    .then(|| (text("cwd").unwrap_or_default(), text("openedBySession"))),
            };
            if !guest
                && let Some(fault) = [next.session_file.as_deref(), next.session_id.as_deref()]
                    .into_iter()
                    .flatten()
                    .find_map(guest_state::refusal)
            {
                return Err(fault);
            }
            // The tab is on that session now: every later spawn reopens it, or starts a new one while stock has not
            // written it (`session_open`). Only then is the tab no longer new: an omp that crashes after `ready` but
            // before this answer must not leave the next spawn to stock's autoResume (formal/tab-session F1).
            let file = next.session_file.clone();
            self.handoff
                .identity(&(next.session_id.clone(), next.session_file.clone()));
            self.set_session(Some(next));
            if let Some(file) = file {
                self.set_tab_session(Some(file), false);
            }
            return Ok(response
                .command
                .is_some_and(|ty| ty.get() == "\"get_state\""));
        } else if SESSION_CHANGING_COMMANDS.contains(&command.ty.as_str()) {
            self.set_session(None);
            self.run_messages.clear();
            // Stock's answer names no file, and the next get_state may come after a crash: the tab is on the session it
            // asked for, or on a new one stock has not named yet (formal/tab-session F2). A fork, branch or handoff
            // keeps the session it came from until get_state names the copy (formal/tab-session CORRESPONDENCE A5).
            let cancelled = response
                .data
                .and_then(|data| serde_json::from_str::<Value>(data.get()).ok())
                .as_ref()
                .and_then(|data| data.get("cancelled"))
                .is_some_and(|cancelled| cancelled == &Value::Bool(true));
            if cancelled {
                return Ok(false);
            }
            if matches!(command.ty.as_str(), "switch_session" | "new_session") {
                self.agent.home_privacy = Default::default();
            }
            if command.ty == "switch_session"
                && let Some(path) = &command.session_path
            {
                self.set_tab_session(Some(path.clone()), false);
            } else if command.ty == "new_session" {
                self.set_tab_session(None, true);
            }
        } else if command.ty == "set_session_name"
            && let Some(name) = &command.name
        {
            // Stock's RPC rename answers without the `session_info_update` a rename inside omp sends. Every rename of
            // the live session ends here (the sidebar's, the title bar's, a paired computer's), so this is
            // where the tab, its windows and a paired computer viewing it learn the name.
            let frame = json!({ "type": "session_info_update", "title": js_trim(name) });
            self.route_frame(value_frame(&frame), None);
        }
        Ok(false)
    }

    // ---- ready ----------------------------------------------------------------------------------------------------

    // formal/tab-session `Ready`: a new tab is no longer new only once `get_state` names its session, not here.
    fn handle_ready(&mut self, ready: &Value) {
        self.booted = true;
        let model_fallback = self.boot_model_fallback.take();
        self.no_model_boot = None;
        // Negotiation settles after this frame — and when the sidecar dies on boot, `cleanup` drops the pending
        // command on a generation that is already gone. Unguarded, that announced "ready" and zeroed the restart
        // counter, so a broken binary respawned forever behind a healthy UI. Stay on v1 when an older/malformed sidecar
        // omits the negotiation fields or advertises limits this decoder cannot safely honor.
        let generation = self.generation;
        let v2 = supports_v2(ready);
        // The extension listens before omp prints `ready`; connecting first means GUI-side commands can use the bridge
        // from the first renderer request.
        let connect = if self.bridge_enabled {
            self.running.as_ref().map(|running| running.bridge.clone())
        } else {
            None
        };
        self.ready = Some(ReadyProgress {
            generation,
            bridge_settled: connect.is_none(),
            negotiated: if v2 { None } else { Some(false) },
            announced: false,
            model_fallback,
        });
        if let Some(bridge) = connect {
            let inbox = self.inbox.clone();
            tokio::spawn(async move {
                let result = bridge.connect(CONNECT_TIMEOUT).await;
                let _ = inbox.send(Msg::BridgeConnected { generation, result });
            });
        }
        if v2 {
            let wait = self
                .tuning
                .negotiate_timeout_ms
                .map_or(COMMAND_TIMEOUT, Duration::from_millis);
            let id = self.internal(
                json!({ "type": "negotiate_protocol", "protocolVersion": 2 }),
                Waiter::Negotiate(generation),
                Some(wait),
            );
            if let Some(id) = id {
                let inbox = self.inbox.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(wait).await;
                    let _ = inbox.send(Msg::NegotiateTimeout { generation, id });
                });
            }
        }
        self.try_announce();
    }

    fn after_negotiate(&mut self, generation: u64, answered: bool) {
        let Some(ready) = self.ready.as_mut() else {
            return;
        };
        if ready.generation != generation || ready.negotiated.is_some() {
            return;
        }
        ready.negotiated = Some(answered);
        let live = self.is_live(generation) && self.running.is_some();
        if answered && live {
            let events = self.event_filter.clone();
            self.internal(
                json!({ "type": "set_event_filter", "events": events }),
                Waiter::Ignore,
                Some(COMMAND_TIMEOUT),
            );
            // Opt into upstream's `ask` protocol — the GUI renders ask dialogs.
            self.internal(
                json!({ "type": "set_ask_dialog", "enabled": true }),
                Waiter::Ignore,
                Some(COMMAND_TIMEOUT),
            );
        }
        // GUI-executed tools: main's launch answer named the set that is on. They go before `get_state`, the omp's
        // first answer, after which the tab reads ready. A negotiation that timed out (an omp starting slowly under
        // load) registers them too: they are no part of the protocol, and a tab without them reads ready with no
        // Momo control tools until its omp restarts (13 Nov 2026: a coordinating session lost every `momo_*`
        // tool for an hour).
        if live && let Some(tools) = self.host_tools.clone() {
            self.internal(
                json!({ "type": "set_host_tools", "tools": tools }),
                Waiter::Ignore,
                Some(COMMAND_TIMEOUT),
            );
        }
        self.try_announce();
    }

    fn on_negotiate_timeout(&mut self, generation: u64, id: &str) {
        let Some(running) = self.running.as_mut() else {
            return;
        };
        let Some(at) = running.pending.iter().position(|pending| pending.id == id) else {
            return;
        };
        if matches!(running.pending[at].waiter, Waiter::Negotiate(_)) {
            running.pending.remove(at);
            self.after_negotiate(generation, false);
        }
    }

    fn on_bridge_connected(&mut self, generation: u64, result: Result<(), String>) {
        if let Some(ready) = self
            .ready
            .as_mut()
            .filter(|ready| ready.generation == generation)
        {
            ready.bridge_settled = true;
        }
        match result {
            Ok(()) => {
                if self.is_live(generation) {
                    if let Some(run) = &self.running
                        && let Some(proof) = &run.item_bridge_proof
                    {
                        let bridge = run.bridge.clone();
                        let params = serde_json::value::to_raw_value(proof).ok();
                        tokio::spawn(async move {
                            let _ = bridge
                                .request("item_work.attach", params, Some(COMMAND_TIMEOUT))
                                .await;
                        });
                    }
                    self.emit("sidecar.bridgeState", json!({ "connected": true }));
                }
            }
            Err(error) => {
                eprintln!("[sidecar] gui-bridge unavailable: {error}");
                if self.is_live(generation) {
                    self.emit(
                        "sidecar.bridgeState",
                        json!({ "connected": false, "error": error }),
                    );
                }
            }
        }
        self.try_announce();
    }

    /// Once the bridge settled and the protocol is negotiated, asks omp's first answer.
    fn try_announce(&mut self) {
        let Some(ready) = self.ready.as_mut() else {
            return;
        };
        if ready.announced || !ready.bridge_settled || ready.negotiated.is_none() {
            return;
        }
        ready.announced = true;
        let generation = ready.generation;
        if !self.is_live(generation) {
            return;
        }
        // The omp's first answer: `get_state`, the command a stalled omp never answered. Only an omp that answered
        // reads `ready`, and its place in the start queue goes to the next start. No deadline: a slow omp is waited for,
        // and its exit or a stop drops the request.
        self.internal(
            json!({ "type": "get_state" }),
            Waiter::Answered(generation),
            None,
        );
    }

    fn after_answered(&mut self, generation: u64) {
        if !self.is_live(generation) {
            return;
        }
        self.slow_epoch += 1;
        self.slow = false;
        if let Some(slot) = self.release_slot.take() {
            slot.release();
        }
        let model_fallback = self
            .ready
            .as_ref()
            .filter(|ready| ready.generation == generation)
            .and_then(|ready| ready.model_fallback.clone());
        let gate = std::mem::take(&mut self.start_gate);
        let connected = self
            .running
            .as_ref()
            .is_some_and(|running| running.bridge.connected());
        if gate && connected {
            let ask = self.ask(Ask::Gate {
                generation,
                model_fallback,
            });
            self.emit("sidecar.gateAsk", json!({ "ask": ask }));
            return;
        }
        self.finish_ready(model_fallback);
    }

    // formal/tab-session `GateMove`: the tab's session begins in the worktree, a new one.
    fn on_gated(&mut self, ask: u64, cwd: Option<String>) {
        let Some(Ask::Gate {
            generation,
            model_fallback,
        }) = self.answered(ask)
        else {
            return;
        };
        if self.disposed || !self.is_live(generation) {
            return;
        }
        if let Some(cwd) = cwd.filter(|cwd| !cwd.is_empty()) {
            // The tab's session begins in `cwd`: a fresh one, never an autoResume.
            self.set_tab_session(self.session_path.clone(), true);
            self.restart(Some(cwd), None);
            return;
        }
        self.finish_ready(model_fallback);
    }

    fn finish_ready(&mut self, model_fallback: Option<String>) {
        self.set_status(
            "ready",
            Detail {
                model_fallback,
                ..Detail::default()
            },
        );
        self.restart_count = 0;
    }

    // ---- stderr, exit, restart ------------------------------------------------------------------------------------

    fn on_stderr(&mut self, spawn_id: u64, text: &str) {
        // omp colors fatal lines; the tail feeds UI text and the boot-failure parsers.
        let stripped = strip_vt_control_characters(text);
        let text = js_trim(&stripped);
        if text.is_empty() {
            return;
        }
        if spawn_id == self.spawn_counter {
            for line in text.split('\n') {
                self.last_stderr.push(line.to_owned());
                if self.last_stderr.len() > STDERR_TAIL_LINES {
                    self.last_stderr.remove(0);
                }
            }
            // A slow start shows what omp is saying while the tab waits for it.
            if self.slow {
                self.show_slow();
            }
        }
        self.emit("sidecar.stderr", json!({ "text": text }));
    }

    // formal/tab-session `Crash`: a non-zero exit, then `attempt_restart` spawns again on the same state.
    fn on_child_exit(&mut self, spawn_id: u64, exit: Exit) {
        let Some(running) = self
            .running
            .as_ref()
            .filter(|running| running.spawn_id == spawn_id)
        else {
            return;
        };
        let (pid, mut drained) = (running.proc.pid, running.drained.clone());
        self.cleanup();
        self.emit("sidecar.exited", json!({ "pid": pid }));
        if self.disposed {
            return;
        }
        if exit.code == Some(0) {
            self.set_status("exited", Detail::message("Normal shutdown"));
            return;
        }
        if exit.code == Some(WINDOWS_SESSION_END_EXIT_CODE) {
            self.set_status(
                "exited",
                Detail {
                    message: Some("The Windows session ended".into()),
                    session_ended: true,
                    ..Detail::default()
                },
            );
            return;
        }
        // `exit` can fire before stderr has drained, and the boot-failure parsers read it; a restart() meanwhile
        // advances the generation.
        let (generation, inbox, wait) = (self.generation, self.inbox.clone(), self.stderr_drain);
        let reason = exit_reason(&exit);
        tokio::spawn(async move {
            let _ = tokio::time::timeout(wait, drained.wait_for(|drained| *drained)).await;
            let _ = inbox.send(Msg::Drained { generation, reason });
        });
    }

    /// A spawn that died before `ready` because its saved session model could not be restored would fail identically on
    /// every retry (main reads the stderr): one `--model @default` respawn outside the crash budget. Stock omp exits
    /// before `ready` when no model has credentials, and would on every retry: one respawn with an explicit catalog
    /// model outside the crash budget. A spawn that already carried it falls through to the crash-loop path.
    fn on_drained(&mut self, generation: u64, reason: String) {
        if !self.is_live(generation) {
            return;
        }
        if self.booted || (self.boot_model_fallback.is_some() && self.no_model_boot.is_some()) {
            self.attempt_restart(&reason);
            return;
        }
        let stderr = self.last_stderr.join("\n");
        let ask = self.ask(Ask::Exit { generation, reason });
        if let Some(host) = self.desktop.clone() {
            let fallback = self.boot_model_fallback.is_some();
            let boot = self.no_model_boot.is_some();
            self.answer_desktop(async move {
                Msg::ExitPlan {
                    ask,
                    plan: host.exit_plan(stderr, fallback, boot).await,
                }
            });
            return;
        }
        self.emit(
            "sidecar.exit",
            json!({
                "ask": ask,
                "stderr": stderr,
                "booted": self.booted,
                "fallbackArmed": self.boot_model_fallback.is_some(),
                "noModelArmed": self.no_model_boot.is_some(),
            }),
        );
    }

    fn on_exit_plan(&mut self, ask: u64, plan: Plan) {
        let Some(Ask::Exit { generation, reason }) = self.answered(ask) else {
            return;
        };
        if !self.is_live(generation) {
            return;
        }
        match plan {
            Plan::Fallback { fallback } if !self.booted && self.boot_model_fallback.is_none() => {
                eprintln!(
                    "[sidecar] session model {fallback} unavailable at boot — resuming on the default model"
                );
                self.boot_model_fallback = Some(fallback);
                self.spawn();
            }
            Plan::BootModel { boot_model } if !self.booted && self.no_model_boot.is_none() => {
                eprintln!(
                    "[sidecar] omp has no usable model — booting on {boot_model} so onboarding can connect one"
                );
                self.no_model_boot = Some(boot_model);
                self.spawn();
            }
            // Main could not resolve a model: the tab stays as it is (the TypeScript left it there too).
            Plan::Word(word) if word == "none" => {}
            _ => self.attempt_restart(&reason),
        }
    }

    // formal/tab-session `Crash`: the restart timer calls `spawn` on the same session state.
    fn attempt_restart(&mut self, reason: &str) {
        self.revoke_bot();
        // The exit code alone is never the diagnosis; the spawn's stderr carries it.
        let excerpt = stderr_excerpt(&self.last_stderr);
        let detail = if excerpt.is_empty() {
            reason.to_owned()
        } else {
            format!("{reason} — {excerpt}")
        };
        let exhausted = self.restart_count >= MAX_RESTART_ATTEMPTS;
        let attempt = if exhausted {
            MAX_RESTART_ATTEMPTS
        } else {
            self.restart_count + 1
        };
        self.emit(
            "sidecar.failure",
            json!({ "report": {
                "reason": detail, "attempt": attempt, "maxAttempts": MAX_RESTART_ATTEMPTS,
                "stderr": self.last_stderr, "cwd": self.cwd,
            } }),
        );
        let progress = Some((attempt, MAX_RESTART_ATTEMPTS));
        if exhausted {
            self.set_status(
                "error",
                Detail {
                    message: Some(detail),
                    restart: progress,
                    ..Detail::default()
                },
            );
            return;
        }
        let delay = self.tuning.restart_delays_ms.as_ref().map_or_else(
            || restart_delay(attempt),
            |delays| {
                let at = (attempt as usize).saturating_sub(1);
                Duration::from_millis(delays.get(at).or(delays.last()).copied().unwrap_or(4000))
            },
        );
        self.restart_count = attempt;
        self.set_status(
            "restarting",
            Detail {
                message: Some(detail),
                restart: progress,
                ..Detail::default()
            },
        );
        self.restart_epoch += 1;
        let (epoch, inbox) = (self.restart_epoch, self.inbox.clone());
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let _ = inbox.send(Msg::RestartTimer { epoch });
        });
    }

    // ---- slow ---------------------------------------------------------------------------------------------------

    /// The started omp has not answered after `start_slow` (8 Nov 2026: a relaunch's omps went silent after their model
    /// discovery; 9 Nov 2026: every new omp of a MacBook stayed silent past 45 s, its stderr empty). It keeps running and
    /// is waited for: its place in the start queue goes to the next tab, and the tab reads `starting` with `slow` and the
    /// omp's stderr tail, or its own log's when stderr is empty, until it answers (`ready`), exits (the crash path) or
    /// the person restarts it. The log line also says whether omp printed `ready` and which commands it holds.
    fn start_is_slow(&mut self, generation: u64) {
        self.slow_epoch += 1;
        if let Some(slot) = self.release_slot.take() {
            slot.release();
        }
        self.slow = true;
        let pid = self.running.as_ref().and_then(|running| running.proc.pid);
        match pid {
            Some(pid) => {
                let ask = self.ask(Ask::Slow { generation });
                if let Some(host) = self.desktop.clone() {
                    let spawned = self.spawned_at_ms;
                    self.answer_desktop(async move {
                        Msg::SlowLog {
                            ask,
                            lines: host.log(pid, spawned).await,
                        }
                    });
                    return;
                }
                self.emit(
                    "sidecar.slow",
                    json!({ "ask": ask, "pid": pid, "spawnedAt": self.spawned_at_ms }),
                );
            }
            None => self.slow_report(generation, Vec::new()),
        }
    }

    fn on_slow_log(&mut self, ask: u64, lines: Vec<String>) {
        if let Some(Ask::Slow { generation }) = self.answered(ask) {
            self.slow_report(generation, lines);
        }
    }

    fn slow_report(&mut self, generation: u64, lines: Vec<String>) {
        if !self.is_live(generation) || !self.slow {
            return;
        }
        self.slow_log = lines.clone();
        let unanswered = self.unanswered();
        self.emit(
            "sidecar.slowReport",
            json!({ "report": {
                "waitedMs": self.start_slow.as_millis() as u64, "stderr": self.last_stderr, "ompLog": lines,
                "ready": self.booted, "unanswered": unanswered, "cwd": self.cwd,
            } }),
        );
        self.show_slow();
    }

    fn show_slow(&mut self) {
        let joined = self.last_stderr.join("\n");
        let mut tail = js_trim(&joined).to_owned();
        if tail.is_empty() {
            tail = self.slow_log.join("\n");
        }
        self.set_status(
            "starting",
            Detail {
                slow: true,
                message: (!tail.is_empty()).then_some(tail),
                ..Detail::default()
            },
        );
    }

    /// The types of the stock commands omp has not answered yet, oldest first (a timed-out one is no longer asked).
    fn unanswered(&self) -> Vec<String> {
        let now = Instant::now();
        self.running.as_ref().map_or_else(Vec::new, |running| {
            running
                .pending
                .iter()
                .filter(|pending| pending.deadline.is_none_or(|deadline| now < deadline))
                .map(|pending| pending.command.ty.clone())
                .collect()
        })
    }

    // ---- stopping -------------------------------------------------------------------------------------------------

    /// Tears the spawn cycle down. Any async continuation of the current cycle (pending negotiation) is stale from here
    /// on, even before the replacement spawns. Returns the omp that was running, for its stop.
    fn cleanup(&mut self) -> Option<Running> {
        // Main drops what the lane sent before the command that tears this down: nothing after leans on it.
        self.revoke_bot();
        #[cfg(any(test, feature = "test-support"))]
        {
            self.guest_probe = None;
        }
        if let Some(guest) = self.wsl_active.take() {
            let done = guest.stop();
            self.exiting.push(Stopping {
                exited: done.clone(),
                done,
            });
        }
        self.stream.reset();
        self.omp_turn_active = false;
        self.omp_live.clear_turn();
        self.omp_effort = None;
        self.generation += 1;
        self.slow_epoch += 1;
        self.slow = false;
        if let Some(slot) = self.release_slot.take() {
            slot.release();
        }
        self.ready = None;
        self.release_held();
        self.run_messages.clear();
        let mut running = self.running.take();
        if let Some(running) = running.as_ref() {
            // R14: The answer of a native request that owns the handoff dies with its omp: settled as lost.
            let lost: Vec<handoff::Key> = running
                .pending
                .iter()
                .map(|p| handoff::Key::Stock {
                    spawn: running.spawn_id,
                    id: p.id.clone(),
                })
                .filter(|key| self.handoff.owns(key))
                .collect();
            for key in lost {
                self.handoff_lost(key);
            }
        }
        if let Some(running) = running.as_mut() {
            // From here the omp's queue is no longer stock's to clear: whatever it held is offered to the tab.
            held_queue::release(
                self.held_queue_file.as_deref(),
                &held_queue::spawn_owner(&self.tab, running.spawn_id),
                now_ms(),
            );
            for pending in running.pending.drain(..) {
                match pending.waiter {
                    Waiter::Caller(caller) => caller.fail(disconnected()),
                    Waiter::SetModel {
                        reply,
                        prev_model,
                        prev_sub_provider,
                        ..
                    } => {
                        self.agent.model = prev_model;
                        self.agent.sub_provider = prev_sub_provider;
                        let _ = reply.send(Err(disconnected()));
                    }
                    _ => {}
                }
            }
            running.bridge.close();
            if let Some(address) = running.bridge_address.take() {
                remove_address(&address);
            }
        }
        running
    }

    /// Stops the omp (`stopOmp`): the next spawn of this tab waits for its exit.
    fn stop_proc(&mut self, proc: &Arc<Proc>, stdin_grace: Duration) {
        let done = proc.stop(stdin_grace);
        self.exiting.push(Stopping {
            done,
            exited: proc.exited.clone(),
        });
    }

    fn stop_child(&mut self, stdin_grace: Option<Duration>) {
        self.restart_epoch += 1;
        if let Some(running) = self.cleanup() {
            self.stop_proc(&running.proc, stdin_grace.unwrap_or(Duration::ZERO));
        }
    }

    /// Stop the tab's omp and start it again: in `cwd` when given (a session there, `resume_session_path` or a new
    /// one), else on `resume_session_path` or the session the tab is on.
    // formal/tab-session `Restart`, `Open(f)`, `Move`: synchronous in the lane: kill, state, start.
    fn restart(&mut self, cwd: Option<String>, resume_session_path: Option<String>) {
        self.stop_child(None);
        if self.wsl_project.is_some()
            && self.on_reserved_session()
            && resume_session_path
                .as_ref()
                .is_some_and(|p| Some(p) != self.session_path.as_ref())
        {
            self.set_status(
                "error",
                Detail::message("A WSL session must reopen its assigned conversation.".to_owned()),
            );
            return;
        }
        let pinned = self.on_reserved_session()
            && resume_session_path
                .as_ref()
                .is_none_or(|path| Some(path) == self.session_path.as_ref());
        let cwd = cwd.filter(|cwd| !pinned && !cwd.is_empty());
        let moved = cwd.is_some();
        if let Some(cwd) = cwd {
            if let Some(handle) = &mut self.agent.resume_handle
                && resume_session_path.as_deref() == Some(&handle.native_id)
            {
                handle.cwd = Some(cwd.clone().into());
            }
            self.cwd = cwd;
        }
        let path = resume_session_path.or_else(|| {
            if moved {
                None
            } else {
                self.session_path.clone()
            }
        });
        // R14: A restart onto another conversation (another file, or a new one in another cwd) is a committed session
        // change: the handoff staged for the previous one is gone. A restart on the same session keeps it.
        if moved || path != self.session_path {
            self.handoff.commit();
        }
        self.set_tab_session(path, self.is_new);
        self.boot_model_fallback = None;
        self.no_model_boot = None;
        self.restart_count = 0;
        self.start();
    }

    /// Stop the omp of an idle tab and read `asleep`, as a restored tab reads before its first start: the pool restarts
    /// it on its session file when it is shown or messaged (`idle-release.ts`). The omp stops as a restart stops it,
    /// and retained lane buffers are freed while `session_path` and `cwd` stay preserved for transparent wake.
    fn sleep(&mut self, reply: oneshot::Sender<Result<(), Fault>>) {
        if self.disposed {
            let _ = reply.send(Ok(()));
            return;
        }
        if !self.agent.is_omp() {
            if !self.agent.may_sleep() {
                let _ = reply.send(Err(Fault::new(
                    "busy",
                    "The session still has work pending.",
                )));
                return;
            }
            if self.agent.active.is_some() {
                self.after_checkpoint = Some(Vec::new());
                self.restart_count = 0;
                let withdrawn =
                    self.agent
                        .hibernate(self.generation, self.inbox.clone(), Some(reply));
                self.emit_agent_frames(&withdrawn);
            } else {
                if self.status != "asleep" {
                    self.set_status("asleep", Detail::default());
                }
                let _ = reply.send(Ok(()));
            }
            return;
        }
        if self.running.is_none()
            && self.wsl_active.is_none()
            && !(self.wsl_project.is_some() && self.status == "starting")
        {
            let _ = reply.send(Ok(()));
            return;
        }
        self.sleep_omp();
        let _ = reply.send(Ok(()));
    }

    fn sleep_omp(&mut self) {
        self.stop_child(None);
        self.last_stderr.clear();
        self.last_stderr.shrink_to_fit();
        self.slow_log.clear();
        self.slow_log.shrink_to_fit();
        self.run_messages.clear();
        self.run_messages.shrink_to_fit();
        self.restart_count = 0;
        self.set_status("asleep", Detail::default());
    }

    /// Transparently wake a hibernated (`asleep`) lane on its preserved session handle (`session_path`, `cwd`).
    /// Idempotent when already starting, ready, or disposed.
    fn wake(&mut self) -> WakeResult {
        let can_wake = !self.disposed
            && !self.quit
            && self.status == "asleep"
            && self.running.is_none()
            && self.agent.active.is_none();
        if can_wake {
            self.start();
        }
        WakeResult {
            woke: can_wake && self.status != "error",
            status: self.status,
            session_path: self.session_path.clone(),
            cwd: self.cwd.clone(),
            backend: (!self.agent.is_omp()).then_some(self.agent.backend),
            resume_handle: self.agent.resume_handle.clone(),
        }
    }

    // Idle is a runtime state. Only the board can confirm completion.
    fn scratch_can_close(&self) -> bool {
        if !self
            .agent
            .control_env
            .contains_key(crate::agent::worker_scratch::ENV)
        {
            return false;
        }
        if self.item_worker_peer.is_some() {
            return false;
        }
        let Some(file) = self.items_file.as_deref() else {
            // Standalone lanes without an item journal have no board assignment.
            return self.item_worker_tab.is_none();
        };
        let Some(session) = self.session_path.as_deref().or_else(|| {
            self.agent
                .resume_handle
                .as_ref()
                .map(|h| h.native_id.as_str())
        }) else {
            return false;
        };
        let Some(control) = crate::agentctl::service::for_items_file(file.as_ref()) else {
            return false;
        };
        let items = control.items();
        let mut bindings = items.worked_for(session);
        matches!(bindings.next(), Some((_, true))) && bindings.all(|(_, finished)| finished)
    }

    // formal/session-processes `Close`: the tab's tag ends only after the omps it stopped have exited.
    fn dispose(&mut self, stdin_grace: Duration) {
        // Quit also releases the window's tabs. Their saved conversations
        // survive stopAll and the core's final Shutdown.
        self.agent
            .remove_scratch_on_drop(!self.quit && !self.is_busy() && self.scratch_can_close());
        self.disposed = true;
        // A title request still on its way stops with its tab, its throwaway session too.
        self.agent.cancel_title();
        self.suggest.cancel();
        self.stop_agent();
        // Stock omp emits `session_shutdown` (ai-memory's `session-end` hook, which makes the handoff) only when its stdin
        // ends; SIGTERM kills it before. With a grace period its stdin closes first.
        self.stop_child(Some(stdin_grace));
        self.quiet = true;
        self.when_all_exited();
    }

    /// Close the tab's tag only once its children and native adapters have finished cleanup.
    fn when_all_exited(&mut self) {
        self.prune_exiting();
        let exits: Vec<_> = self
            .exiting
            .iter()
            .map(|stopping| stopping.done.clone())
            .chain(self.agent.stopping.iter().cloned())
            .collect();
        let inbox = self.inbox.clone();
        tokio::spawn(async move {
            wait_all(exits).await;
            let _ = inbox.send(Msg::AllExited);
        });
    }

    fn on_all_exited(&mut self) -> bool {
        if !self.disposed {
            return false;
        }
        // A start may already have sent its result before disposal revoked it.
        // Its unattached adapter then joined the stops after the first snapshot.
        if self
            .agent
            .stopping
            .iter()
            .any(|done| !*done.borrow() && done.has_changed().is_ok())
        {
            self.when_all_exited();
            return false;
        }
        let result = self.wsl_exit.as_ref().map_or_else(
            || json!({}),
            |proof| json!({"wslStopConfirmed":*proof.borrow()}),
        );
        self.emit_always("sidecar.disposed", result);
        true
    }

    /// The quit (`sidecar.stopAll`) or the core's own end (`end`): every omp of the tab is stopped as a stop stops it,
    /// and the tab starts nothing again.
    fn stop_all(&mut self, end: bool) -> Stopped {
        self.quit = true;
        self.agent.remove_scratch_on_drop(false);
        self.agent.cancel_title();
        self.suggest.cancel();
        self.stop_agent();
        self.restart_epoch += 1;
        self.prune_exiting();
        let mut told = u32::try_from(
            self.exiting
                .iter()
                .filter(|stopping| !*stopping.exited.borrow())
                .count(),
        )
        .unwrap_or(u32::MAX);
        if self.wsl_active.is_some() {
            told += 1;
        }
        if let Some(running) = self.cleanup() {
            if running.proc.running() {
                told += 1;
            }
            self.stop_proc(&running.proc, Duration::ZERO);
        }
        if end {
            self.disposed = true;
            self.quiet = true;
            self.when_all_exited();
        }
        self.prune_exiting();
        Stopped {
            told,
            done: self
                .exiting
                .iter()
                .map(|stopping| stopping.done.clone())
                .chain(self.agent.stopping.iter().cloned())
                .collect(),
        }
    }
}

/// Whether the backend's `next` handle moves the chat off `old` (its bot's home and sessions, the work items that
/// name it go along): a Momo-named id the provider has named, or a conversation the provider continues in a new one
/// (one of `continued`, [`crate::agent::ResumeHandle::CONTINUES_KEY`]). Another id is another conversation.
fn moves_conversation(
    old: &crate::agent::ResumeHandle,
    next: &crate::agent::ResumeHandle,
    continued: &[String],
) -> bool {
    old.backend == next.backend
        && old.native_id != next.native_id
        && (crate::agent::journal::is_pending_native_id(&old.native_id)
            || continued.contains(&old.native_id))
}

/// A frame made from a JSON value.
fn value_frame(value: &Value) -> Decoded {
    Decoded::from_value(value.clone(), Vec::new())
}

/// Resolves once every exit has come (or its sender is gone).
pub async fn wait_all(exits: Vec<watch::Receiver<bool>>) {
    for mut exit in exits {
        let _ = exit.wait_for(|done| *done).await;
    }
}

/// A numbered exit waiter needs the actual process proof. Drop all other outstanding
/// requests without dispatching work on the retired lane.
async fn drain_closed_inbox(
    exit_confirmed: bool,
    mut poll_recv: impl FnMut(&mut std::task::Context<'_>) -> std::task::Poll<Option<Msg>>,
) {
    while let Some(message) = std::future::poll_fn(&mut poll_recv).await {
        if let Msg::Seq(_, command) = message {
            command.refuse_with(exit_confirmed);
        }
    }
}

#[cfg(test)]
mod conversation_move_tests {
    use super::codex_r10_lane_tests::bare_lane;
    use super::*;
    use crate::agent::{ProviderCliKind, ResumeHandle, TurnFinishReason};

    #[tokio::test]
    async fn home_learning_privacy_follows_account_and_backend_moves_but_not_a_new_chat() {
        use crate::agentctl::service::home_repo::tests::Fixture;
        use crate::sidecar::agent_lane::CommittedAccountSwitch;

        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let mut missed = Vec::new();
        for (name, target) in [
            ("privacy-switch", backend),
            (
                "privacy-rotation",
                BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            ),
        ] {
            let fixture = Fixture::new().await;
            let (control, _) = fixture.owner();
            let mut old = ResumeHandle::new(backend, format!("{name}-old"));
            old.set_account_id("first");
            let tab = Fixture::name_session(&control, &old, 1, 1);
            let previous = control.home_turn(&tab).unwrap();
            previous.session_private(Some(true)).unwrap();
            let _registration = Fixture::register_lane(&control, tab, name);
            let (inbox, _rx) = mpsc::unbounded_channel();
            let (events, _tx, _frames) = Events::capture();
            let mut lane = bare_lane(
                name,
                inbox,
                events,
                AgentBackend::new(backend, None, None, Some(old)),
            );
            lane.agent.account_id = Some("first".into());
            if target == backend {
                lane.agent.commit_switch(
                    CommittedAccountSwitch {
                        account_id: "second".into(),
                        backend,
                        model: "model".into(),
                        sub_provider: None,
                        isolated_env: Default::default(),
                        direct_api: None,
                    },
                    None,
                );
            } else {
                lane.agent
                    .apply_selection(
                        "second".into(),
                        target,
                        "model".into(),
                        None,
                        Default::default(),
                        None,
                    )
                    .unwrap();
                assert!(lane.agent.switched_from.is_none());
            }
            lane.adopt_native_handle(
                crate::agent::journal::new_pending_handle(target).unwrap(),
                None,
            );
            lane.adopt_native_handle(ResumeHandle::new(target, format!("{name}-named")), None);
            let named =
                Fixture::name_session(&control, lane.agent.resume_handle.as_ref().unwrap(), 3, 2);
            let next = control.home_turn(&named).unwrap();
            if !next.session_private(None).unwrap() {
                missed.push(name);
            }
            next.session_private(Some(false)).unwrap();
            assert!(previous.session_private(None).unwrap());
            next.session_private(Some(true)).unwrap();
            lane.agent.begin_new_session().unwrap();
            lane.adopt_native_handle(ResumeHandle::new(target, format!("{name}-fresh")), None);
            let fresh =
                Fixture::name_session(&control, lane.agent.resume_handle.as_ref().unwrap(), 4, 3);
            assert!(
                !control
                    .home_turn(&fresh)
                    .unwrap()
                    .session_private(None)
                    .unwrap()
            );
        }
        assert!(missed.is_empty(), "{missed:?}");
    }

    #[test]
    fn a_committed_account_switch_moves_the_same_chat_once_without_resuming_the_old_thread() {
        use crate::sidecar::agent_lane::CommittedAccountSwitch;
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let (inbox, _rx) = mpsc::unbounded_channel();
        let (events, _tx, _frames) = Events::capture();
        let mut old = ResumeHandle::new(backend, "old-thread");
        old.set_account_id("first");
        let mut lane = bare_lane(
            "account-switch",
            inbox,
            events,
            AgentBackend::new(backend, None, None, Some(old)),
        );
        lane.agent.account_id = Some("first".into());
        let switch = |account: &str| CommittedAccountSwitch {
            account_id: account.into(),
            backend,
            model: "model".into(),
            sub_provider: None,
            isolated_env: Default::default(),
            direct_api: None,
        };
        lane.agent.commit_switch(switch("second"), None);
        assert!(lane.agent.resume_handle.is_none());
        let switched =
            lane.adopt_native_handle(ResumeHandle::new(backend, "momo-pending-next"), None);
        let handle: ResumeHandle =
            serde_json::from_value(switched["resumeHandle"].clone()).unwrap();
        assert_eq!(handle.account_id(), Some("second"));
        assert_eq!(switched["movedFrom"], "old-thread");
        assert!(switched["resumeHandle"].get("continuedFromId").is_none());
        let named = lane.adopt_native_handle(ResumeHandle::new(backend, "new-thread"), None);
        assert_eq!(named["movedFrom"], "momo-pending-next");
        assert!(named["resumeHandle"].get("continuedFromId").is_none());
        let same = lane.adopt_native_handle(ResumeHandle::new(backend, "new-thread"), None);
        assert!(same.get("movedFrom").is_none());
        lane.agent.commit_switch(switch("third"), None);
        lane.agent.begin_new_session().unwrap();
        let fresh = lane.adopt_native_handle(ResumeHandle::new(backend, "explicit-new-chat"), None);
        assert!(fresh.get("movedFrom").is_none());
    }

    fn agy_handle(native: &str, continued: Option<&str>) -> ResumeHandle {
        let mut handle =
            ResumeHandle::new(BackendId::ProviderCli(ProviderCliKind::Antigravity), native);
        if let Some(ids) = continued {
            handle
                .metadata
                .insert(ResumeHandle::CONTINUES_KEY.into(), ids.into());
        }
        handle
    }

    /// A chat whose agy conversation was over the media limit goes on in a new one: its bot home and work items follow
    /// it there, as for a pending id agy named, from any conversation the new one continues; the marker never stays on
    /// the saved handle.
    #[test]
    fn agy_media_continuation_moves_the_chat_like_a_named_pending_id() {
        let pending = crate::agent::backends::antigravity::new_pending_conversation().unwrap();
        let old = agy_handle("conv-full", None);
        let mut next = agy_handle("conv-new", Some("conv-full"));
        let continued = next.take_continued();
        assert_eq!(continued, ["conv-full"]);
        assert!(!next.metadata.contains_key(ResumeHandle::CONTINUES_KEY));
        assert!(moves_conversation(&old, &next, &continued));
        assert!(moves_conversation(&pending, &next, &[]));
        // A conversation continued twice before the lane heard of the first: either one moves.
        let mut twice = agy_handle("conv-newer", Some("conv-full conv-new"));
        let continued = twice.take_continued();
        assert_eq!(continued, ["conv-full", "conv-new"]);
        assert!(moves_conversation(&old, &twice, &continued));
        assert!(moves_conversation(&next, &twice, &continued));
        // Another conversation, the same one, a stale marker or another backend move nothing.
        let full = || vec!["conv-full".to_owned()];
        assert!(!moves_conversation(&old, &next, &[]));
        assert!(!moves_conversation(&old, &old, &full()));
        assert!(!moves_conversation(&old, &next, &["conv-older".to_owned()]));
        let claude = ResumeHandle::new(BackendId::ProviderCli(ProviderCliKind::ClaudeCode), "c");
        assert!(!moves_conversation(&old, &claude, &full()));
    }

    /// #693: a steer replaced the turn that continued the chat's agy conversation in a new one, so the lane drops that
    /// turn's end, and the next turn's handle no longer names the conversation it continued. The move still holds: the
    /// chat follows the new conversation (`adopt_native_handle`: its bot home and work items go along), the tab names
    /// it and the pool saves its handle without the marker. A replaced turn's other handles change nothing.
    #[test]
    fn a_replaced_turn_that_continued_the_conversation_still_moves_the_chat() {
        let agy = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        let (inbox, _rx) = mpsc::unbounded_channel();
        let (events, _frames_tx, mut frames) = Events::capture();
        let mut lane = bare_lane(
            "tab-agy-steer",
            inbox,
            events,
            AgentBackend::new(agy, None, None, None),
        );
        lane.quiet = false;
        lane.agent.resume_handle = Some(agy_handle("conv-full", None));
        lane.agent.begin_turn(None);
        // The steer: turn 1 is replaced by turn 2.
        lane.agent.begin_turn(None);
        let replaced_end = |native, continued| AgentEvent::TurnFinished {
            turn_id: None,
            reason: TurnFinishReason::Interrupted,
            resume_handle: Some(Box::new(agy_handle(native, continued))),
        };
        let generation = lane.generation;
        lane.on_agent_event(generation, Some(1), replaced_end("conv-other", None));
        lane.on_agent_event(
            generation,
            Some(1),
            replaced_end("conv-other", Some("conv-elsewhere")),
        );
        assert_eq!(
            lane.agent.resume_handle.as_ref().unwrap().native_id,
            "conv-full"
        );
        assert!(frames.try_recv().is_err(), "nothing moved");

        lane.on_agent_event(
            generation,
            Some(1),
            replaced_end("conv-fresh-1", Some("conv-full")),
        );
        let adopted = lane.agent.resume_handle.clone().unwrap();
        assert_eq!(adopted.native_id, "conv-fresh-1");
        assert!(adopted.continued().is_empty());
        assert_eq!(lane.session_path.as_deref(), Some("conv-fresh-1"));
        let mut told = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            let (head, _) = frame.parts();
            let head: Value = serde_json::from_slice(head).unwrap();
            told.push(head);
        }
        let saved: Vec<&Value> = told
            .iter()
            .filter(|head| head["event"] == "sidecar.resumeHandle")
            .map(|head| &head["data"]["resumeHandle"])
            .collect();
        assert_eq!(saved.len(), 1, "{told:?}");
        assert_eq!(saved[0]["nativeId"], "conv-fresh-1");
        assert_eq!(saved[0]["continuedFromId"], "conv-full");
        let persisted: ResumeHandle = serde_json::from_value(saved[0].clone()).unwrap();
        assert_eq!(persisted, adopted);
        // The pool moves the sessions this chat opened along: their saved opener names the new conversation.
        let moved: Vec<&Value> = told
            .iter()
            .filter(|head| head["event"] == "sidecar.resumeHandle")
            .map(|head| &head["data"]["movedFrom"])
            .collect();
        assert_eq!(moved, [&json!("conv-full")], "{told:?}");
        assert!(
            saved[0]["metadata"]
                .get(ResumeHandle::CONTINUES_KEY)
                .is_none(),
            "{told:?}"
        );
        assert!(
            told.iter().any(|head| head["event"] == "sidecar.tabSession"
                && head["data"]["sessionPath"] == "conv-fresh-1"),
            "{told:?}"
        );
    }
}

#[cfg(test)]
mod omp_model_selector_tests {
    use super::omp_model_selector;

    #[test]
    fn default_role_is_not_forwarded_as_a_stock_rpc_model() {
        use serde_json::{Value, json};
        for (command, expected) in [
            (
                json!({"id":1,"type":"set_model","provider":"google","modelId":"@default"}),
                json!({"id":1,"type":"get_state"}),
            ),
            (
                json!({"type":"switch_session","modelId":"google/@default","sessionPath":"home"}),
                json!({"type":"switch_session","sessionPath":"home"}),
            ),
            (
                json!({"type":"set_model","modelId":"DEFAULT","subProvider":"wrong"}),
                json!({"type":"get_state"}),
            ),
            (
                json!({"type":"prompt","model":"기본 모델","message":"Default"}),
                json!({"type":"prompt","message":"Default"}),
            ),
            (
                json!({"type":"prompt","model":"@default","message":"@default"}),
                json!({"type":"prompt","message":"@default"}),
            ),
        ] {
            let raw = serde_json::value::to_raw_value(&command).unwrap();
            let clean = super::cleaned_omp_frame(&raw).unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(clean.get()).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn spawn_rotation_keeps_model_and_provider_together() {
        let request = crate::usage::rotation::Request {
            model: Some("gemini-4-neon".into()),
            provider: Some("google".into()),
            ..Default::default()
        };
        for selector in ["default", "Default Model", "google/@DEFAULT", "기본값"] {
            let decision = serde_json::json!({"modelId":selector,"subProvider":"wrong"});
            assert_eq!(
                request.selected_model(&decision),
                Some(("gemini-4-neon", Some("google")))
            );
        }
        let decision = serde_json::json!({"modelId":"new","subProvider":"other"});
        assert_eq!(
            request.selected_model(&decision),
            Some(("new", Some("other")))
        );
    }

    #[test]
    fn a_slashed_model_keeps_its_sub_provider() {
        assert_eq!(
            omp_model_selector(Some("anthropic/claude-sonnet-4-6"), Some("openrouter")).as_deref(),
            Some("openrouter/anthropic/claude-sonnet-4-6")
        );
        assert_eq!(
            omp_model_selector(
                Some("openrouter/anthropic/claude-sonnet-4-6"),
                Some("openrouter")
            )
            .as_deref(),
            Some("openrouter/anthropic/claude-sonnet-4-6")
        );
        assert_eq!(
            omp_model_selector(
                Some("OpenRouter/anthropic/claude-sonnet-4-6"),
                Some("openrouter")
            )
            .as_deref(),
            Some("OpenRouter/anthropic/claude-sonnet-4-6")
        );
        assert_eq!(
            omp_model_selector(Some("claude-sonnet-4-6"), Some("anthropic")).as_deref(),
            Some("anthropic/claude-sonnet-4-6")
        );
        assert_eq!(
            omp_model_selector(Some("anthropic/claude-sonnet-4-6"), None).as_deref(),
            Some("anthropic/claude-sonnet-4-6")
        );
        assert_eq!(
            omp_model_selector(Some("@default"), Some("openrouter")).as_deref(),
            None
        );
        assert_eq!(
            omp_model_selector(Some("x"), Some("omp")).as_deref(),
            Some("x")
        );
        assert_eq!(omp_model_selector(None, Some("openrouter")), None);
    }
}

#[cfg(test)]
pub(super) use codex_r10_lane_tests::dispatch_cli_start;

#[cfg(test)]
mod codex_r10_lane_tests {
    use super::*;
    use crate::agent::adapter::{AgentAdapter, AgentSession, BoxFuture};
    use crate::agent::types::{
        AgentCapabilities, AgentError, BackendId, HistoryMessage, InstalledBackend,
        ProviderCliKind, SessionSpec, TurnInput,
    };
    use crate::sidecar::agent_lane::StartedAgent;

    pub(super) fn bare_lane(
        tab: &str,
        inbox: mpsc::UnboundedSender<Msg>,
        events: Events,
        agent: AgentBackend,
    ) -> Lane {
        Lane {
            desktop: None,
            after_checkpoint: None,
            tab: tab.into(),
            inbox,
            events,
            open_reply: None,
            applied: 1,
            cwd: "/repo".into(),
            bot_launch: None,
            event_filter: Vec::new(),
            bridge_enabled: false,
            ledger_file: None,
            item_worker_tab: None,
            item_worker_peer: None,
            items_file: None,
            held_queue_file: None,
            start_slow: Duration::from_secs(5),
            entry_id_timeout: Duration::from_secs(5),
            stderr_drain: Duration::from_millis(50),
            tuning: Tuning::default(),
            timing: Timing::default(),
            status: "starting",
            detail: Detail::default(),
            session_path: None,
            is_new: false,
            restart_count: 0,
            restart_epoch: 0,
            generation: 1,
            start_seq: 1,
            spawn_rotation: SpawnRotation::InLane,
            spawn_pool: None,
            spawn_counter: 0,
            stall_ticker: false,
            runtime_known: false,
            spawn_base: None,
            base_wait: None,
            disposed: false,
            quit: false,
            quiet: true,
            booted: false,
            boot_model_fallback: None,
            no_model_boot: None,
            host_tools: None,
            session: None,
            last_session: None,
            last_stderr: Vec::new(),
            slow: false,
            slow_log: Vec::new(),
            slow_epoch: 0,
            spawned_at_ms: 0,
            release_slot: None,
            exiting: Vec::new(),
            start_gate: false,
            held: None,
            held_counter: 0,
            run_messages: RunMessageBuffer::default(),
            barriers: Vec::new(),
            page_turns: Default::default(),
            running: None,
            guest_probe: None,
            wsl_project: None,
            wsl_active: None,
            wsl_fresh: false,
            wsl_reading: false,
            handoff: handoff::Handoff::default(),
            wsl_exit: None,
            ask_counter: 0,
            asks: Vec::new(),
            ready: None,
            stream: Stream::default(),
            omp_turn_active: false,
            omp_home: None,
            omp_live: OmpLiveState::default(),
            omp_effort: None,

            agent,
            rewrite: None,
            suggest: super::super::suggest::Suggest::default(),
            suggest_timeout: super::super::suggest::TIMEOUT,
            suggest_file: None,
        }
    }

    struct EmptyHistoryCliAdapter;

    /// Drive a real lane's event gate and handle adoption without launching a provider.
    pub(in crate::sidecar) fn dispatch_cli_start(
        mut agent: AgentBackend,
        generation: u64,
        event: AgentEvent,
    ) -> AgentBackend {
        let (inbox, _rx) = mpsc::unbounded_channel();
        let (events, _tx, _frames) = Events::capture();
        let (_, rx) = mpsc::channel(1);
        let capabilities = agent.backend.capabilities();
        let session = AgentSession::new("lane", agent.backend, capabilities.clone(), rx);
        agent.active = Some(ActiveAgent {
            adapter: Arc::new(EmptyHistoryCliAdapter),
            session_id: "lane".into(),
            session: Arc::new(tokio::sync::Mutex::new(session)),
            pid: None,
            capabilities,
            streaming: Arc::default(),
        });
        let mut lane = bare_lane("lane", inbox, events, agent);
        lane.on_agent_event(lane.generation, Some(generation), event);
        lane.agent
    }

    impl AgentAdapter for EmptyHistoryCliAdapter {
        fn id(&self) -> BackendId {
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode)
        }
        fn capabilities(&self) -> AgentCapabilities {
            AgentCapabilities::provider_cli(ProviderCliKind::ClaudeCode)
        }
        fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
            Box::pin(async move {
                InstalledBackend::available(
                    self.id(),
                    crate::agent::types::DiscoverySource::UserInstall,
                )
            })
        }
        fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
            let backend = self.id();
            let caps = self.capabilities();
            Box::pin(async move {
                let (_tx, rx) = tokio::sync::mpsc::channel(8);
                Ok(AgentSession::new(spec.session_id, backend, caps, rx))
            })
        }
        fn send_turn<'a>(
            &'a self,
            _session: &'a AgentSession,
            _input: TurnInput,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }
        fn interrupt<'a>(
            &'a self,
            _session: &'a AgentSession,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }
        fn stop<'a>(
            &'a self,
            _session: &'a mut AgentSession,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn codex_r10_cli_adapter_seeds_shared_transcript_for_multi_hop_switches() {
        // R10 P1-1: When a CLI adapter (whose `started.history` is empty on a fresh thread)
        // attaches after switch A -> B with `handoff_history`, `Lane::on_agent_started` MUST
        // hydrate `handoff_history` into `self.agent.transcript` so a 2nd switch (B -> C)
        // preserves A's earlier turns alongside B's turns!
        let (inbox, _rx) = mpsc::unbounded_channel();
        let (events, _frames_tx, _frames_rx) = Events::capture();
        let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let mut agent = AgentBackend::new(backend, Some("claude-sonnet-4-6".into()), None, None);
        agent.handoff_history = vec![
            HistoryMessage {
                attribution: None,
                role: "user".into(),
                content: "Turn A user: secret alpha".into(),
            },
            HistoryMessage {
                attribution: None,
                role: "assistant".into(),
                content: "Turn A assistant: acknowledged alpha".into(),
            },
        ];
        agent.start_in_flight = true;

        let mut lane = bare_lane("tab-r10-multihop", inbox, events, agent);

        let adapter: Arc<dyn AgentAdapter> = Arc::new(EmptyHistoryCliAdapter);
        let session = adapter
            .start(SessionSpec::new("tab-r10-multihop", "/repo"))
            .await
            .unwrap();
        let epoch = lane.agent.current_start_epoch();
        lane.on_agent_started(
            1,
            epoch,
            Ok(StartedAgent {
                adapter,
                session,
                events: None,
                history: Vec::new(), // CLI adapter returns empty history on fresh thread!
                committed_switch: None,
            }),
            None,
        );

        // Shared transcript MUST now hold Turn A's messages even after `handoff_history` was consumed!
        assert!(lane.agent.handoff_history.is_empty());
        let after_hop_1 = lane.agent.transcript.extract_history_messages();
        assert_eq!(after_hop_1.len(), 2);
        assert_eq!(after_hop_1[0].content, "Turn A user: secret alpha");
        assert_eq!(
            after_hop_1[1].content,
            "Turn A assistant: acknowledged alpha"
        );

        // Record Turn B on adapter B, then verify B -> C sees BOTH Turn A and Turn B!
        lane.agent.transcript.record_user_message(
            "tab-r10-multihop",
            "Turn B user: follow-up beta",
            &[],
            Some(1),
            1000,
        );
        let before_hop_2 = lane.agent.transcript.extract_history_messages();
        assert_eq!(before_hop_2.len(), 3);
        assert_eq!(before_hop_2[0].content, "Turn A user: secret alpha");
        assert_eq!(before_hop_2[2].content, "Turn B user: follow-up beta");
    }

    #[tokio::test]
    async fn a_message_sent_while_a_chat_compacts_is_its_next_turn() {
        let (inbox, _rx) = mpsc::unbounded_channel();
        let (events, _frames_tx, mut frames) = Events::capture();
        let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let mut agent = AgentBackend::new(backend, Some("claude-sonnet-4-6".into()), None, None);
        agent.start_in_flight = true;
        let mut lane = bare_lane("tab-compact", inbox, events, agent);
        lane.quiet = false;
        let adapter: Arc<dyn AgentAdapter> = Arc::new(EmptyHistoryCliAdapter);
        let session = adapter
            .start(SessionSpec::new("tab-compact", "/repo"))
            .await
            .unwrap();
        let started = StartedAgent {
            adapter,
            session,
            events: None,
            history: Vec::new(),
            committed_switch: None,
        };
        lane.on_agent_started(1, lane.agent.current_start_epoch(), Ok(started), None);
        lane.agent
            .transcript
            .record_user_message("tab-compact", "first", &[], Some(1), 1);
        let mut told = || {
            std::iter::from_fn(|| frames.try_recv().ok())
                .map(|frame| serde_json::from_slice(frame.parts().0).unwrap())
                .collect::<Vec<Value>>()
        };
        told();

        let (reply, mut answered) = oneshot::channel();
        lane.dispatch_held_turn(json!({"type": "compact", "id": "c"}), 7, Some(reply));
        assert!(lane.is_busy() && lane.agent.compacts_on_request());
        let compaction = lane.agent.current_turn_gen();
        let second = json!({"type": "prompt", "message": "second"}).to_string();
        let inbox = lane.inbox.clone();
        let queued = lane.agent.dispatch_command(
            &second,
            "tab-compact",
            "/repo",
            8,
            1,
            now_ms(),
            inbox,
            &mut None,
        );
        assert!(matches!(queued, Ok(DispatchOutcome::Immediate(_))));
        assert_eq!(lane.agent.current_turn_gen(), compaction);
        assert!(answered.try_recv().is_err());

        let finish = |lane: &mut Lane, turn_gen| {
            let end = AgentEvent::TurnFinished {
                turn_id: None,
                reason: crate::agent::TurnFinishReason::Completed,
                resume_handle: Some(Box::new(ResumeHandle::new(backend, "same-chat"))),
            };
            lane.on_agent_event(1, Some(turn_gen), end);
        };
        let done = AgentEvent::SessionStateChanged {
            state: crate::agent::SessionLifecycleState::Running,
            detail: Some(crate::agent::turn_state::DETAIL_COMPACTED.into()),
        };
        lane.on_agent_event(1, Some(compaction), done);
        finish(&mut lane, compaction);
        assert!(answered.try_recv().unwrap().is_ok());
        let heard = told();
        // No chat, worker or bot reads it as an answer that came to its end.
        assert!(
            !heard
                .iter()
                .any(|head| head["event"] == "sidecar.agentEvent"),
            "{heard:?}"
        );
        assert_eq!(lane.session_path.as_deref(), Some("same-chat"));

        let second = lane.agent.current_turn_gen();
        assert_ne!(second, compaction);
        assert!(lane.agent.active_turn_in_flight() && !lane.agent.compacts_on_request());
        let said = lane.agent.transcript.extract_history_messages();
        let said: Vec<_> = said
            .iter()
            .map(|message| message.content.as_str())
            .collect();
        assert_eq!(said, ["first", "second"]);
        finish(&mut lane, second);
        assert!(!lane.is_busy());
        assert!(
            told()
                .iter()
                .any(|head| head["event"] == "sidecar.agentEvent")
        );
    }

    #[tokio::test]
    async fn local_cli_tokens_are_per_launch_and_remote_lanes_never_inherit_one() {
        use crate::control::session::{ENV, Lease};
        let (mut parent, ..) = omp_handoff_lane("bot");
        let (mut worker, ..) = omp_handoff_lane("child");
        let start = |lane: &mut Lane| {
            lane.agent
                .control_env
                .insert("MOMO_CLI_COMMAND".into(), "momo".into());
            lane.agent.build_start_spec(&lane.tab, "/tmp").unwrap()
        };
        parent.agent.backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        worker.agent.backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode);
        let old = start(&mut parent).env[ENV].clone();
        let held = Lease::lookup(&old).unwrap();
        let mut lifetime = held.lifetime().unwrap();
        assert_eq!(held.lane(), "bot");
        worker.agent.control_env.insert(ENV.into(), old.clone());
        let child = start(&mut worker).env[ENV].clone();
        assert_ne!(old, child);
        assert_eq!(Lease::lookup(&child).unwrap().lane(), "child");
        parent.set_status("asleep", Detail::default());
        lifetime.changed().await.unwrap();
        assert!(Lease::lookup(&old).is_none());
        assert_eq!(
            Lease::lookup(&start(&mut parent).env[ENV]).unwrap().lane(),
            "bot"
        );
        worker.dispose(Duration::ZERO);
        assert!(Lease::lookup(&child).is_none());
        for (backend, issued) in [
            (
                BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity),
                true,
            ),
            (
                BackendId::DirectApi(crate::agent::DirectApiProvider::OpenAiCompatible),
                true,
            ),
            (BackendId::Omp, false),
            (
                BackendId::ProviderCli(crate::agent::ProviderCliKind::GenericPty),
                false,
            ),
        ] {
            parent.agent.backend = backend;
            parent
                .agent
                .control_env
                .insert(ENV.into(), "inherited".into());
            assert_eq!(start(&mut parent).env.contains_key(ENV), issued);
        }
    }

    #[tokio::test]
    async fn a_wake_during_a_native_checkpoint_observes_the_saved_handle() {
        let (mut lane, _, _keep, _) = omp_handoff_lane("sleep-race");
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        lane.agent = AgentBackend::new(backend, None, None, None);
        lane.after_checkpoint = Some(Vec::new());
        let (wake, mut woke) = oneshot::channel();
        lane.handle(Msg::Seq(12, Command::Wake(wake)));
        assert!(matches!(
            woke.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        let handle = crate::agent::ResumeHandle::new(backend, "thread-sleep-race");
        lane.handle(Msg::AgentHibernated {
            generation: lane.generation,
            result: Ok(HibernatedAgent {
                handle: Some(handle),
            }),
            reply: None,
        });
        let result = woke.await.unwrap();
        assert!(result.woke);
        assert_eq!(result.session_path.as_deref(), Some("thread-sleep-race"));
    }

    fn omp_handoff_lane(
        tab: &str,
    ) -> (
        Lane,
        mpsc::UnboundedReceiver<Msg>,
        mpsc::UnboundedSender<crate::wire::Frame>,
        mpsc::UnboundedReceiver<crate::wire::Frame>,
    ) {
        let (inbox, rx) = mpsc::unbounded_channel();
        let (events, frames_tx, frames_rx) = Events::capture();
        let agent = AgentBackend::new(BackendId::Omp, None, None, None);
        let mut lane = bare_lane(tab, inbox, events, agent);
        lane.handoff.stage(vec![
            HistoryMessage {
                attribution: None,
                role: "user".into(),
                content: "Account A: codename ORION".into(),
            },
            HistoryMessage {
                attribution: None,
                role: "assistant".into(),
                content: "Stored ORION.".into(),
            },
        ]);
        (lane, rx, frames_tx, frames_rx)
    }

    #[test]
    fn worker_scratch_restart_stock_binds_the_first_session_file_and_keeps_it_on_quit() {
        let profile = tempfile::tempdir().unwrap();
        let file = profile
            .path()
            .join("saved.jsonl")
            .to_string_lossy()
            .into_owned();
        let open = |tab, path: Option<&str>| {
            let (mut lane, ..) = omp_handoff_lane(tab);
            lane.agent.accounts_override = Some(crate::accounts::registry_for_dir(profile.path()));
            lane.agent.prepare_scratch(&lane.cwd, path);
            let work = std::path::PathBuf::from(
                &lane.agent.control_env[crate::agent::worker_scratch::ENV],
            );
            (lane, work)
        };
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (mut first, work) = open("first", None);
        first.set_tab_session(Some(file.clone()), false);
        runtime.block_on(async {
            first.command(Command::Dispose {
                stdin_grace: Duration::ZERO,
                quitting: true,
            });
        });
        drop(first);
        let (mut second, again) = open("second", Some(&file));
        assert_eq!(work, again);
        runtime.block_on(async {
            second.stop_all(false);
            second.dispose(Duration::ZERO);
        });
        drop(second);
        let (mut restored, again) = open("restored", Some(&file));
        assert_eq!(work, again);
        runtime.block_on(async { restored.dispose(Duration::ZERO) });
        drop(restored);
        assert!(!work.exists());
    }

    #[test]
    fn worker_scratch_switching_saved_stock_sessions_does_not_transfer_the_old_folder() {
        let profile = tempfile::tempdir().unwrap();
        let session = |name: &str| profile.path().join(name).to_string_lossy().into_owned();
        let (a, b) = (session("a.jsonl"), session("b.jsonl"));
        let open = |tab, file: Option<&str>| {
            let (mut lane, ..) = omp_handoff_lane(tab);
            lane.agent.accounts_override = Some(crate::accounts::registry_for_dir(profile.path()));
            lane.session_path = file.map(str::to_owned);
            lane.agent.prepare_scratch(&lane.cwd, file);
            lane
        };
        let work = |lane: &Lane| {
            std::path::PathBuf::from(&lane.agent.control_env[crate::agent::worker_scratch::ENV])
        };
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let mut lane = open("first", None);
        let original = work(&lane);
        std::fs::write(original.join("progress"), "worker A").unwrap();
        let state = CommandInfo {
            ty: "get_state".into(),
            ..Default::default()
        };
        let named = json!({"success":true,"data":{"sessionFile":a}}).to_string();
        lane.observe(&state, &named, false).unwrap();
        assert_eq!(
            work(&lane),
            original,
            "first naming keeps the issued folder"
        );
        let switch = CommandInfo {
            ty: "switch_session".into(),
            session_path: Some(b),
            ..Default::default()
        };
        lane.observe(&switch, r#"{"success":true}"#, false).unwrap();
        let switched = work(&lane);
        runtime.block_on(async { lane.dispose(Duration::ZERO) });
        drop(lane);
        assert!(
            original.join("progress").is_file(),
            "closing B deleted A's work"
        );
        assert_ne!(switched, original);
        assert!(!switched.exists());
        let mut resumed = open("resumed", Some(&a));
        assert_eq!(work(&resumed), original);
        assert_eq!(
            std::fs::read_to_string(original.join("progress")).unwrap(),
            "worker A"
        );
        runtime.block_on(async { resumed.dispose(Duration::ZERO) });
        drop(resumed);
        assert!(!original.exists());
    }

    #[test]
    fn worker_scratch_idle_close_requires_a_finished_item_and_no_keep() {
        use crate::agentctl::journal::{items::ItemRecord, system_clock};
        use crate::agentctl::service::{self, AgentControl, Files, host::Caps, tuning::Tuning};
        use std::{fs, path::PathBuf};
        const CHILD: &str = "MOMO_TEST_SCRATCH_CLOSE";
        if std::env::var_os(CHILD).is_none() {
            let temp = tempfile::tempdir().unwrap();
            assert!(
                std::process::Command::new(std::env::current_exe().unwrap())
                    .arg("--exact")
                    .arg(std::thread::current().name().unwrap())
                    .env(CHILD, "1")
                    .env("TMPDIR", temp.path())
                    .env("TEMP", temp.path())
                    .env("TMP", temp.path())
                    .status()
                    .unwrap()
                    .success()
            );
            return;
        }
        let profile = tempfile::tempdir().unwrap();
        let items = profile.path().join("items.json");
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let id = 0x1365_0000_0000;
        let (frames, _rx) = tokio::sync::mpsc::unbounded_channel();
        let control = runtime.block_on(async {
            let port = crate::ports::Port::open(
                &crate::server::test_events(&frames),
                id,
                Default::default(),
            )
            .unwrap();
            AgentControl::new(
                port,
                Caps::default(),
                &Files {
                    items: Some(items.clone()),
                    ..Default::default()
                },
                Tuning::default(),
                system_clock(),
            )
            .unwrap()
        });
        service::test_register(id, control.clone());
        for (tab, status, keep, quit) in [
            ("finished", "done", None, false),
            ("idle", "working", None, false),
            ("unknown", "", None, false),
            ("manual", "done", Some("KEEP.txt"), false),
            ("replace", "done", Some("work/KEEP.txt"), false),
            ("automatic", "done", Some("work/KEEP.txt"), false),
            ("quit", "done", Some("KEEP.txt"), true),
        ] {
            if !status.is_empty() {
                control.items().add(ItemRecord {
                    id: tab.into(), bot: "bot".into(), title: "scratch".into(), status: status.into(),
                    work: Some(serde_json::from_value(json!({"generation":1,"requestedBy":"bot","effectKey":"open","acceptedTab":tab,"session":tab})).unwrap()),
                    ..Default::default()
                }).unwrap();
            }
            let (mut lane, ..) = omp_handoff_lane(tab);
            lane.items_file = Some(items.to_string_lossy().into_owned());
            lane.item_worker_tab = Some(tab.into());
            lane.session_path = Some(tab.into());
            lane.agent.accounts_override = Some(crate::accounts::registry_for_dir(profile.path()));
            lane.agent.prepare_scratch(&lane.cwd, Some(tab));
            lane.agent.worker = true;
            let work = PathBuf::from(&lane.agent.control_env[crate::agent::worker_scratch::ENV]);
            let slot = work.parent().unwrap();
            fs::write(work.join("progress"), "draft").unwrap();
            if let Some(name) = keep {
                fs::write(slot.join(name), "retain").unwrap();
            }
            if tab == "replace" {
                lane.agent
                    .begin_new_session_with_scratch(lane.scratch_can_close())
                    .unwrap();
            } else {
                runtime.block_on(async {
                    lane.command(Command::Dispose {
                        stdin_grace: Duration::ZERO,
                        quitting: quit,
                    });
                });
            }
            drop(lane);
            if tab == "finished" {
                assert!(!slot.exists());
            } else {
                assert_eq!(fs::read(work.join("progress")).unwrap(), b"draft", "{tab}");
                if let Some(name) = keep {
                    assert_eq!(fs::read(slot.join(name)).unwrap(), b"retain");
                }
            }
        }
        service::test_unregister(id);
    }

    #[test]
    fn worker_scratch_restart_after_update_survives_both_idle_limits() {
        use crate::disk::temp_cleanup::{scan, worker};
        use std::{fs, path::PathBuf, time::SystemTime};

        // Each core gets a different PID and an isolated system temp root.
        // Run disk care before the new core has opened the saved tab.
        const PHASE: &str = "MOMO_TEST_WORKER_UPDATE_PHASE";
        if let Ok(phase) = std::env::var(PHASE) {
            let profile = PathBuf::from(std::env::var_os("MOMO_TEST_WORKER_PROFILE").unwrap());
            assert_eq!(fs::canonicalize(std::env::temp_dir()).unwrap(), profile);
            let (mut lane, ..) = omp_handoff_lane(&phase);
            let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
            lane.agent = AgentBackend::new(backend, None, None, None);
            lane.agent.accounts_override = Some(crate::accounts::registry_for_dir(&profile));
            lane.agent
                .adopt_handle(crate::agent::ResumeHandle::new(backend, "unfinished"));
            lane.agent.mark_worker(&lane.cwd);
            let path = &lane.agent.control_env[crate::agent::worker_scratch::ENV];
            let progress = PathBuf::from(path).join("progress");
            let runtime = tokio::runtime::Runtime::new().unwrap();
            if phase == "update" {
                fs::write(&progress, path).unwrap();
                runtime.block_on(async { lane.stop_all(false) });
            } else {
                assert_eq!(fs::read_to_string(&progress).unwrap(), *path);
            }
            runtime.block_on(async { lane.dispose(Duration::ZERO) });
            drop(lane);
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let profile = fs::canonicalize(temp.path()).unwrap();
        let run = |phase: &str| {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg(std::thread::current().name().unwrap())
                .env(PHASE, phase)
                .env("MOMO_TEST_WORKER_PROFILE", &profile)
                .env("TMPDIR", temp.path())
                .env("TEMP", temp.path())
                .env("TMP", temp.path())
                .spawn()
                .unwrap();
            let pid = child.id();
            assert!(child.wait().unwrap().success());
            pid
        };
        let pid = run("update");
        let root = profile.join(worker::ROOT);
        let slot = fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        assert_eq!(worker::owner(&slot), Some(pid));
        let progress = slot.join("work/progress");
        let contents = fs::read(&progress).unwrap();

        // A closed sibling from that same core proves the idle cutoff and
        // dead-PID checks actually admit a candidate in each pass.
        let closed = root.join(format!("{pid}-{}", "x".repeat(worker::RANDOM)));
        fs::create_dir_all(closed.join("work")).unwrap();
        fs::write(
            closed.join(worker::CLOSED),
            worker::identity(&closed).unwrap(),
        )
        .unwrap();
        let now = SystemTime::now();
        for (pressure, seconds) in [(true, 15 * 60 + 1), (false, 2 * 60 * 60 + 1)] {
            let candidates = scan(
                &profile,
                &profile,
                now + Duration::from_secs(seconds),
                pressure,
            );
            assert_eq!(candidates.len(), 1);
            assert_eq!(candidates[0].path(), closed);
            assert_eq!(fs::read(&progress).unwrap(), contents);
        }
        run("resume");
        assert!(
            !slot.exists(),
            "closing the resumed worker releases its slot"
        );
    }

    #[test]
    fn worker_scratch_restart_restores_the_same_files_until_close() {
        let profile = tempfile::tempdir().unwrap();
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        let open = |tab: &str| {
            let (mut lane, ..) = omp_handoff_lane(tab);
            lane.agent = AgentBackend::new(backend, None, None, None);
            lane.agent.accounts_override = Some(crate::accounts::registry_for_dir(profile.path()));
            lane.agent
                .adopt_handle(crate::agent::ResumeHandle::new(backend, "worker-thread"));
            lane.agent.mark_worker(&lane.cwd);
            let work = std::path::PathBuf::from(
                &lane.agent.control_env[crate::agent::worker_scratch::ENV],
            );
            (lane, work)
        };
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (mut first, work) = open("before");
        std::fs::write(work.join("progress"), "in flight").unwrap();
        runtime.block_on(async {
            first.stop_all(false);
            first.stop_all(true);
        });
        drop(first);
        assert!(work.join("progress").is_file());
        let (mut resumed, again) = open("after");
        assert_eq!(again, work);
        assert_eq!(
            std::fs::read_to_string(again.join("progress")).unwrap(),
            "in flight"
        );
        runtime.block_on(async { resumed.dispose(Duration::ZERO) });
        drop(resumed);
        assert!(!work.exists());
    }

    #[tokio::test]
    async fn stock_recovery_follows_only_an_active_goal_in_the_current_session() {
        let (mut lane, _rx, _tx, _frames) = omp_handoff_lane("goal952");
        for status in ["active", "paused", "active", "completed"] {
            let frame = json!({"type":"goal_updated","goal":{"status":status,"objective":"Ship token=hidden_key"}});
            lane.route_frame(value_frame(&frame), None);
            assert_eq!(lane.handoff.active_goal.is_some(), status == "active");
            if let Some(goal) = &lane.handoff.active_goal {
                assert!(goal.contains("Ship") && !goal.contains("hidden_key"));
            }
        }
        lane.route_frame(
            value_frame(
                &json!({"type":"goal_updated","goal":{"status":"active","objective":"old"}}),
            ),
            None,
        );
        lane.handoff.commit();
        assert!(lane.handoff.active_goal.is_none());
        assert!(
            crate::sidecar::LocalCommand::from_page(&json!({"type":"get_recovery_goal"})).is_none()
        );
    }

    #[tokio::test]
    async fn desktop_open_marks_the_adapter_worker_before_its_first_prompt() {
        let (inbox, mut rx) = mpsc::unbounded_channel();
        let (events, _tx, _frames) = Events::capture();
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let agent = AgentBackend::new(backend, None, None, None);
        let mut lane = bare_lane("new-worker", inbox.clone(), events, agent);
        lane.status = "ready";
        let local = crate::sidecar::LocalLane { inbox };
        let mark = json!({"type":"agent_control_worker","from":"Restored home"});
        assert!(crate::sidecar::LocalCommand::from_page(&mark).is_none());
        let answer = local.command(
            crate::sidecar::LocalCommand::internal(mark),
            COMMAND_TIMEOUT,
        );
        let response = tokio::select! {
            result = answer => result.unwrap().expect("worker setup was declined"),
            () = async { while let Some(msg) = rx.recv().await { lane.handle(msg); } } => panic!("lane ended"),
        };
        assert_eq!(response["success"], true, "{response}");
        assert_eq!(response["command"], "agent_control_worker");
        assert!(lane.agent.worker);
        let clear = json!({"type":momo_base::control::TURN_SCOPE,"action":"clear","token":"0123456789abcdef"});
        assert!(crate::sidecar::LocalCommand::from_page(&clear).is_none());
        let answer = local.command(
            crate::sidecar::LocalCommand::internal(clear),
            COMMAND_TIMEOUT,
        );
        let response = tokio::select! {
            result = answer => result.unwrap().expect("scope query was declined"),
            () = async { while let Some(msg) = rx.recv().await { lane.handle(msg); } } => panic!("lane ended"),
        };
        assert_eq!(response["data"]["released"], true, "{response}");
    }

    #[tokio::test]
    async fn agent_control_turn_follows_only_the_live_person_prompt_of_this_adapter() {
        use crate::sidecar::{LocalCommand, LocalLane};

        let (inbox, mut rx) = mpsc::unbounded_channel();
        let (events, _tx, _frames) = Events::capture();
        let adapter: Arc<dyn AgentAdapter> = Arc::new(EmptyHistoryCliAdapter);
        let session = adapter
            .start(SessionSpec::new("origin", "/repo"))
            .await
            .unwrap();
        let agent = AgentBackend::new(adapter.id(), None, None, None);
        let mut lane = bare_lane("origin", inbox.clone(), events, agent);
        lane.on_agent_started(
            lane.generation,
            lane.agent.current_start_epoch(),
            Ok(StartedAgent {
                adapter,
                session,
                events: None,
                history: vec![],
                committed_switch: None,
            }),
            None,
        );
        let local = LocalLane {
            inbox: inbox.clone(),
        };
        let query = json!({"type":"agent_control_turn"});
        assert!(LocalCommand::from_page(&query).is_none());
        let person = || async {
            let response = local
                .command(LocalCommand::internal(query.clone()), COMMAND_TIMEOUT)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(response["success"], true);
            response["data"]["person"].as_bool().unwrap()
        };
        let scenario = async {
            assert!(!person().await);
            let prompt = json!({"type":"prompt","message":"same text","person":true,"typed":true});
            local
                .turn_target()
                .await
                .unwrap()
                .with_person_prompt()
                .submit(1, prompt.clone(), COMMAND_TIMEOUT)
                .await
                .unwrap();
            assert!(person().await);
            inbox
                .send(Msg::AgentEvent {
                    generation: 1,
                    turn_gen: Some(1),
                    event: Box::new(AgentEvent::TurnFinished {
                        turn_id: None,
                        reason: crate::agent::TurnFinishReason::Completed,
                        resume_handle: None,
                    }),
                })
                .unwrap();
            assert!(!person().await);
            // Internal sends (including schedules) can carry identical
            // text and arbitrary fields. A page follow-up cannot promote that turn.
            local
                .turn_target()
                .await
                .unwrap()
                .submit(2, prompt, COMMAND_TIMEOUT)
                .await
                .unwrap();
            assert!(!person().await);
            local
                .turn_target()
                .await
                .unwrap()
                .with_person_prompt()
                .submit(
                    3,
                    json!({"type":"prompt","message":"later","streamingBehavior":"followUp"}),
                    COMMAND_TIMEOUT,
                )
                .await
                .unwrap();
            assert!(!person().await);
        };
        tokio::select! {
            () = scenario => {},
            () = async { while let Some(msg) = rx.recv().await { lane.handle(msg); } } => panic!("lane ended"),
        }
    }

    #[tokio::test]
    async fn page_queue_mutations_reach_every_native_adapter() {
        for backend in [
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            BackendId::ProviderCli(ProviderCliKind::Codex),
            BackendId::ProviderCli(ProviderCliKind::Antigravity),
            BackendId::DirectApi(crate::agent::DirectApiProvider::OpenAiCompatible),
        ] {
            let (inbox, mut rx) = mpsc::unbounded_channel();
            let (events, _tx, _frames) = Events::capture();
            let mut agent = AgentBackend::new(backend, None, None, None);
            for seq in 1..=2 {
                agent.enqueue_instruction(json!({"message":"original"}), seq, 100);
            }
            let mut lane = bare_lane("page-queue", inbox.clone(), events, agent);
            lane.status = "ready";
            let local = crate::sidecar::LocalLane { inbox };
            let send = |command: Value| {
                let request = crate::sidecar::LocalCommand::from_page(&command).unwrap();
                local.command(request, COMMAND_TIMEOUT)
            };
            let scenario = async {
                let read = || send(json!({"type":"get_queue"}));
                let first = read().await.unwrap().unwrap();
                let id = &first["data"]["steering"][0]["id"];
                let edited =
                    send(json!({"type":"queue_edit","queueId":id,"text":"edited","id":"edit"}))
                        .await
                        .unwrap()
                        .unwrap();
                assert_eq!(edited["id"], "edit");
                assert_eq!(edited["data"]["updated"], true);
                assert_eq!(
                    read().await.unwrap().unwrap()["data"]["steering"][0]["text"],
                    "edited"
                );
                let removed = send(json!({"type":"queue_remove","queueId":id}))
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(removed["data"]["removed"], true);
                let cleared = send(json!({"type":"queue_clear"})).await.unwrap().unwrap();
                assert_eq!(cleared["data"]["removed"], 1);
                assert_eq!(
                    read().await.unwrap().unwrap()["data"]["steering"],
                    json!([])
                );
            };
            tokio::select! {
                () = scenario => {},
                () = async { while let Some(msg) = rx.recv().await { lane.handle(msg); } } => panic!("lane ended"),
            }
        }
    }

    #[tokio::test]
    async fn a_paired_transcript_picture_can_be_read_through_the_host_lane() {
        use crate::sidecar::LocalCommand;

        let tab = "paired-picture";
        let (inbox, _rx) = mpsc::unbounded_channel();
        let (events, _tx, _frames) = Events::capture();
        let mut agent = AgentBackend::new(
            BackendId::ProviderCli(ProviderCliKind::Antigravity),
            None,
            None,
            None,
        );
        let data = "AQID".repeat(512);
        agent.transcript.hydrate_history(
            tab,
            vec![
                json!({"role":"user","content":[{"type":"text","text":"[Image #1] check"},
                    {"type":"image","mimeType":"image/png","data":data}]}),
                json!({"role":"assistant","content":"done"}),
            ],
        );
        let mut lane = bare_lane(tab, inbox, events, agent);
        lane.status = "ready";
        let mut send = |command| {
            let (reply, answer) = oneshot::channel();
            lane.handle(Msg::LocalCommand {
                spawn: None,
                command,
                timeout: COMMAND_TIMEOUT,
                reply,
            });
            answer
        };
        let page = send(
            LocalCommand::from_page(&json!({
                "type":"get_transcript_page","fromEnd":true,"imageRefs":true
            }))
            .unwrap(),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        let reference = &page["data"]["messages"][0]["content"][1]["data"];
        assert!(reference.as_str().unwrap().starts_with("blob:sha256:"));
        let blob = send(LocalCommand::internal(json!({
            "type":"read_image_blob","ref":reference
        })))
        .await
        .unwrap()
        .unwrap()
        .expect("host lane declined its own picture");
        assert_eq!(blob["data"]["data"], data);
    }

    /// #877: a switch that timed out left its reads in the lane's inbox, and the lane still answered each one before the
    /// next command. A change a caller gave up on still happens.
    #[tokio::test]
    async fn an_adapter_skips_a_read_nobody_waits_for_and_still_makes_every_change() {
        use super::super::agent_lane::goal::{GoalStatus, NativeGoal};
        use crate::agent::journal::PICTURE_READS;
        let dir = tempfile::tempdir().unwrap();
        let images = dir.path().join("images");
        std::fs::create_dir(&images).unwrap();
        let data = "AQID".repeat(1024);
        let digest = crate::sha256_hex(data.as_bytes());
        std::fs::write(images.join(&digest), &data).unwrap();
        let address = format!(
            "momo-image:sha256:{digest}:{}:{}",
            data.len(),
            data.len() / 4 * 3
        );
        let tab = "closed-reads";
        let (inbox, _rx) = mpsc::unbounded_channel();
        let (events, _tx, _frames) = Events::capture();
        let mut agent = AgentBackend::new(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            None,
            None,
            None,
        );
        agent.registry = Some(Arc::new(
            crate::agent::AdapterRegistry::with_local_tools_in(dir.path()),
        ));
        agent.transcript.hydrate_history(
            tab,
            vec![json!({"role":"user","content":[
                {"type":"image","mimeType":"image/png","data":address}]})],
        );
        let mut lane = bare_lane(tab, inbox, events, agent);
        lane.status = "ready";
        let send = |lane: &mut Lane, command: Value, waits: bool| {
            let (reply, answer) = oneshot::channel();
            let kept = waits.then_some(answer);
            lane.handle(Msg::LocalCommand {
                spawn: None,
                command: crate::sidecar::LocalCommand::internal(command),
                timeout: COMMAND_TIMEOUT,
                reply,
            });
            kept
        };
        PICTURE_READS.set(0);
        for kind in ["get_transcript", "get_transcript_page"] {
            send(&mut lane, json!({"type":kind}), false);
        }
        assert_eq!(PICTURE_READS.get(), 0, "nobody waits for these reads");
        let answer = send(&mut lane, json!({"type":"get_transcript"}), true).unwrap();
        assert_eq!(answer.await.unwrap().unwrap().unwrap()["success"], true);
        assert_eq!(PICTURE_READS.get(), 1);

        send(
            &mut lane,
            json!({"type":"set_session_name","name":"Renamed"}),
            false,
        );
        assert_eq!(lane.agent.title(), Some("Renamed"));
        lane.agent.goal = Some(NativeGoal {
            objective: "ship".into(),
            status: GoalStatus::Active,
            token_budget: None,
        });
        send(&mut lane, json!({"type":"set_goal","action":"drop"}), false);
        assert!(lane.agent.goal.is_none());
        lane.agent
            .enqueue_instruction(json!({"message":"queued"}), 1, 100);
        send(&mut lane, json!({"type":"abort_and_restore_queue"}), false);
        let queue = send(&mut lane, json!({"type":"get_queue"}), true).unwrap();
        let queue = queue.await.unwrap().unwrap().unwrap();
        assert_eq!(queue["data"]["steering"], json!([]), "{queue}");
        for kind in [
            "set_session_name",
            "set_goal",
            "abort_and_restore_queue",
            "restart",
            "prompt",
        ] {
            assert!(!adapter_read(kind), "{kind} changes the session");
        }
    }

    #[tokio::test]
    async fn a_ready_adapter_reads_its_own_queue_and_transcript() {
        let (inbox, _rx) = mpsc::unbounded_channel();
        let (events, _tx, _frames) = Events::capture();
        let mut agent = AgentBackend::new(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            None,
            None,
            None,
        );
        let tab = "pool-adapter-read";
        agent
            .transcript
            .hydrate_history(tab, vec![json!({"role":"assistant","content":"hello"})]);
        let mut lane = bare_lane(tab, inbox, events, agent);
        lane.status = "ready";
        for kind in [
            "get_messages",
            "get_last_assistant_text",
            "get_queue",
            "get_transcript",
        ] {
            let (reply, answer) = oneshot::channel();
            lane.handle(Msg::LocalCommand {
                spawn: None,
                command: crate::sidecar::LocalCommand::from_page(
                    &json!({"type":kind,"id":"page-5"}),
                )
                .unwrap(),
                timeout: COMMAND_TIMEOUT,
                reply,
            });
            let response = answer.await.unwrap().unwrap().unwrap();
            assert_eq!(response["success"], true, "{response}");
            assert_eq!(response["id"], "page-5");
            if kind == "get_messages" {
                assert_eq!(response["data"]["messages"][0]["role"], "assistant");
            }
        }
        for kind in ["get_settings_schema", "get_advisor_stats"] {
            let (reply, answer) = oneshot::channel();
            lane.handle(Msg::LocalCommand {
                spawn: None,
                command: crate::sidecar::LocalCommand::from_page(&json!({"type":kind})).unwrap(),
                timeout: COMMAND_TIMEOUT,
                reply,
            });
            assert_eq!(answer.await.unwrap().unwrap(), None);
        }
    }

    fn retiring_omp(exited: watch::Receiver<bool>) -> Running {
        // A live child whose stdin has closed, before the lane receives its ChildExit.
        let (stdin, closed) = mpsc::channel(1);
        drop(closed);
        let proc = Proc::new(
            None,
            exited.clone(),
            stdin,
            mpsc::channel(1).0,
            Default::default(),
        );
        Running {
            spawn_id: 1,
            _cli_epoch: Arc::new(crate::control::session::Epoch::new(1)),
            bot: None,
            proc,
            confirmed_exit: exited.clone(),
            pending: vec![],
            unnamed: vec![],
            next_id: 0,
            chips: Chips::default(),
            bridge: Bridge::new(None, Arc::new(|_| {})),
            bridge_address: None,
            item_bridge_proof: None,
            drained: exited,
        }
    }

    #[tokio::test]
    async fn home_learning_privacy_stock_records_owner_input_without_a_learning_turn() {
        use crate::agentctl::service::home_repo::tests::Fixture;
        let name = "privacy-stock";
        let fixture = Fixture::new().await;
        let (control, tab) = fixture.owner();
        let origin = control.home_turn(&tab).unwrap();
        let session = tab.session_path.clone();
        let _registration = Fixture::register_lane(&control, tab, name);
        fixture.manage(json!({"op":"disconnect"})).await.unwrap();
        let (mut lane, _rx, _tx, _frames) = omp_handoff_lane(name);
        lane.running = Some(retiring_omp(watch::channel(false).1));
        let identity = |session_file| {
            Some(Identity {
                session_id: Some("stock".into()),
                session_file,
                session_name: None,
                guest_project: None,
            })
        };
        let input = value_frame(&json!({"type":"message_end","message":{"role":"user",
            "content":[{"type":"text","text":"This chat is private."}]}}));
        let mut saved = Vec::new();
        for initial in [session.clone(), None] {
            lane.set_session(identity(initial));
            lane.observe_stock_turn(&value_frame(&json!({"type":"agent_start"})));
            assert!(lane.omp_home.is_none());
            lane.observe_stock_turn(&input);
            lane.set_session(identity(session.clone()));
            saved.push(origin.session_private(None).unwrap());
            origin.session_private(Some(false)).unwrap();
        }
        assert_eq!(saved, [true, true]);
    }

    #[tokio::test]
    async fn disposal_also_waits_for_a_late_native_stop_and_never_invents_its_proof() {
        for confirmed in [true, false] {
            let tab = format!("late-native-stop-{confirmed}");
            let (mut lane, mut messages, _keep, _frames) = omp_handoff_lane(&tab);
            let client = crate::sidecar::LocalLane {
                inbox: lane.inbox.clone(),
            };
            lane.dispose(Duration::ZERO);
            // A just-started adapter arrived after dispose took its first snapshot.
            let (finished, receipt) = watch::channel(false);
            lane.agent.stopping.push(receipt);
            assert!(!lane.handle(messages.recv().await.unwrap()));
            assert!(!client.inbox.is_closed());
            assert_eq!(
                finished.receiver_count(),
                2,
                "the exit waiter must subscribe to the late stop"
            );
            if confirmed {
                finished.send(true).unwrap();
            }
            drop(finished);
            assert!(lane.handle(messages.recv().await.unwrap()));
            lane.end(&mut messages).await;
            assert_eq!(client.exit_confirmed(&tab).await, confirmed);
        }
    }

    #[tokio::test]
    async fn desktop_watch_keeps_the_late_exit_proof_after_the_lane_ends() {
        use futures_util::FutureExt;

        let (mut lane, mut messages, _keep, _frames) = omp_handoff_lane("late-desktop-watch");
        let (exit, exited) = watch::channel(false);
        lane.running = Some(retiring_omp(exited));
        let client = crate::sidecar::LocalLane {
            inbox: lane.inbox.clone(),
        };
        let mut watch = std::pin::pin!(client.desktop_process(1, DesktopProcessAction::Watch));
        assert!(watch.as_mut().now_or_never().is_none());
        lane.handle(messages.try_recv().unwrap());
        lane.running.take();
        lane.end(&mut messages).await;
        assert!(client.inbox.is_closed());
        assert!(watch.as_mut().now_or_never().is_none());
        exit.send(true).unwrap();
        assert!(watch.await);
    }

    #[tokio::test]
    async fn a_refused_host_id_keeps_the_counter_and_a_retiring_spawn_declines_native_reads() {
        let (mut lane, _rx, _keep, _frames) = omp_handoff_lane("read-fences");
        let (exit, exited) = watch::channel(false);
        lane.running = Some(retiring_omp(exited.clone()));
        let (reply, failed) = oneshot::channel();
        let cmd =
            serde_json::value::to_raw_value(&json!({"type":"get_state","id":"gui-m-1"})).unwrap();
        lane.stock(1, &cmd, None, reply);
        assert_eq!(
            failed.await.unwrap().unwrap_err().code,
            "sidecar_disconnected"
        );
        assert_eq!(lane.running.as_ref().unwrap().next_id, 0);

        lane.status = "ready";
        let (admit, admitted) = oneshot::channel();
        lane.handle(Msg::LocalSpawn(admit));
        let original = admitted.await.unwrap();
        assert_eq!(original, Some(1));
        // A switch can clear session identity before the new state arrives. This omp can no longer name it, so a
        // local queue operation is declined, never run on the unknown session.
        lane.session = None;
        let (reply, declined) = oneshot::channel();
        lane.handle(Msg::LocalCommand {
            spawn: None,
            command: crate::sidecar::LocalCommand::from_page(&json!({"type":"queue_take_held"}))
                .unwrap(),
            timeout: COMMAND_TIMEOUT,
            reply,
        });
        assert_eq!(declined.await.unwrap().unwrap(), None);
        lane.running.as_mut().unwrap().spawn_id = 2;
        lane.spawn_counter = 2;
        let (reply, refused) = oneshot::channel();
        lane.handle(Msg::HostAnswer {
            expected_spawn: original.unwrap(),
            frame: serde_json::value::to_raw_value(
                &json!({"type":"extension_ui_response", "id":"old"}),
            )
            .unwrap(),
            reply,
        });
        assert_eq!(
            refused.await.unwrap().unwrap_err().code,
            "sidecar_disconnected"
        );
        let (reply, refused) = oneshot::channel();
        lane.handle(Msg::LocalCommand {
            spawn: original,
            command: crate::sidecar::LocalCommand::page_abort(&json!({"type":"abort"})).unwrap(),
            timeout: COMMAND_TIMEOUT,
            reply,
        });
        assert_eq!(
            refused.await.unwrap().unwrap_err().code,
            "sidecar_disconnected"
        );
        assert_eq!(lane.running.as_ref().unwrap().next_id, 0);
        for checkpoint in [true, false] {
            lane.after_checkpoint = checkpoint.then(Vec::new);
            if !checkpoint {
                exit.send_replace(true);
            }
            let (reply, answer) = oneshot::channel();
            lane.handle(Msg::LocalCommand {
                spawn: None,
                command: crate::sidecar::LocalCommand::stock_state(),
                timeout: COMMAND_TIMEOUT,
                reply,
            });
            assert_eq!(answer.await.unwrap().unwrap(), None);
        }
    }

    #[tokio::test]
    async fn page_commands_wait_for_one_identity_read_and_never_run_on_an_unnamed_session() {
        let (mut lane, mut inbox, _keep, _frames) = omp_handoff_lane("unnamed-page");
        let (_exit, exited) = watch::channel(false);
        let (stdin, mut written) = mpsc::channel(8);
        let proc = Proc::new(
            None,
            exited.clone(),
            stdin,
            mpsc::channel(1).0,
            Default::default(),
        );
        lane.running = Some(Running {
            spawn_id: 1,
            _cli_epoch: Arc::new(crate::control::session::Epoch::new(1)),
            bot: None,
            proc,
            confirmed_exit: exited.clone(),
            pending: vec![],
            unnamed: vec![],
            next_id: 0,
            chips: Chips::default(),
            bridge: Bridge::new(None, Arc::new(|_| {})),
            bridge_address: None,
            item_bridge_proof: None,
            drained: exited,
        });
        lane.status = "ready";
        let page = |lane: &mut Lane| {
            let (reply, answer) = oneshot::channel();
            lane.handle(Msg::LocalCommand {
                spawn: None,
                command: crate::sidecar::LocalCommand::from_page(
                    &json!({"type":"queue_take_held"}),
                )
                .unwrap(),
                timeout: COMMAND_TIMEOUT,
                reply,
            });
            answer
        };
        let mut asked = || {
            let Ok(StdinMsg::Line(line)) = written.try_recv() else {
                return None;
            };
            Some(serde_json::from_slice::<Value>(&line).unwrap())
        };
        let answer = |lane: &mut Lane, id: &Value, session: &str| {
            let frame = json!({"type":"response","command":"get_state","id":id,
                "success":!session.is_empty(),"data":{"sessionId":session}});
            lane.route_frame(
                Decoded::from_value(frame.clone(), frame.to_string().into_bytes()),
                None,
            );
        };

        lane.set_session(Some(Identity {
            session_id: Some("s1".into()),
            session_file: None,
            session_name: None,
            guest_project: None,
        }));
        lane.set_session(None);
        let (mut first, mut second) = (page(&mut lane), page(&mut lane));
        let state = asked().expect("the lane asks for the identity");
        assert_eq!(state["type"], "get_state");
        assert!(asked().is_none(), "one read serves both");
        assert!(first.try_recv().is_err() && second.try_recv().is_err());
        // omp could not say which session it is on: nothing ran, and both callers hear it at once.
        answer(&mut lane, &state["id"], "");
        assert_eq!(first.await.unwrap().unwrap(), None);
        assert_eq!(second.await.unwrap().unwrap(), None);

        // The next one asks again, a caller that left is forgotten, and the one that waits runs on its own session.
        let (gone, kept) = (page(&mut lane), page(&mut lane));
        drop(gone);
        lane.handle(Msg::ForgetClosedCommands);
        assert_eq!(lane.running.as_ref().unwrap().unnamed.len(), 1);
        let state = asked().expect("the lane asks again");
        answer(&mut lane, &state["id"], "s1");
        assert!(lane.running.as_ref().unwrap().unnamed.is_empty());
        let ran = inbox.recv().await.unwrap();
        lane.handle(ran);
        let kept = kept.await.unwrap().unwrap().expect("it ran");
        assert_eq!(kept["data"], json!({"steering":[],"followUp":[]}));
        // Another session under the same wait: declined, whatever it is called.
        lane.set_session(None);
        let other = page(&mut lane);
        let state = asked().unwrap();
        answer(&mut lane, &state["id"], "s2");
        assert_eq!(other.await.unwrap().unwrap(), None);
        // A session change whose caller gave up still counts: the name omp gives before its answer is the old one's.
        lane.set_session(None);
        let behind = page(&mut lane);
        let state = asked().unwrap();
        let (caller, gave_up) = oneshot::channel();
        lane.handle(Msg::LocalCommand {
            spawn: None,
            command: crate::sidecar::LocalCommand::internal(json!({"type":"new_session"})),
            timeout: COMMAND_TIMEOUT,
            reply: caller,
        });
        let change = asked().expect("the session change was sent");
        drop(gave_up);
        lane.handle(Msg::ForgetClosedCommands);
        answer(&mut lane, &state["id"], "s2");
        assert_eq!(lane.running.as_ref().unwrap().unnamed.len(), 1);
        let frame = json!({"type":"response","command":"new_session","id":change["id"],
            "success":true,"data":{"cancelled":false}});
        lane.route_frame(
            Decoded::from_value(frame.clone(), frame.to_string().into_bytes()),
            None,
        );
        let state = asked().expect("the lane asks where the change led");
        answer(&mut lane, &state["id"], "s3");
        assert_eq!(behind.await.unwrap().unwrap(), None);
        // The replacement of this omp never answers for it: a waiting command ends with its own omp.
        lane.set_session(None);
        let orphan = page(&mut lane);
        drop(lane.cleanup());
        assert!(orphan.await.is_err());
    }

    #[tokio::test]
    async fn codex_r11_omp_snapshot_before_first_prompt_returns_pending_handoff() {
        // R11 P1-2: `A -> OMP -> C` before OMP's first prompt: the snapshot is A's context, not empty.
        let (mut lane, _rx, _keep, mut frames) = omp_handoff_lane("tab-r11-snapshot");
        let (reply, answered) = oneshot::channel();
        let command = RawValue::from_string(r#"{"type":"get_messages"}"#.into()).unwrap();
        lane.stock(7, &command, None, reply);
        answered.await.unwrap().unwrap();
        let frame = frames.try_recv().unwrap();
        let (_, bin) = frame.parts();
        let response: Value = serde_json::from_slice(bin.unwrap()).unwrap();
        assert_eq!(response["success"], true);
        let messages = response["data"]["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(
            messages[0]["content"][0]["text"],
            "Account A: codename ORION"
        );
        assert_eq!(messages[1]["role"], "assistant");
        // The snapshot reads the handoff; the first prompt still delivers it.
        assert_eq!(lane.handoff.staged().len(), 2);
    }

    #[test]
    fn codex_r16_b2a_b5_a_journaled_mail_is_read_as_the_user_turn_it_was_live() {
        // R16 B2a × B5: stock journals the mail that woke the tab (handoff A in front of the question) as a top-level
        // `custom_message` `momo.mail` row. The tail must read it as the live `custom` mail main makes a user turn
        // (`compactHistory`), in either content shape; another custom message (an advisor card) stays out.
        let context = "Continue this conversation seamlessly.\nUser: A\n\nCurrent user message:\n";
        let rows = [
            json!({"type": "session", "id": "b2a-b5"}),
            json!({"type": "custom_message", "customType": "momo.mail", "display": true,
                "details": {"id": "q1"}, "content": [{"type": "text", "text": context}, {"type": "text", "text": "Q1"}]}),
            json!({"type": "message", "message": {"role": "assistant", "content": [{"type": "text", "text": "R1"}]}}),
            json!({"type": "custom_message", "customType": "advisor", "display": true, "content": "note"}),
            json!({"type": "custom_message", "customType": "momo.mail", "display": true,
                "details": {"id": "q2"}, "content": "Q2"}),
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        std::fs::write(
            &path,
            rows.iter()
                .map(|row| format!("{row}\n"))
                .collect::<String>(),
        )
        .unwrap();
        let messages = stock_session_tail(path.to_str().unwrap());
        assert_eq!(
            messages,
            vec![
                json!({"role": "custom", "customType": "momo.mail",
                    "content": [{"type": "text", "text": context}, {"type": "text", "text": "Q1"}]}),
                json!({"role": "assistant", "content": [{"type": "text", "text": "R1"}]}),
                json!({"role": "custom", "customType": "momo.mail", "content": "Q2"}),
            ]
        );
    }

    #[test]
    fn codex_r16_b2b_a_long_korean_session_cut_inside_a_character_keeps_its_trailing_messages() {
        // R16 B2b: A valid UTF-8 session over 1 MiB whose 1 MiB cut lands on a continuation byte of a Korean character
        // must still read its trailing messages (it read none: the cut tail was not valid UTF-8).
        let mut body = Vec::new();
        for i in 0..400 {
            let role = if i % 2 == 0 { "user" } else { "assistant" };
            let text = format!("{i}번째 메시지: {}", "한국어 대화 내용입니다. ".repeat(200));
            let line = json!({"type": "message", "message": {"role": role, "content": text}});
            body.extend_from_slice(line.to_string().as_bytes());
            body.push(b'\n');
        }
        assert!(body.len() > 1 << 20);
        let file = (0..8)
            .map(|pad| {
                let mut file = body.clone();
                file.extend_from_slice(
                    format!("{{\"type\":\"pad\",\"p\":\"{}\"}}\n", "x".repeat(pad)).as_bytes(),
                );
                file
            })
            .find(|file| (0x80..0xC0).contains(&file[file.len() - (1 << 20)]))
            .expect("a cut on a continuation byte");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        std::fs::write(&path, &file).unwrap();
        let messages = stock_session_tail(path.to_str().unwrap());
        assert!(messages.len() >= 40, "read {} messages", messages.len());
        assert!(
            messages.last().unwrap()["content"]
                .as_str()
                .unwrap()
                .starts_with("399번째"),
            "the last message is the session's last"
        );
    }

    #[tokio::test]
    async fn codex_r16_b7_wsl_snapshot_merges_a_with_the_guest_slash_turn() {
        // R16 B7 (WSL): A stays staged while a stock template/skill turn ran in the guest. The switch's snapshot asks the
        // guest and answers A, then that completed turn (it answered A alone and dropped the turn).
        let (mut lane, _rx, _keep, mut frames) = omp_handoff_lane("tab-r16-wsl-snapshot");
        let (guest, mut queue) = wsl_lane::Active::capturing();
        lane.wsl_active = Some(guest);
        let (reply, answered) = oneshot::channel();
        let command = RawValue::from_string(r#"{"type":"get_messages"}"#.into()).unwrap();
        lane.stock(21, &command, None, reply);
        let request = queue
            .try_recv()
            .expect("the snapshot must ask the WSL guest");
        assert_eq!(request.fixture_type(), "get_messages");
        let guest_answer = json!({"type": "response", "command": "get_messages", "success": true, "id": "gui-21",
        "data": {"messages": [
            {"role": "user", "content": "/skill:review the diff"},
            {"role": "assistant", "content": [{"type": "text", "text": "Reviewed."}]},
        ]}});
        lane.wsl_notice(request.guest_answer(guest_answer));
        answered.await.unwrap().unwrap();
        let frame = frames.try_recv().unwrap();
        let (_, bin) = frame.parts();
        let response: Value = serde_json::from_slice(bin.unwrap()).unwrap();
        let messages = response["data"]["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 4, "{response}");
        assert_eq!(
            messages[0]["content"][0]["text"],
            "Account A: codename ORION"
        );
        assert_eq!(messages[2]["content"], "/skill:review the diff");
        assert_eq!(messages[3]["content"][0]["text"], "Reviewed.");
        assert_eq!(lane.handoff.staged().len(), 2);
    }

    async fn next_settlement(rx: &mut mpsc::UnboundedReceiver<Msg>) -> Msg {
        loop {
            let message = rx.recv().await.unwrap();
            if matches!(
                message,
                Msg::GuestSettled { .. } | Msg::HandoffResolved { .. }
            ) {
                return message;
            }
        }
    }

    #[tokio::test]
    async fn codex_r11_wsl_refused_first_prompt_restores_handoff() {
        // R11 P1-3 / R14-6: A guest that refuses the first prompt before its queue gives the handoff back at once.
        let (mut lane, _rx, _keep, _frames) = omp_handoff_lane("tab-r11-wsl");
        lane.wsl_active = Some(wsl_lane::Active::refusing());
        let (reply, answered) = oneshot::channel();
        let command =
            RawValue::from_string(r#"{"type":"prompt","message":"What is the codename?"}"#.into())
                .unwrap();
        lane.stock(8, &command, None, reply);
        assert!(answered.await.unwrap().is_err());
        assert_eq!(lane.handoff.staged().len(), 2);
        assert_eq!(
            lane.handoff.staged()[0].content,
            "Account A: codename ORION"
        );
    }

    fn wsl_first_prompt(
        lane: &mut Lane,
        seq: u64,
    ) -> (
        mpsc::Receiver<wsl_lane::Request>,
        oneshot::Receiver<Result<(), Fault>>,
    ) {
        let (guest, queued) = wsl_lane::Active::capturing();
        lane.wsl_active = Some(guest);
        let (reply, answered) = oneshot::channel();
        let command =
            RawValue::from_string(r#"{"type":"prompt","message":"What is the codename?"}"#.into())
                .unwrap();
        lane.stock(seq, &command, None, reply);
        (queued, answered)
    }

    #[tokio::test]
    async fn codex_r13_cancelled_wsl_first_prompt_is_seen_at_dequeue_and_restored() {
        // R13-3: A caller gone before the guest dequeues its first prompt is seen at the very dequeue; the guest drops
        // it unsent and the handoff comes back.
        let (mut lane, mut rx, _keep, _frames) = omp_handoff_lane("tab-r13-wsl-cancel");
        let (mut queued, answered) = wsl_first_prompt(&mut lane, 9);
        drop(answered);
        let request = queued.recv().await.unwrap();
        assert!(
            request.caller_gone(),
            "the guest must see the cancelled caller at dequeue"
        );
        drop(request);
        let settled = next_settlement(&mut rx).await;
        assert!(matches!(
            settled,
            Msg::GuestSettled {
                outcome: GuestOutcome::NotRun,
                ..
            }
        ));
        lane.handle(settled);
        assert_eq!(lane.handoff.staged().len(), 2);
    }

    #[tokio::test]
    async fn codex_r13_guest_that_ran_a_cancelled_first_prompt_consumes_the_handoff() {
        // R13-5: The caller is gone, but the guest took the input: the history went into that turn.
        let (mut lane, mut rx, _keep, _frames) = omp_handoff_lane("tab-r13-wsl-ran");
        let (mut queued, answered) = wsl_first_prompt(&mut lane, 10);
        let request = queued.recv().await.unwrap();
        drop(answered);
        request.guest_answered(GuestOutcome::Ran);
        let settled = next_settlement(&mut rx).await;
        lane.handle(settled);
        assert!(!lane.handoff.held());
    }

    #[tokio::test]
    async fn codex_r14_guest_retry_right_after_a_refused_first_input_carries_the_handoff() {
        // R14-6 (reviewer fixture): an image first request is refused at the guest boundary; the text retry queued
        // right after must carry A's history (the restore is visible before the caller hears the refusal).
        let (mut lane, _rx, _keep, _frames) = omp_handoff_lane("tab-r14-retry");
        let (guest, mut queue) = wsl_lane::Active::capturing();
        lane.wsl_active = Some(guest);
        let (a, refused) = oneshot::channel();
        let invalid =
            RawValue::from_string(r#"{"type":"prompt","message":"first","images":[{}]}"#.into())
                .unwrap();
        lane.stock(1, &invalid, None, a);
        assert!(refused.await.unwrap().is_err());
        let (b, _reply) = oneshot::channel();
        let retry = RawValue::from_string(r#"{"type":"prompt","message":"retry"}"#.into()).unwrap();
        lane.stock(2, &retry, None, b);
        let sent = queue.try_recv().unwrap();
        assert!(
            sent.fixture_text().contains("ORION"),
            "retry: {}",
            sent.fixture_text()
        );
    }

    #[tokio::test]
    async fn codex_r14_unsent_guest_prompt_slept_on_the_same_session_keeps_the_handoff() {
        // R14-7 (reviewer fixture): cancelled at dequeue (never sent), then the same session sleeps: the generation
        // changes but the session does not, so the handoff comes back.
        let (mut lane, mut rx, _keep, _frames) = omp_handoff_lane("tab-r14-sleep");
        let (mut queue, answer) = wsl_first_prompt(&mut lane, 17);
        drop(answer);
        let request = queue.recv().await.unwrap();
        assert!(request.caller_gone());
        let (sleep, _) = oneshot::channel();
        lane.sleep(sleep);
        drop(request);
        let settled = next_settlement(&mut rx).await;
        assert!(matches!(
            settled,
            Msg::GuestSettled {
                outcome: GuestOutcome::NotRun,
                ..
            }
        ));
        lane.handle(settled);
        assert_eq!(
            lane.handoff.staged().len(),
            2,
            "sleep on the same session lost the unsent handoff"
        );
    }

    #[tokio::test]
    async fn codex_r14_lost_guest_answer_after_turn_evidence_consumes_the_handoff() {
        // R14-8: The guest wrote the turn (agent_end) and died before the prompt's answer: the evidence decides.
        let (mut lane, mut rx, _keep, _frames) = omp_handoff_lane("tab-r14-lost");
        let (mut queue, _answer) = wsl_first_prompt(&mut lane, 18);
        let request = queue.recv().await.unwrap();
        lane.emit_frame(
            value_frame(&json!({"type": "agent_end", "messages": []})),
            None,
        );
        request.guest_lost();
        let settled = next_settlement(&mut rx).await;
        assert!(matches!(
            settled,
            Msg::GuestSettled {
                outcome: GuestOutcome::Lost,
                ..
            }
        ));
        lane.handle(settled);
        assert!(
            !lane.handoff.held(),
            "a turn the guest ran must not restage A"
        );
    }

    #[tokio::test]
    async fn codex_r14_locally_handled_guest_input_keeps_the_handoff() {
        // R14-9: `agentInvoked: false` ran no turn: the handoff stays for the next input.
        let (mut lane, mut rx, _keep, _frames) = omp_handoff_lane("tab-r14-local");
        let (mut queue, _answer) = wsl_first_prompt(&mut lane, 19);
        let request = queue.recv().await.unwrap();
        request.guest_answered(GuestOutcome::NotRun);
        let settled = next_settlement(&mut rx).await;
        lane.handle(settled);
        assert_eq!(lane.handoff.staged().len(), 2);
    }

    #[tokio::test]
    async fn codex_r14_cancelled_native_command_from_the_ordering_buffer_is_never_written() {
        // R14-4: A caller that gave up while its prompt waited in the ordering buffer is dropped at dequeue.
        let (mut lane, _rx, _keep, _frames) = omp_handoff_lane("tab-r14-buffer");
        let (reply, answered) = oneshot::channel();
        drop(answered);
        let command = RawValue::from_string(
            r#"{"type":"prompt","message":"cancelled before dispatch"}"#.into(),
        )
        .unwrap();
        lane.stock(20, &command, None, reply);
        assert_eq!(
            lane.handoff.staged().len(),
            2,
            "nothing was taken for a cancelled caller"
        );
    }

    #[test]
    fn codex_r14_raw_input_and_session_change_are_refused_while_the_handoff_is_held() {
        // R14-2: Raw `sidecar.send` cannot deliver an input or change the session around the authority.
        let (mut lane, _rx, _keep, _frames) = omp_handoff_lane("tab-r14-raw");
        for frame in [
            r#"{"type":"switch_session","sessionPath":"/d.jsonl"}"#,
            r#"{"type":"prompt","message":"raw first"}"#,
            r#"{"type":"open_session","sessionDir":"/d"}"#,
        ] {
            lane.command(Command::Send(RawValue::from_string(frame.into()).unwrap()));
        }
        assert_eq!(
            lane.handoff.staged().len(),
            2,
            "a refused raw frame leaves the handoff staged"
        );
    }

    #[test]
    fn codex_r14_restart_onto_another_session_drops_the_handoff() {
        // R14-3: `sidecar.restart(resumeSessionPath = D)` before the first input puts the tab on D.
        let (mut lane, _rx, _keep, _frames) = omp_handoff_lane("tab-r14-restart");
        lane.session_path = Some("/sessions/a.jsonl".into());
        lane.quit = true;
        lane.restart(None, Some("/sessions/d.jsonl".into()));
        assert!(!lane.handoff.held());
        let (mut same, _rx2, _keep2, _frames2) = omp_handoff_lane("tab-r14-restart-same");
        same.session_path = Some("/sessions/a.jsonl".into());
        same.quit = true;
        same.restart(None, Some("/sessions/a.jsonl".into()));
        assert_eq!(
            same.handoff.staged().len(),
            2,
            "a restart on the same session keeps it"
        );
    }

    #[test]
    fn codex_r14_same_session_reopen_is_no_change() {
        // R14-1: Reopening the session the tab is on is a no-op in stock: the handoff it held comes back.
        let (mut lane, _rx, _keep, _frames) = omp_handoff_lane("tab-r14-reopen");
        lane.session = Some(Identity {
            session_id: Some("s1".into()),
            session_file: Some("/sessions/a.jsonl".into()),
            session_name: None,
            guest_project: None,
        });
        let key = handoff::Key::Stock {
            spawn: 1,
            id: "gui-1".into(),
        };
        let history = lane.handoff.take().unwrap();
        lane.handoff.own(key.clone(), history, None);
        let reopen = CommandInfo {
            ty: "switch_session".into(),
            session_path: Some("/sessions/a.jsonl".into()),
            ..CommandInfo::default()
        };
        lane.session_change_settled(&key, &reopen);
        assert_eq!(lane.handoff.staged().len(), 2);
        let history = lane.handoff.take().unwrap();
        lane.handoff.own(key.clone(), history, None);
        let other = CommandInfo {
            ty: "switch_session".into(),
            session_path: Some("/sessions/d.jsonl".into()),
            ..CommandInfo::default()
        };
        lane.session_change_settled(&key, &other);
        assert!(!lane.handoff.held());
    }

    #[tokio::test]
    async fn journal_boundary_restart_cannot_recover_a_still_running_direct_turn() {
        reopen_direct_journal(DirectReopen::Restart).await;
    }

    #[tokio::test]
    async fn direct_journal_owner_restart_before_agent_started() {
        reopen_direct_journal(DirectReopen::BeforeStarted).await;
    }

    #[tokio::test]
    async fn direct_journal_owner_dispose_then_open_in_another_lane() {
        reopen_direct_journal(DirectReopen::NewLane).await;
    }

    enum DirectReopen {
        Restart,
        BeforeStarted,
        NewLane,
    }

    async fn reopen_direct_journal(case: DirectReopen) {
        use crate::agent::backends::direct_api::test_support::PartialStream;
        use crate::agent::journal::{JournalEntry, TurnCheckpoint, TurnCheckpointOutcome};
        use crate::agent::{
            AdapterRegistry, DirectApiAdapter, DirectApiProvider, NoopToolExecutor,
        };
        let dir = tempfile::tempdir().unwrap();
        let adapter = || {
            Arc::new(
                DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                    .with_api_key("test")
                    .with_journal_dir(dir.path())
                    .with_transport(Arc::new(PartialStream { fail: false })),
            )
        };
        let first = adapter();
        let mut session = first
            .start(SessionSpec::new("first", dir.path()))
            .await
            .unwrap();
        let handle = session.resume_handle().unwrap().clone();
        let (sink, _tx, _frames) = Events::capture();
        let new_lane = |tab| {
            let (inbox, rx) = mpsc::unbounded_channel();
            let mut registry = AdapterRegistry::new();
            registry.register(adapter());
            let mut agent = AgentBackend::new(first.id(), None, None, Some(handle.clone()));
            agent.registry = Some(Arc::new(registry));
            let mut lane = bare_lane(tab, inbox, sink.clone(), agent);
            lane.cwd = dir.path().to_string_lossy().into_owned();
            (lane, rx)
        };
        let (mut lane, mut rx) = new_lane("first");
        let epoch = lane.agent.current_start_epoch();
        let mut events = session.take_events().unwrap();
        let mut delayed = None;
        let mut blocked = None;
        if matches!(case, DirectReopen::BeforeStarted) {
            // The first start returned, but its AgentStarted is still in flight.
            delayed = Some(StartedAgent {
                adapter: first.clone(),
                session,
                events: None,
                history: vec![],
                committed_switch: None,
            });
        } else {
            first
                .send_turn(&session, TurnInput::text("first"))
                .await
                .unwrap();
            while !matches!(events.recv().await.unwrap(), AgentEvent::TextDelta { .. }) {}
            let session = Arc::new(tokio::sync::Mutex::new(session));
            // Hold stop until the replacement has tried to resume.
            blocked = Some(session.clone().lock_owned().await);
            lane.agent.active = Some(ActiveAgent {
                adapter: first.clone(),
                session_id: "first".into(),
                session,
                pid: None,
                capabilities: first.capabilities(),
                streaming: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            });
            if matches!(case, DirectReopen::NewLane) {
                lane.dispose(Duration::ZERO);
                (lane, rx) = new_lane("second");
            }
        }
        lane.start_agent_backend();
        if matches!(case, DirectReopen::Restart) {
            // Even a replacement that polls first must find its start gate held.
            assert!(lane.agent.start_gate.try_lock().is_err());
        }
        let next = async {
            while let Some(message) = rx.recv().await {
                if let Msg::AgentStarted { result, .. } = message {
                    return result.unwrap();
                }
            }
            panic!("missing replacement")
        };
        tokio::pin!(next);
        assert!(
            tokio::time::timeout(Duration::from_millis(150), &mut next)
                .await
                .is_err(),
            "replacement opened the live journal"
        );
        if let Some(stale) = delayed {
            lane.on_agent_started(1, epoch, Ok(stale), None);
        }
        drop(blocked);
        let mut started = tokio::time::timeout(Duration::from_secs(5), next)
            .await
            .unwrap();
        let store = first.journal_store().unwrap();
        let snap = store.load(&handle.native_id).unwrap();
        assert!(snap.open_turn.is_none());
        if !matches!(case, DirectReopen::BeforeStarted) {
            while !matches!(
                events.recv().await.unwrap(),
                AgentEvent::TurnFinished { .. }
            ) {}
            assert_eq!(snap.last_turn_outcome, Some(TurnCheckpointOutcome::Aborted));
            assert_eq!(snap.messages[1].content, "visible");
            assert_eq!(started.history.len(), 2);
            assert_eq!(
                started
                    .session
                    .resume_handle()
                    .unwrap()
                    .checkpoint_cursor
                    .as_deref(),
                Some("2")
            );
            let path = store.path_for(&handle.native_id).unwrap();
            let raw = std::fs::read_to_string(path).unwrap();
            let mut ends = Vec::new();
            for (i, line) in raw.lines().enumerate().skip(1) {
                assert_eq!(serde_json::from_str::<Value>(line).unwrap()["seq"], i);
                if let JournalEntry::Checkpoint {
                    turn: Some(TurnCheckpoint::Finished { outcome, recovered }),
                    ..
                } = serde_json::from_str(line).unwrap()
                {
                    ends.push((outcome, recovered));
                }
            }
            assert_eq!(ends, [(TurnCheckpointOutcome::Aborted, false)]);
        }
        started.adapter.stop(&mut started.session).await.unwrap();
    }

    struct SeededDirectAdapter;

    impl AgentAdapter for SeededDirectAdapter {
        fn id(&self) -> BackendId {
            BackendId::DirectApi(crate::agent::types::DirectApiProvider::Anthropic)
        }
        fn capabilities(&self) -> AgentCapabilities {
            AgentCapabilities::direct_api()
        }
        fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
            Box::pin(async move {
                InstalledBackend::available(
                    self.id(),
                    crate::agent::types::DiscoverySource::EnvironmentCredentials,
                )
            })
        }
        fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
            let backend = self.id();
            let caps = self.capabilities();
            Box::pin(async move {
                let (_tx, rx) = tokio::sync::mpsc::channel(8);
                Ok(
                    AgentSession::new(spec.session_id, backend, caps, rx).with_resume_handle(
                        crate::agent::types::ResumeHandle::new(backend, "direct:seeded-1"),
                    ),
                )
            })
        }
        fn send_turn<'a>(
            &'a self,
            _session: &'a AgentSession,
            _input: TurnInput,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }
        fn interrupt<'a>(
            &'a self,
            _session: &'a AgentSession,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }
        fn stop<'a>(
            &'a self,
            _session: &'a mut AgentSession,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn a_fresh_worker_retries_an_auth_rejection_during_adapter_start() {
        let dir = tempfile::tempdir().unwrap();
        let registry = crate::accounts::registry_for_dir(dir.path());
        let backend = SeededDirectAdapter.id();
        let [first, second] = ["first", "second"].map(|label| {
            registry
                .add_api(crate::accounts::AddApiRequest {
                    backend,
                    label: label.into(),
                    api_key: format!("test-{label}"),
                    custom_base_url: None,
                })
                .account
                .unwrap()
        });
        let mut adapters = crate::agent::AdapterRegistry::new();
        adapters.register(Arc::new(SeededDirectAdapter));
        let mut agent =
            AgentBackend::new(backend, Some(first.cached_models[0].id.clone()), None, None);
        agent.accounts_override = Some(registry);
        agent.registry = Some(Arc::new(adapters));
        agent.account_id = Some(first.id);
        let (inbox, mut rx) = mpsc::unbounded_channel();
        let (events, _tx, _frames) = Events::capture();
        let mut lane = bare_lane("worker-login", inbox, events, agent);
        lane.cwd = dir.path().to_string_lossy().into_owned();
        lane.is_new = true;
        lane.spawn_rotation = SpawnRotation::AlreadySelected;
        lane.spawn_pool = Some(crate::usage::rotation::WorkerPool {
            role: "worker".into(),
            ..Default::default()
        });
        lane.on_agent_started(
            1,
            lane.agent.current_start_epoch(),
            Err(Fault::new("invalid_grant", "Sign-in expired")),
            None,
        );
        assert_eq!(lane.agent.account_id.as_ref(), Some(&second.id));
        assert_eq!(lane.status, "starting");
        lane.handle(rx.recv().await.unwrap());
        assert_eq!(lane.status, "ready");
        assert!(lane.spawn_pool.is_none());
        lane.stop_agent();
    }

    #[tokio::test]
    async fn codex_r16_a_new_direct_api_journal_reaches_the_pool_before_any_turn() {
        // R16 B3: A switch into Direct API writes its journal (seeded with the prior conversation) at start. Its resume
        // handle must reach the pool then, not only at the first turn or at sleep: a quit before any message would
        // otherwise relaunch the tab on a new, empty journal.
        let (inbox, _rx) = mpsc::unbounded_channel();
        let (events, _frames_tx, mut frames) = Events::capture();
        let backend = BackendId::DirectApi(crate::agent::types::DirectApiProvider::Anthropic);
        let mut agent = AgentBackend::new(backend, Some("claude-sonnet-4-6".into()), None, None);
        agent.start_in_flight = true;
        let mut lane = bare_lane("tab-r16-seeded", inbox, events, agent);
        lane.quiet = false;
        let adapter: Arc<dyn AgentAdapter> = Arc::new(SeededDirectAdapter);
        let session = adapter
            .start(SessionSpec::new("tab-r16-seeded", "/repo"))
            .await
            .unwrap();
        let epoch = lane.agent.current_start_epoch();
        lane.on_agent_started(
            1,
            epoch,
            Ok(StartedAgent {
                adapter,
                session,
                events: None,
                history: Vec::new(),
                committed_switch: None,
            }),
            None,
        );
        let mut handles = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            let (head, _) = frame.parts();
            let head: Value = serde_json::from_slice(head).unwrap();
            if head["event"] == "sidecar.resumeHandle" {
                handles.push(head["data"]["resumeHandle"]["nativeId"].clone());
            }
        }
        assert_eq!(handles, [json!("direct:seeded-1")]);
    }

    #[test]
    fn omp_live_state_accepts_fresh_stock_rate_without_visible_deltas() {
        let mut live = OmpLiveState::default();
        let rate = br#"{"type":"token_rate","rate":45}"#;
        live.observe_frame_at("token_rate", rate, 50);
        assert_eq!(live.output_rate.read(), None);
        live.observe_frame_at("agent_start", b"{}", 100);
        live.observe_frame_at("token_rate", rate, 200);
        assert_eq!(live.output_rate.read(), Some((45.0, false)));
        live.observe_frame_at("token_rate", br#"{"rate":0}"#, 2201);
        live.observe_frame_at("tool_execution_start", b"{}", 2300);
        live.observe_frame_at("token_rate", br#"{"rate":999}"#, 2400);
        assert_eq!(live.snapshot().output_rate, Some((45.0, false)));
        live.observe_frame_at("tool_execution_end", b"{}", 32500);
        assert_eq!(live.snapshot().output_rate, Some((45.0, false)));
        live.observe_frame_at("token_rate", br#"{"rate":51}"#, 32600);
        assert_eq!(live.snapshot().output_rate, Some((51.0, false)));
        live.observe_frame_at("agent_end", b"{}", 32700);
        assert_eq!(live.snapshot().output_rate, None);
    }

    #[test]
    fn omp_live_state_uses_partial_output_once_then_settles_at_message_end() {
        let mut live = OmpLiveState::default();
        live.observe_frame_at("agent_start", b"{}", 100);
        for (at, kind, output) in [
            (1000, "thinking_delta", 0),
            (1250, "text_delta", 0),
            (1500, "toolcall_delta", 10),
            (1750, "toolcall_delta", 10),
        ] {
            let raw = json!({
                "message":{"role":"assistant","usage":{"input":90000,"cacheRead":20000,"output":output}},
                "assistantMessageEvent":{"type":kind,"delta":"abcd"}
            });
            live.observe_frame_at("message_update", raw.to_string().as_bytes(), at);
            if at == 1250 {
                assert_eq!(live.snapshot().pending_tokens, 2);
                assert_eq!(live.output_rate.read(), Some((2000.0 / 1150.0, true)));
            }
        }
        assert_eq!(live.snapshot().pending_tokens, 10);
        assert_eq!(live.output_rate.read(), Some((10_000.0 / 1650.0, false)));
        live.observe_frame_at(
            "message_end",
            br#"{"message":{"role":"assistant","usage":{"output":15}}}"#,
            1900,
        );
        assert_eq!(live.snapshot().pending_tokens, 0);
        assert_eq!(live.output_rate.read(), Some((15_000.0 / 1800.0, false)));
        live.observe_frame_at("agent_end", b"{}", 1950);
        assert_eq!(live.output_rate.read(), None);
    }

    #[test]
    fn omp_live_state_tracks_thinking_tools_model_and_clears_on_agent_end() {
        let mut live = OmpLiveState::default();
        live.observe_frame("agent_start", br#"{"type":"agent_start"}"#);
        assert_eq!(live.snapshot().phase.as_deref(), Some("starting"));

        live.observe_frame(
            "message_update",
            br#"{"type":"message_update","message":{"role":"assistant","provider":"anthropic","model":"claude-opus-4-6"},"assistantMessageEvent":{"type":"thinking_delta","delta":"..."}}"#,
        );
        let snap = live.snapshot();
        assert_eq!(snap.phase.as_deref(), Some("thinking"));
        live.observe_frame("token_rate", br#"{"type":"token_rate","rate":32.5}"#);
        assert_eq!(live.snapshot().output_rate, Some((32.5, false)));
        assert_eq!(snap.model.as_deref(), Some("anthropic/claude-opus-4-6"));
        assert_eq!(snap.tool, None);

        live.observe_frame(
            "tool_execution_start",
            br#"{"type":"tool_execution_start","toolCallId":"c1","toolName":"bash","args":{"command":"cargo test"}}"#,
        );
        let snap = live.snapshot();
        assert_eq!(snap.phase.as_deref(), Some("tool_running"));
        assert_eq!(snap.output_rate, Some((32.5, false)));
        assert_eq!(
            snap.tool,
            Some(("bash".into(), json!({"command": "cargo test"})))
        );

        live.observe_frame(
            "tool_execution_end",
            br#"{"type":"tool_execution_end","toolCallId":"c1","toolName":"bash"}"#,
        );
        let snap = live.snapshot();
        assert_eq!(snap.phase.as_deref(), Some("thinking"));
        assert_eq!(
            snap.tool,
            Some(("bash".into(), json!({"command": "cargo test"})))
        );

        live.observe_frame("agent_end", br#"{"type":"agent_end","messages":[]}"#);
        let snap = live.snapshot();
        assert_eq!(snap.phase, None);
        assert_eq!(snap.tool, None);
    }
}

#[cfg(test)]
#[tokio::test]
async fn a_full_stream_window_pauses_the_reader_and_admits_control_in_fifo_order() {
    for (size, limit) in [(1, STREAM_WINDOW_EVENTS), (STREAM_WINDOW / 2, 2)] {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let input = StreamInput::new(&tx);
        let pump = input.pump(async {
            for index in 0..=limit {
                assert!(input.send(
                    Msg::Stderr {
                        spawn_id: 1,
                        text: index.to_string()
                    },
                    size
                ));
                tokio::task::yield_now().await;
            }
        });
        tokio::pin!(pump);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        for i in 0..limit {
            assert!(pump.as_mut().poll(&mut cx).is_pending());
            assert!(matches!(rx.try_recv(), Ok(Msg::Stderr { text, .. }) if text == i.to_string()));
        }
        let Ok(Msg::StreamDrained(done)) = rx.try_recv() else {
            panic!("missing stream fence")
        };
        assert!(pump.as_mut().poll(&mut cx).is_pending());
        assert!(tx.send(Msg::AllExited).is_ok());
        assert!(matches!(rx.try_recv(), Ok(Msg::AllExited)));
        done.send(()).unwrap();
        pump.await;
        assert!(matches!(rx.try_recv(), Ok(Msg::Stderr { text, .. }) if text == limit.to_string()));
        assert!(rx.try_recv().is_err());
    }
}

#[cfg(test)]
#[tokio::test]
async fn inbox_drain_waits_for_a_send_accepted_just_before_close() {
    use futures_util::FutureExt;

    // A bounded channel exposes the interval inside an unbounded send between
    // admission and publication. No scheduling or thread timing is needed.
    let (inbox, mut messages) = mpsc::channel(2);
    let permit = inbox.try_reserve().unwrap();
    let query = inbox.try_reserve().unwrap();
    messages.close();
    assert!(matches!(
        messages.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    let mut drain = std::pin::pin!(drain_closed_inbox(false, |cx| messages.poll_recv(cx)));
    assert!(
        drain.as_mut().now_or_never().is_none(),
        "drain returned before publication"
    );
    let (reply, mut exited) = oneshot::channel();
    permit.send(Msg::Seq(1, Command::WhenExited(reply)));
    assert!(drain.as_mut().now_or_never().is_none());
    assert_eq!(exited.try_recv(), Ok(false));
    let (reply, mut response) = oneshot::channel();
    query.send(Msg::IsBusy(reply));
    assert!(drain.now_or_never().is_some());
    assert_eq!(
        response.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    );
}

#[cfg(test)]
#[tokio::test]
async fn lane_end_releases_pending_queries_and_preserves_the_exit_proof_with_senders_alive() {
    use futures_util::FutureExt;

    let (inbox, mut messages) = mpsc::unbounded_channel();
    let (events, _tx, _frames) = Events::capture();
    let mut lane = codex_r10_lane_tests::bare_lane(
        "closing-with-queries",
        inbox.clone(),
        events,
        AgentBackend::new(BackendId::Omp, None, None, None),
    );
    lane.wsl_exit = Some(watch::channel(false).1);
    let (reply, mut exited) = oneshot::channel();
    assert!(inbox.send(Msg::Seq(2, Command::WhenExited(reply))).is_ok());
    let client = super::LocalLane { inbox };
    let mut query = std::pin::pin!(client.local_spawn());
    assert_eq!(query.as_mut().now_or_never(), None);

    // Neither the client nor the lane drops its sender to let the drain finish.
    lane.end(&mut messages)
        .now_or_never()
        .expect("waiting on live senders");
    assert!(client.inbox.is_closed());
    assert_eq!(query.now_or_never(), Some(None));
    assert_eq!(exited.try_recv(), Ok(false));
}

#[cfg(test)]
#[tokio::test]
async fn pipe_burst_delivers_terminal_frames_before_exit_with_the_hub_paused() {
    const CHILD: &str = "MOMO_PIPE_BURST_FIXTURE";
    const COUNT: usize = STREAM_WINDOW_EVENTS + 16;
    if std::env::var_os(CHILD).is_some() {
        use std::io::{Read, Write};
        let mut burst = String::from("\n");
        for i in 0..COUNT {
            burst.push_str(&format!("{{\"n\":{i}}}\n"));
        }
        let mut stdout = std::io::stdout().lock();
        stdout.write_all(burst.as_bytes()).unwrap();
        stdout.flush().unwrap();
        // The parent has now held back the first hub acknowledgement.
        std::io::stdin().read_exact(&mut [0]).unwrap();
        stdout.write_all(b"{\"type\":\"tool_execution_end\"}\n{\"type\":\"turn_end\"}\n{\"type\":\"agent_end\"}").unwrap();
        stdout.flush().unwrap();
        std::process::exit(0);
    }
    let (inbox, mut rx) = mpsc::unbounded_channel();
    let (events, _tx, _frames) = Events::capture();
    let mut lane = codex_r10_lane_tests::bare_lane(
        "pipe-exit",
        inbox,
        events,
        AgentBackend::new(BackendId::Omp, None, None, None),
    );
    let mut start = Start {
        bin: std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        args: vec![
            "--exact".into(),
            "sidecar::lane::pipe_burst_delivers_terminal_frames_before_exit_with_the_hub_paused"
                .into(),
            "--nocapture".into(),
        ],
        env: std::env::vars()
            .chain([(CHILD.into(), "1".into())])
            .collect(),
        cwd: std::env::current_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        shell: false,
    };
    lane.start_process(1, &mut start, None, None, None);
    let run = lane.running.as_ref().unwrap();
    let mut exited = run.confirmed_exit.clone();
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut received = Vec::new();
        let mut first_window = None;
        loop {
            match rx.recv().await.unwrap() {
                Msg::Frame { frame, .. } => received.push(frame.value),
                Msg::StreamDrained(ack) => {
                    if first_window.is_none() {
                        first_window = Some(received.len());
                        run.proc
                            .stdin
                            .send(StdinMsg::Line(vec![b'x']))
                            .await
                            .unwrap();
                        exited.wait_for(|done| *done).await.unwrap();
                        tokio::time::sleep(lane.stderr_drain * 3).await;
                    }
                    let _ = ack.send(());
                }
                Msg::ChildExit { exit, .. } => {
                    assert_eq!(exit.code, Some(0));
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(received.len(), COUNT + 3, "child exit overtook its pipe");
        for (i, event) in received[..COUNT].iter().enumerate() {
            assert_eq!(event["n"], i);
        }
        assert_eq!(received[COUNT]["type"], "tool_execution_end");
        assert_eq!(received[COUNT + 1]["type"], "turn_end");
        assert_eq!(received[COUNT + 2]["type"], "agent_end");
        assert_eq!(first_window, Some(STREAM_WINDOW_EVENTS));
    })
    .await
    .expect("a stalled pipe blocked exit");
}
