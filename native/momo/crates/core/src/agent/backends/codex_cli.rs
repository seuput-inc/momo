//! Concrete [`AgentAdapter`] for Codex CLI (`codex exec --json`, `codex resume <id>`, and
//! `codex app-server` JSON-RPC 2.0).
//!
//! Spawns the user's installed `codex` CLI directly over `tokio::process` pipes, feeds stdout
//! JSONL lines through [`CodexStreamParser`], persists `thread_id` across turns and hibernation,
//! and cleanly cancels active processes on `interrupt`, `hibernate`, or `stop`.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use super::detect::{
    CliCommandSpec, DiscoveryEnv, TurnCancelSlot, build_tokio_command, detect_cli, detect_cli_in,
    finish_cli_child, format_nonzero_exit, spawn_bounded_stderr, spawn_managed_child,
};
use crate::agent::adapter::{AgentAdapter, AgentSession, BoxFuture};
use crate::agent::journal::{CliTranscriptJournal, JournalStore};
use crate::agent::parsers::codex_stream::CodexStreamParser;
use crate::agent::types::{
    AgentCapabilities, AgentError, AgentEvent, ApprovalDecision, ApprovalMode, BackendId,
    DiscoverySource, InstalledBackend, ProviderCliKind, ResumeHandle, SessionLifecycleState,
    SessionSpec, TurnFinishReason, TurnInput,
};

const EVENT_CHANNEL_CAPACITY: usize = 256;

/// Transport strategy used by [`CodexCliAdapter`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexTransportMode {
    /// Per-turn non-interactive `codex exec --json` / `codex exec resume --json`.
    #[default]
    ExecJson,
    /// Persistent `codex app-server` JSON-RPC 2.0 session over NDJSON stdio.
    AppServer,
}

/// Maps Momo [`ApprovalMode`] onto Codex CLI execution policy flags.
pub const fn codex_approval_args(mode: ApprovalMode) -> &'static [&'static str] {
    match mode {
        ApprovalMode::Ask => &["--ask-for-approval", "on-request"],
        ApprovalMode::AutoApprove => &["--full-auto"],
        ApprovalMode::ReadOnly => &["--sandbox", "read-only"],
        ApprovalMode::FullAccess => &["--dangerously-bypass-approvals-and-sandbox"],
    }
}

/// Builds the `codex exec --json` (or `codex exec resume --json <id>`) command spec for one turn.
///
/// Always appends `-` so the prompt is delivered safely over piped stdin without OS argv limits.
pub fn build_codex_exec_command(
    binary: PathBuf,
    spec: &SessionSpec,
    turn: &TurnInput,
    resume_id: Option<&str>,
    is_windows: bool,
) -> CliCommandSpec {
    let effective_resume = resume_id
        .filter(|id| !id.is_empty())
        .or_else(|| spec.resume.as_ref().map(|handle| handle.native_id.as_str()))
        .filter(|id| !id.is_empty());

    let mut args = vec!["exec".to_owned()];
    if effective_resume.is_some() {
        args.push("resume".to_owned());
    }
    args.push("--json".to_owned());

    let effective_model = turn
        .model_override
        .as_deref()
        .filter(|model| !model.is_empty())
        .or_else(|| spec.model.as_deref().filter(|model| !model.is_empty()));
    if let Some(model) = effective_model {
        args.push("--model".to_owned());
        args.push(model.to_owned());
    }

    args.extend(
        codex_approval_args(spec.approval_mode)
            .iter()
            .map(|s| (*s).to_owned()),
    );

    if effective_resume.is_none() {
        args.push("-C".to_owned());
        args.push(spec.cwd.to_string_lossy().into_owned());
    }

    args.extend(spec.extra_args.iter().cloned());

    if let Some(id) = effective_resume {
        args.push(id.to_owned());
    }
    args.push("-".to_owned());

    CliCommandSpec::new(binary, args, is_windows)
}

/// Builds a direct `codex resume <id>` invocation spec for interactive resume handoff.
pub fn build_codex_resume_command(
    binary: PathBuf,
    resume_id: &str,
    spec: &SessionSpec,
    is_windows: bool,
) -> CliCommandSpec {
    let mut args = vec!["resume".to_owned()];
    if let Some(model) = spec.model.as_deref().filter(|m| !m.is_empty()) {
        args.push("--model".to_owned());
        args.push(model.to_owned());
    }
    args.extend(
        codex_approval_args(spec.approval_mode)
            .iter()
            .map(|s| (*s).to_owned()),
    );
    args.extend(spec.extra_args.iter().cloned());
    args.push(resume_id.to_owned());
    CliCommandSpec::new(binary, args, is_windows)
}

/// Builds the persistent `codex app-server` command spec.
pub fn build_codex_app_server_command(
    binary: PathBuf,
    spec: &SessionSpec,
    is_windows: bool,
) -> CliCommandSpec {
    let mut args = vec!["app-server".to_owned()];
    args.extend(spec.extra_args.iter().cloned());
    CliCommandSpec::new(binary, args, is_windows)
}

/// JSON-RPC 2.0 `initialize` frame sent upon connecting to `codex app-server`.
pub fn app_server_initialize_frame(request_id: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "method": "initialize",
        "params": {
            "clientInfo": {
                "name": "momo",
                "version": env!("CARGO_PKG_VERSION"),
            }
        }
    })
}

/// JSON-RPC 2.0 `thread/start` frame for opening a new Codex `app-server` thread.
pub fn app_server_thread_start_frame(request_id: u64, cwd: &Path, model: Option<&str>) -> Value {
    let mut params = serde_json::Map::new();
    params.insert(
        "cwd".to_owned(),
        Value::String(cwd.to_string_lossy().into_owned()),
    );
    if let Some(model) = model.filter(|m| !m.is_empty()) {
        params.insert("model".to_owned(), Value::String(model.to_owned()));
    }
    json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "method": "thread/start",
        "params": Value::Object(params),
    })
}

/// JSON-RPC 2.0 `thread/resume` frame for reattaching to an existing Codex `threadId`.
pub fn app_server_thread_resume_frame(request_id: u64, thread_id: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "method": "thread/resume",
        "params": {
            "threadId": thread_id,
        }
    })
}

/// JSON-RPC 2.0 `turn/start` frame submitting one user prompt to an open `app-server` thread.
pub fn app_server_turn_start_frame(request_id: u64, thread_id: &str, prompt: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "method": "turn/start",
        "params": {
            "threadId": thread_id,
            "input": [{ "type": "text", "text": prompt }],
        }
    })
}

/// JSON-RPC 2.0 `turn/interrupt` frame requesting cooperative turn cancellation.
pub fn app_server_turn_interrupt_frame(
    request_id: u64,
    thread_id: &str,
    turn_id: Option<&str>,
) -> Value {
    let mut params = serde_json::Map::new();
    params.insert("threadId".to_owned(), Value::String(thread_id.to_owned()));
    if let Some(id) = turn_id.filter(|id| !id.is_empty()) {
        params.insert("turnId".to_owned(), Value::String(id.to_owned()));
    }
    json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "method": "turn/interrupt",
        "params": Value::Object(params),
    })
}

/// JSON-RPC 2.0 response frame replying to a Codex `app-server` approval request.
pub fn app_server_approval_response_frame(request_id: Value, decision: &ApprovalDecision) -> Value {
    let result = match decision {
        ApprovalDecision::AllowOnce => json!({ "decision": "accept" }),
        ApprovalDecision::AllowSession => json!({ "decision": "acceptForSession" }),
        ApprovalDecision::Deny { reason } => json!({
            "decision": "decline",
            "reason": reason,
        }),
    };
    json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "result": result,
    })
}

/// Pumps JSONL lines from `reader` through [`CodexStreamParser`] into `tx`, returning the
/// observed [`ResumeHandle`] (if Codex emitted a `thread_id` / `threadId`).
pub async fn pump_codex_stream<R: AsyncBufRead + Unpin>(
    reader: R,
    parser: &mut CodexStreamParser,
    tx: &mpsc::Sender<AgentEvent>,
) -> Result<Option<ResumeHandle>, AgentError> {
    let mut reader = reader;
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader.read_line(&mut line).await?;
        if read == 0 {
            break;
        }
        match parser.parse_line(&line) {
            Ok(events) => {
                for event in events {
                    if tx.send(event).await.is_err() {
                        return Ok(parser.resume_handle());
                    }
                }
            }
            Err(error) => {
                let _ = tx
                    .send(AgentEvent::Error {
                        code: error.code().to_owned(),
                        message: error.to_string(),
                        retryable: false,
                    })
                    .await;
            }
        }
    }
    Ok(parser.resume_handle())
}

fn extract_turn_id_from_map(map: &serde_json::Map<String, Value>) -> Option<String> {
    map.get("turnId")
        .or_else(|| map.get("turn_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            map.get("turn")
                .and_then(Value::as_object)
                .and_then(|turn| turn.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
}

fn extract_turn_id_from_line(raw_line: &str) -> Option<String> {
    let value: Value = serde_json::from_str(raw_line.trim()).ok()?;
    let obj = value.as_object()?;
    extract_turn_id_from_map(obj).or_else(|| {
        obj.get("params")
            .and_then(Value::as_object)
            .and_then(extract_turn_id_from_map)
    })
}

fn parse_jsonrpc_error(err: &Value) -> (String, String, bool) {
    if let Some(obj) = err.as_object() {
        let code = match obj.get("code") {
            Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_owned(),
            Some(Value::Number(n)) => format!("rpc_error_{n}"),
            _ => "codex_rpc_error".to_owned(),
        };
        let message = obj
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Codex app-server RPC request failed")
            .to_owned();
        let retryable = obj
            .get("retryable")
            .and_then(Value::as_bool)
            .or_else(|| {
                obj.get("data")
                    .and_then(Value::as_object)
                    .and_then(|d| d.get("retryable"))
                    .and_then(Value::as_bool)
            })
            .unwrap_or(false);
        (code, message, retryable)
    } else if let Some(msg) = err.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        ("codex_rpc_error".to_owned(), msg.to_owned(), false)
    } else {
        (
            "codex_rpc_error".to_owned(),
            "Codex app-server RPC request failed".to_owned(),
            false,
        )
    }
}

#[derive(Clone)]
struct PendingAppServerTurn {
    rpc_id: u64,
    turn_gen: Option<u64>,
    turn_id: Option<String>,
}

/// Per-turn generation tracker for persistent `codex app-server` streams.
///
/// Tracks pending `turn/start` JSON-RPC requests explicitly by `rpc_id` (so late notifications
/// such as `thread/tokenUsage/updated` from an earlier turn never consume a pending RPC entry)
/// while capturing each turn's `turn_gen` in FIFO order (and binding it to the server-assigned
/// `turn_id` once observed) so events from an earlier turn are ALWAYS stamped with that turn's
/// original generation even after a newer turn has been dispatched.
#[derive(Default)]
struct AppServerTurnTracker {
    pending_rpcs: HashMap<u64, PendingAppServerTurn>,
    pending_turns: VecDeque<PendingAppServerTurn>,
    in_flight: Option<Option<u64>>,
    by_turn_id: HashMap<String, Option<u64>>,
}

impl AppServerTurnTracker {
    fn enqueue(&mut self, rpc_id: u64, turn_gen: Option<u64>, turn_id: Option<String>) {
        if self.pending_rpcs.len() >= 64
            && let Some(&oldest_rpc_id) = self.pending_rpcs.keys().min()
        {
            self.pending_rpcs.remove(&oldest_rpc_id);
            if let Some(pos) = self
                .pending_turns
                .iter()
                .position(|item| item.rpc_id == oldest_rpc_id)
            {
                self.pending_turns.remove(pos);
            }
        }
        while self.pending_turns.len() >= 64 {
            if let Some(evicted) = self.pending_turns.pop_front() {
                self.pending_rpcs.remove(&evicted.rpc_id);
            }
        }
        let entry = PendingAppServerTurn {
            rpc_id,
            turn_gen,
            turn_id,
        };
        self.pending_rpcs.insert(rpc_id, entry.clone());
        self.pending_turns.push_back(entry);
    }

    fn cancel_rpc(&mut self, rpc_id: u64) {
        self.pending_rpcs.remove(&rpc_id);
        if let Some(pos) = self
            .pending_turns
            .iter()
            .position(|item| item.rpc_id == rpc_id)
        {
            self.pending_turns.remove(pos);
        }
    }

    fn record_turn_id(&mut self, turn_id: String, turn_gen: Option<u64>) {
        if self.by_turn_id.len() >= 64
            && let Some(oldest) = self
                .by_turn_id
                .iter()
                .min_by_key(|(_, g)| g.unwrap_or(0))
                .map(|(k, _)| k.clone())
        {
            self.by_turn_id.remove(&oldest);
        }
        self.by_turn_id.insert(turn_id, turn_gen);
    }

    fn observe_raw_line(&mut self, raw_line: &str) -> Vec<(Option<u64>, AgentEvent)> {
        let Ok(value) = serde_json::from_str::<Value>(raw_line.trim()) else {
            return Vec::new();
        };
        let Some(obj) = value.as_object() else {
            return Vec::new();
        };
        if obj.contains_key("method") {
            return Vec::new();
        }
        let Some(rpc_id) = obj.get("id").and_then(Value::as_u64) else {
            return Vec::new();
        };
        if let Some(err_val) = obj.get("error").filter(|v| !v.is_null()) {
            let (code, message, retryable) = parse_jsonrpc_error(err_val);
            if let Some(failed) = self.pending_rpcs.remove(&rpc_id) {
                if let Some(pos) = self
                    .pending_turns
                    .iter()
                    .position(|item| item.rpc_id == rpc_id)
                {
                    self.pending_turns.remove(pos);
                }
                if self.in_flight == Some(failed.turn_gen) {
                    self.in_flight = None;
                }
                return vec![
                    (
                        failed.turn_gen,
                        AgentEvent::Error {
                            code,
                            message,
                            retryable,
                        },
                    ),
                    (
                        failed.turn_gen,
                        AgentEvent::TurnFinished {
                            turn_id: failed.turn_id,
                            reason: TurnFinishReason::Error,
                            resume_handle: None,
                        },
                    ),
                ];
            }
            return vec![(
                None,
                AgentEvent::Error {
                    code,
                    message,
                    retryable,
                },
            )];
        }
        let Some(matched) = self.pending_rpcs.remove(&rpc_id) else {
            return Vec::new();
        };
        if let Some(result) = obj.get("result").and_then(Value::as_object)
            && let Some(turn_id) = extract_turn_id_from_map(result)
        {
            if let Some(pos) = self
                .pending_turns
                .iter()
                .position(|item| item.rpc_id == rpc_id)
            {
                self.pending_turns.remove(pos);
            }
            self.record_turn_id(turn_id, matched.turn_gen);
        }
        Vec::new()
    }

    fn resolve_event(&mut self, raw_line: &str, event: &AgentEvent) -> Option<u64> {
        if matches!(event, AgentEvent::SessionStateChanged { .. }) {
            return None;
        }
        let line_turn_id = extract_turn_id_from_line(raw_line);
        match event {
            AgentEvent::TurnStarted { turn_id, .. } => {
                let effective_id = turn_id.clone().or(line_turn_id);
                let captured = if let Some(ref tid) = effective_id
                    && let Some(&known) = self.by_turn_id.get(tid)
                {
                    known
                } else if let Some(pending) = self.pending_turns.pop_front() {
                    if let Some(tid) = effective_id {
                        self.record_turn_id(tid, pending.turn_gen);
                    }
                    pending.turn_gen
                } else {
                    self.in_flight.flatten()
                };
                self.in_flight = Some(captured);
                captured
            }
            AgentEvent::TurnFinished { turn_id, .. } => {
                let effective_id = turn_id.clone().or(line_turn_id);
                if let Some(ref tid) = effective_id
                    && let Some(known) = self.by_turn_id.remove(tid)
                {
                    if self.in_flight == Some(known) {
                        self.in_flight = None;
                    }
                    known
                } else if let Some(current) = self.in_flight.take() {
                    current
                } else {
                    self.pending_turns
                        .pop_front()
                        .and_then(|item| item.turn_gen)
                }
            }
            AgentEvent::Usage { .. } => {
                if let Some(ref tid) = line_turn_id
                    && let Some(&known) = self.by_turn_id.get(tid)
                {
                    return known;
                }
                self.in_flight.flatten()
            }
            _ => {
                if let Some(ref tid) = line_turn_id
                    && let Some(&known) = self.by_turn_id.get(tid)
                {
                    return known;
                }
                if let Some(current) = self.in_flight {
                    return current;
                }
                if let Some(pending) = self.pending_turns.front() {
                    let turn_gen = pending.turn_gen;
                    if let Some(tid) = line_turn_id {
                        self.record_turn_id(tid, turn_gen);
                    }
                    return turn_gen;
                }
                None
            }
        }
    }

    fn exit_turn_gen(&self) -> Option<u64> {
        self.in_flight
            .flatten()
            .or_else(|| self.pending_turns.back().and_then(|item| item.turn_gen))
    }
}

async fn pump_codex_stream_inner<R: AsyncBufRead + Unpin>(
    mut reader: R,
    parser: &mut CodexStreamParser,
    tx: &mpsc::Sender<(Option<u64>, AgentEvent)>,
    mut on_raw_line: impl FnMut(&str) -> Vec<(Option<u64>, AgentEvent)>,
    mut turn_gen_for: impl FnMut(&str, &AgentEvent) -> Option<u64>,
    runtime: &CodexSessionRuntime,
) -> Result<(Option<ResumeHandle>, bool), AgentError> {
    let mut line = String::new();
    let mut saw_turn_finished = false;
    let mut synced_resume_id: Option<String> = None;
    loop {
        line.clear();
        let read = reader.read_line(&mut line).await?;
        if read == 0 {
            break;
        }
        for (event_gen, mut event) in on_raw_line(&line) {
            if let AgentEvent::TurnFinished {
                resume_handle: handle @ None,
                ..
            } = &mut event
            {
                *handle = parser
                    .resume_handle()
                    .or_else(|| runtime.current_resume_handle())
                    .map(Box::new);
            }
            if matches!(event, AgentEvent::TurnFinished { .. }) {
                saw_turn_finished = true;
            }
            if let Err(error) = runtime.observe_event(&event) {
                let _ = tx
                    .send((
                        event_gen,
                        AgentEvent::Error {
                            code: error.code().to_owned(),
                            message: error.to_string(),
                            retryable: false,
                        },
                    ))
                    .await;
            }
            if tx.send((event_gen, event)).await.is_err() {
                return Ok((parser.resume_handle(), saw_turn_finished));
            }
        }
        match parser.parse_line(&line) {
            Ok(events) => {
                if let Some(handle) = parser.resume_handle()
                    && synced_resume_id.as_deref() != Some(handle.native_id.as_str())
                {
                    synced_resume_id = Some(handle.native_id.clone());
                    if let Err(error) = runtime.set_resume_handle(handle) {
                        let _ = tx
                            .send((
                                None,
                                AgentEvent::Error {
                                    code: error.code().to_owned(),
                                    message: error.to_string(),
                                    retryable: false,
                                },
                            ))
                            .await;
                    }
                }
                for event in events {
                    if matches!(event, AgentEvent::TurnFinished { .. }) {
                        saw_turn_finished = true;
                    }
                    let event_gen = turn_gen_for(&line, &event);
                    if let Err(error) = runtime.observe_event(&event) {
                        let _ = tx
                            .send((
                                event_gen,
                                AgentEvent::Error {
                                    code: error.code().to_owned(),
                                    message: error.to_string(),
                                    retryable: false,
                                },
                            ))
                            .await;
                    }
                    if tx.send((event_gen, event)).await.is_err() {
                        return Ok((parser.resume_handle(), saw_turn_finished));
                    }
                }
            }
            Err(error) => {
                let err_event = AgentEvent::Error {
                    code: error.code().to_owned(),
                    message: error.to_string(),
                    retryable: false,
                };
                let event_gen = turn_gen_for(&line, &err_event);
                let _ = tx.send((event_gen, err_event)).await;
            }
        }
    }
    Ok((parser.resume_handle(), saw_turn_finished))
}

struct CodexSessionRuntime {
    spec: SessionSpec,
    binary: PathBuf,
    is_windows: bool,
    mode: CodexTransportMode,
    event_tx: mpsc::Sender<(Option<u64>, AgentEvent)>,
    resume_handle: StdMutex<Option<ResumeHandle>>,
    transcript: StdMutex<CliTranscriptJournal>,
    active_cancel: TurnCancelSlot,
    app_server_stdin: StdMutex<Option<mpsc::UnboundedSender<String>>>,
    app_server_turns: StdMutex<AppServerTurnTracker>,
    next_rpc_id: AtomicU64,
}

impl CodexSessionRuntime {
    fn next_id(&self) -> u64 {
        self.next_rpc_id.fetch_add(1, Ordering::Relaxed)
    }

    fn enqueue_app_server_turn(&self, rpc_id: u64, turn_gen: Option<u64>, turn_id: Option<String>) {
        self.app_server_turns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .enqueue(rpc_id, turn_gen, turn_id);
    }

    fn cancel_app_server_turn(&self, rpc_id: u64) {
        self.app_server_turns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .cancel_rpc(rpc_id);
    }

    fn observe_app_server_line(&self, raw_line: &str) -> Vec<(Option<u64>, AgentEvent)> {
        self.app_server_turns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .observe_raw_line(raw_line)
    }

    fn resolve_app_server_turn_gen(&self, raw_line: &str, event: &AgentEvent) -> Option<u64> {
        self.app_server_turns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .resolve_event(raw_line, event)
    }

    fn exit_app_server_turn_gen(&self) -> Option<u64> {
        self.app_server_turns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .exit_turn_gen()
    }

    fn cancel_active_process(&self) -> bool {
        self.active_cancel.cancel()
    }

    fn close_app_server_stdin(&self) {
        let _ = self
            .app_server_stdin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
    }

    fn send_app_server_frame(&self, frame: &Value) -> Result<(), AgentError> {
        let tx = self
            .app_server_stdin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(AgentError::SessionNotReady {
                state: SessionLifecycleState::Stopped,
            })?;
        let mut line = serde_json::to_string(frame)?;
        line.push('\n');
        tx.send(line).map_err(|_| AgentError::Transport {
            message: "codex app-server stdin channel closed".to_owned(),
        })
    }

    fn current_resume_handle(&self) -> Option<ResumeHandle> {
        self.resume_handle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn set_resume_handle(&self, handle: ResumeHandle) -> Result<(), AgentError> {
        *self
            .resume_handle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handle.clone());
        self.transcript
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .bind_native_id(&handle.native_id)
    }

    fn flush_checkpoint(&self, handle: &ResumeHandle) -> Result<(), AgentError> {
        self.transcript
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .flush_checkpoint(&handle.native_id)?;
        *self
            .resume_handle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handle.clone());
        Ok(())
    }

    fn record_user(
        &self,
        prompt: &str,
        attachments: &[crate::agent::types::TurnAttachment],
    ) -> Result<(), AgentError> {
        self.transcript
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .record_user(prompt, attachments)
    }

    fn observe_event(&self, event: &AgentEvent) -> Result<(), AgentError> {
        self.transcript
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .observe_event(event)
    }

    fn transcript_messages(&self) -> Vec<Value> {
        self.transcript
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .omp_messages()
    }
}

/// Concrete [`AgentAdapter`] driving Codex CLI in either `exec --json` or `app-server` mode.
pub struct CodexCliAdapter {
    mode: CodexTransportMode,
    binary_override: Option<PathBuf>,
    discovery_env: Option<DiscoveryEnv>,
    journal_store: Option<Arc<JournalStore>>,
    sessions: Arc<StdMutex<HashMap<String, Arc<CodexSessionRuntime>>>>,
}

impl Default for CodexCliAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl CodexCliAdapter {
    pub fn new() -> Self {
        Self {
            mode: CodexTransportMode::ExecJson,
            binary_override: None,
            discovery_env: None,
            journal_store: None,
            sessions: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    pub fn with_mode(mut self, mode: CodexTransportMode) -> Self {
        self.mode = mode;
        self
    }

    pub fn with_binary(binary: impl Into<PathBuf>) -> Self {
        Self {
            mode: CodexTransportMode::ExecJson,
            binary_override: Some(binary.into()),
            discovery_env: None,
            journal_store: None,
            sessions: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    pub fn with_discovery_env(env: DiscoveryEnv) -> Self {
        Self {
            mode: CodexTransportMode::ExecJson,
            binary_override: None,
            discovery_env: Some(env),
            journal_store: None,
            sessions: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    /// Persists CLI session transcripts in `store` so restored sessions hydrate prior history.
    pub fn with_journal_store(mut self, store: Arc<JournalStore>) -> Self {
        self.journal_store = Some(store);
        self
    }

    pub fn mode(&self) -> CodexTransportMode {
        self.mode
    }

    fn resolve_binary(&self) -> Result<(PathBuf, bool), AgentError> {
        let is_windows = self
            .discovery_env
            .as_ref()
            .map_or(cfg!(windows), |env| env.is_windows);
        if let Some(path) = &self.binary_override {
            return Ok((path.clone(), is_windows));
        }
        let info = match &self.discovery_env {
            Some(env) => detect_cli_in(self.id(), env),
            None => detect_cli(self.id()),
        };
        info.binary_path
            .map(|path| (path, is_windows))
            .ok_or_else(|| AgentError::NotInstalled {
                backend: self.id(),
                detail: info
                    .detail
                    .unwrap_or_else(|| "codex CLI binary not found on PATH".to_owned()),
            })
    }

    fn lookup_session(&self, session_id: &str) -> Result<Arc<CodexSessionRuntime>, AgentError> {
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(session_id)
            .cloned()
            .ok_or(AgentError::SessionNotReady {
                state: SessionLifecycleState::Stopped,
            })
    }
}

impl AgentAdapter for CodexCliAdapter {
    fn id(&self) -> BackendId {
        BackendId::ProviderCli(ProviderCliKind::Codex)
    }

    fn capabilities(&self) -> AgentCapabilities {
        let mut caps = AgentCapabilities::provider_cli(ProviderCliKind::Codex);
        if self.mode == CodexTransportMode::ExecJson {
            caps.mid_turn_steer = false;
        }
        caps
    }

    fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
        let report = if let Some(path) = &self.binary_override {
            let mut installed =
                InstalledBackend::available(self.id(), DiscoverySource::UserInstall);
            installed.executable_path = Some(path.clone());
            installed
        } else {
            let info = match &self.discovery_env {
                Some(env) => detect_cli_in(self.id(), env),
                None => detect_cli(self.id()),
            };
            info.to_installed_backend()
        };
        Box::pin(async move { report })
    }

    fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
        let resolved = self.resolve_binary();
        let backend = self.id();
        let caps = self.capabilities();
        let mode = self.mode;
        let sessions = Arc::clone(&self.sessions);
        let journal_store = self.journal_store.clone();
        Box::pin(async move {
            let (binary, is_windows) = resolved?;
            if let Some(resume) = &spec.resume
                && resume.backend != backend
            {
                return Err(AgentError::InvalidResumeHandle {
                    expected: backend,
                    found: resume.backend,
                });
            }
            let (tx, rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
            let initial_resume = spec.resume.clone();
            let session_id = spec.session_id.clone();
            let transcript = CliTranscriptJournal::new(
                backend,
                spec.cwd.clone(),
                spec.model.clone(),
                journal_store,
                initial_resume.as_ref().map(|h| h.native_id.as_str()),
            );

            let runtime = Arc::new(CodexSessionRuntime {
                spec,
                binary,
                is_windows,
                mode,
                event_tx: tx.clone(),
                resume_handle: StdMutex::new(initial_resume.clone()),
                transcript: StdMutex::new(transcript),
                active_cancel: TurnCancelSlot::new(),
                app_server_stdin: StdMutex::new(None),
                app_server_turns: StdMutex::new(AppServerTurnTracker::default()),
                next_rpc_id: AtomicU64::new(1),
            });

            let mut pid = None;
            if mode == CodexTransportMode::AppServer {
                let cmd_spec = build_codex_app_server_command(
                    runtime.binary.clone(),
                    &runtime.spec,
                    runtime.is_windows,
                );
                let mut cmd =
                    build_tokio_command(&cmd_spec, Some(&runtime.spec.cwd), &runtime.spec.env, &[]);
                let (mut child, mut process_tree) =
                    spawn_managed_child(&mut cmd, "codex app-server")?;
                let stderr_task = spawn_bounded_stderr(child.stderr.take());
                pid = child.id();

                let mut stdin = child.stdin.take().ok_or_else(|| AgentError::SpawnFailed {
                    message: "codex app-server stdin pipe unavailable".to_owned(),
                })?;
                let stdout = child.stdout.take().ok_or_else(|| AgentError::SpawnFailed {
                    message: "codex app-server stdout pipe unavailable".to_owned(),
                })?;

                let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
                *runtime
                    .app_server_stdin
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(stdin_tx);

                tokio::spawn(async move {
                    while let Some(line) = stdin_rx.recv().await {
                        if stdin.write_all(line.as_bytes()).await.is_err()
                            || stdin.flush().await.is_err()
                        {
                            break;
                        }
                    }
                    let _ = stdin.shutdown().await;
                });

                let (turn_gen, mut cancel_rx) = runtime.active_cancel.begin();

                let runtime_bg = Arc::clone(&runtime);
                tokio::spawn(async move {
                    let mut parser = CodexStreamParser::new();
                    let reader = BufReader::new(stdout);
                    let tx_bg = runtime_bg.event_tx.clone();
                    let mut stream_cancelled = false;
                    tokio::select! {
                        result = pump_codex_stream_inner(
                            reader,
                            &mut parser,
                            &tx_bg,
                            |raw| runtime_bg.observe_app_server_line(raw),
                            |raw, event| runtime_bg.resolve_app_server_turn_gen(raw, event),
                            &runtime_bg,
                        ) => {
                            if let Ok((Some(handle), _)) = result
                                && let Err(error) = runtime_bg.set_resume_handle(handle)
                            {
                                let _ = tx_bg
                                    .send((
                                        runtime_bg.exit_app_server_turn_gen(),
                                        AgentEvent::Error {
                                            code: error.code().to_owned(),
                                            message: error.to_string(),
                                            retryable: false,
                                        },
                                    ))
                                    .await;
                            }
                        }
                        _ = &mut cancel_rx => {
                            stream_cancelled = true;
                        }
                    }
                    let (cancelled, exit_status, stderr_tail) = finish_cli_child(
                        &mut child,
                        &mut process_tree,
                        stderr_task,
                        &mut cancel_rx,
                        stream_cancelled,
                    )
                    .await;
                    if let Some(handle) = parser.resume_handle()
                        && let Err(error) = runtime_bg.set_resume_handle(handle)
                    {
                        let _ = tx_bg
                            .send((
                                runtime_bg.exit_app_server_turn_gen(),
                                AgentEvent::Error {
                                    code: error.code().to_owned(),
                                    message: error.to_string(),
                                    retryable: false,
                                },
                            ))
                            .await;
                    }
                    if !cancelled
                        && let Some(status) = exit_status
                        && !status.success()
                    {
                        let _ = tx_bg
                            .send((
                                runtime_bg.exit_app_server_turn_gen(),
                                AgentEvent::Error {
                                    code: "cli_exit_error".to_owned(),
                                    message: format_nonzero_exit(
                                        "codex app-server",
                                        status,
                                        &stderr_tail,
                                    ),
                                    retryable: false,
                                },
                            ))
                            .await;
                    }
                    runtime_bg.active_cancel.finish(turn_gen);
                });

                runtime.send_app_server_frame(&app_server_initialize_frame(runtime.next_id()))?;
                if let Some(handle) = &initial_resume {
                    runtime.send_app_server_frame(&app_server_thread_resume_frame(
                        runtime.next_id(),
                        &handle.native_id,
                    ))?;
                } else {
                    runtime.send_app_server_frame(&app_server_thread_start_frame(
                        runtime.next_id(),
                        &runtime.spec.cwd,
                        runtime.spec.model.as_deref(),
                    ))?;
                }
            }

            sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(session_id.clone(), runtime);

            let _ = tx
                .send((
                    None,
                    AgentEvent::SessionStateChanged {
                        state: SessionLifecycleState::Ready,
                        detail: None,
                    },
                ))
                .await;

            let mut session = AgentSession::new_tagged(session_id, backend, caps, rx);
            if let Some(child_pid) = pid {
                session = session.with_pid(child_pid);
            }
            if let Some(handle) = initial_resume {
                session.set_resume_handle(handle);
            }
            Ok(session)
        })
    }

    fn send_turn<'a>(
        &'a self,
        session: &'a AgentSession,
        input: TurnInput,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        let runtime = self.lookup_session(session.id());
        let backend = self.id();
        Box::pin(async move {
            if !input.attachments.is_empty() {
                return Err(AgentError::UnsupportedCapability {
                    backend,
                    capability: "attachments".to_owned(),
                });
            }
            let runtime = runtime?;
            let my_gen = input.turn_gen;
            runtime.record_user(&input.prompt, &input.attachments)?;
            if runtime.mode == CodexTransportMode::AppServer {
                let rpc_id = runtime.next_id();
                let thread_id = runtime
                    .current_resume_handle()
                    .map(|handle| handle.native_id)
                    .unwrap_or_else(|| runtime.spec.session_id.clone());
                let frame = app_server_turn_start_frame(rpc_id, &thread_id, &input.prompt);
                runtime.enqueue_app_server_turn(rpc_id, my_gen, input.turn_id.clone());
                if let Err(err) = runtime.send_app_server_frame(&frame) {
                    runtime.cancel_app_server_turn(rpc_id);
                    return Err(err);
                }
                return Ok(());
            }

            let resume_id = runtime
                .current_resume_handle()
                .map(|handle| handle.native_id);
            let cmd_spec = build_codex_exec_command(
                runtime.binary.clone(),
                &runtime.spec,
                &input,
                resume_id.as_deref(),
                runtime.is_windows,
            );
            let mut cmd =
                build_tokio_command(&cmd_spec, Some(&runtime.spec.cwd), &runtime.spec.env, &[]);

            let (mut child, mut process_tree) = spawn_managed_child(&mut cmd, "codex CLI")?;
            let stderr_task = spawn_bounded_stderr(child.stderr.take());

            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(input.prompt.as_bytes()).await?;
                if !input.prompt.ends_with('\n') {
                    stdin.write_all(b"\n").await?;
                }
                stdin.shutdown().await?;
            }

            let stdout = child.stdout.take().ok_or_else(|| AgentError::SpawnFailed {
                message: "codex CLI child stdout pipe unavailable".to_owned(),
            })?;

            let (turn_gen, mut cancel_rx) = runtime.active_cancel.begin();

            let runtime_bg = Arc::clone(&runtime);
            tokio::spawn(async move {
                let mut parser = CodexStreamParser::new();
                let reader = BufReader::new(stdout);
                let tx = runtime_bg.event_tx.clone();
                let mut stream_interrupted = false;
                let mut saw_turn_finished = false;

                tokio::select! {
                    result = pump_codex_stream_inner(
                        reader,
                        &mut parser,
                        &tx,
                        |_| Vec::new(),
                        |_, _| my_gen,
                        &runtime_bg,
                    ) => {
                        match result {
                            Ok((Some(handle), finished)) => {
                                if let Err(error) = runtime_bg.set_resume_handle(handle) {
                                    let _ = tx
                                        .send((
                                            my_gen,
                                            AgentEvent::Error {
                                                code: error.code().to_owned(),
                                                message: error.to_string(),
                                                retryable: false,
                                            },
                                        ))
                                        .await;
                                }
                                saw_turn_finished = finished;
                            }
                            Ok((None, finished)) => {
                                saw_turn_finished = finished;
                            }
                            Err(error) => {
                                let _ = tx
                                    .send((
                                        my_gen,
                                        AgentEvent::Error {
                                            code: error.code().to_owned(),
                                            message: error.to_string(),
                                            retryable: error.is_retryable(),
                                        },
                                    ))
                                    .await;
                            }
                        }
                    }
                    _ = &mut cancel_rx => {
                        stream_interrupted = true;
                    }
                }

                let (interrupted, exit_status, stderr_tail) = finish_cli_child(
                    &mut child,
                    &mut process_tree,
                    stderr_task,
                    &mut cancel_rx,
                    stream_interrupted,
                )
                .await;

                if let Some(handle) = parser.resume_handle()
                    && let Err(error) = runtime_bg.set_resume_handle(handle)
                {
                    let _ = tx
                        .send((
                            my_gen,
                            AgentEvent::Error {
                                code: error.code().to_owned(),
                                message: error.to_string(),
                                retryable: false,
                            },
                        ))
                        .await;
                }
                if interrupted {
                    let ev = AgentEvent::TurnFinished {
                        turn_id: input.turn_id,
                        reason: TurnFinishReason::Interrupted,
                        resume_handle: runtime_bg.current_resume_handle().map(Box::new),
                    };
                    if let Err(error) = runtime_bg.observe_event(&ev) {
                        let _ = tx
                            .send((
                                my_gen,
                                AgentEvent::Error {
                                    code: error.code().to_owned(),
                                    message: error.to_string(),
                                    retryable: false,
                                },
                            ))
                            .await;
                    }
                    let _ = tx.send((my_gen, ev)).await;
                } else if let Some(status) = exit_status
                    && !status.success()
                {
                    let _ = tx
                        .send((
                            my_gen,
                            AgentEvent::Error {
                                code: "cli_exit_error".to_owned(),
                                message: format_nonzero_exit("codex CLI", status, &stderr_tail),
                                retryable: false,
                            },
                        ))
                        .await;
                    if !saw_turn_finished {
                        let ev = AgentEvent::TurnFinished {
                            turn_id: input.turn_id,
                            reason: TurnFinishReason::Error,
                            resume_handle: runtime_bg.current_resume_handle().map(Box::new),
                        };
                        if let Err(error) = runtime_bg.observe_event(&ev) {
                            let _ = tx
                                .send((
                                    my_gen,
                                    AgentEvent::Error {
                                        code: error.code().to_owned(),
                                        message: error.to_string(),
                                        retryable: false,
                                    },
                                ))
                                .await;
                        }
                        let _ = tx.send((my_gen, ev)).await;
                    }
                }
                runtime_bg.active_cancel.finish(turn_gen);
            });

            Ok(())
        })
    }

    fn interrupt<'a>(&'a self, session: &'a AgentSession) -> BoxFuture<'a, Result<(), AgentError>> {
        let runtime = self.lookup_session(session.id());
        Box::pin(async move {
            let runtime = runtime?;
            if runtime.mode == CodexTransportMode::AppServer {
                if let Some(handle) = runtime.current_resume_handle() {
                    let frame =
                        app_server_turn_interrupt_frame(runtime.next_id(), &handle.native_id, None);
                    let _ = runtime.send_app_server_frame(&frame);
                }
                return Ok(());
            }
            let _ = runtime.cancel_active_process();
            Ok(())
        })
    }

    fn hibernate<'a>(
        &'a self,
        session: &'a mut AgentSession,
    ) -> BoxFuture<'a, Result<ResumeHandle, AgentError>> {
        let session_id = session.id().to_owned();
        let sessions = Arc::clone(&self.sessions);
        let runtime = sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&session_id)
            .cloned();
        Box::pin(async move {
            let handle = if let Some(rt) = runtime {
                let found = rt
                    .current_resume_handle()
                    .or_else(|| session.resume_handle().cloned())
                    .or_else(|| rt.spec.resume.clone());
                let Some(handle) = found else {
                    return Err(AgentError::InvalidSpec {
                        message: "Codex session has no observed thread_id to hibernate with"
                            .to_owned(),
                    });
                };
                rt.flush_checkpoint(&handle)?;
                rt.close_app_server_stdin();
                let _ = rt.cancel_active_process();
                sessions
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&session_id);
                let _ = rt.event_tx.try_send((
                    None,
                    AgentEvent::SessionStateChanged {
                        state: SessionLifecycleState::Hibernated,
                        detail: None,
                    },
                ));
                handle
            } else {
                let Some(handle) = session.resume_handle().cloned() else {
                    return Err(AgentError::InvalidSpec {
                        message: "Codex session has no observed thread_id to hibernate with"
                            .to_owned(),
                    });
                };
                handle
            };

            session.set_pid(None);
            session.set_state(SessionLifecycleState::Hibernated);
            session.set_resume_handle(handle.clone());
            Ok(handle)
        })
    }

    fn resume(
        &self,
        handle: ResumeHandle,
        mut spec: SessionSpec,
    ) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
        let expected = self.id();
        if handle.backend != expected {
            return Box::pin(async move {
                Err(AgentError::InvalidResumeHandle {
                    expected,
                    found: handle.backend,
                })
            });
        }
        spec.resume = Some(handle);
        self.start(spec)
    }

    fn session_messages<'a>(&'a self, session: &'a AgentSession) -> BoxFuture<'a, Vec<Value>> {
        let messages = self
            .lookup_session(session.id())
            .map(|rt| rt.transcript_messages())
            .unwrap_or_default();
        Box::pin(async move { messages })
    }

    fn stop<'a>(&'a self, session: &'a mut AgentSession) -> BoxFuture<'a, Result<(), AgentError>> {
        let session_id = session.id().to_owned();
        let runtime = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&session_id);
        Box::pin(async move {
            if let Some(rt) = runtime {
                rt.close_app_server_stdin();
                let _ = rt.cancel_active_process();
                let _ = rt.event_tx.try_send((
                    None,
                    AgentEvent::SessionStateChanged {
                        state: SessionLifecycleState::Stopped,
                        detail: None,
                    },
                ));
            }
            session.set_pid(None);
            session.set_state(SessionLifecycleState::Stopped);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn builds_codex_exec_fresh_and_resume_argv_and_app_server_frames() {
        let mut spec = SessionSpec::new("tab-codex", "/repo/project");
        spec.model = Some("gpt-5.3-codex".to_owned());
        spec.approval_mode = ApprovalMode::ReadOnly;
        let turn = TurnInput::text("Audit module boundaries");

        let fresh = build_codex_exec_command(
            PathBuf::from("/usr/local/bin/codex"),
            &spec,
            &turn,
            None,
            false,
        );
        assert_eq!(
            fresh.args,
            [
                "exec",
                "--json",
                "--model",
                "gpt-5.3-codex",
                "--sandbox",
                "read-only",
                "-C",
                "/repo/project",
                "-",
            ]
        );

        let resumed = build_codex_exec_command(
            PathBuf::from("/usr/local/bin/codex"),
            &spec,
            &turn,
            Some("thr-55"),
            false,
        );
        assert_eq!(
            resumed.args,
            [
                "exec",
                "resume",
                "--json",
                "--model",
                "gpt-5.3-codex",
                "--sandbox",
                "read-only",
                "thr-55",
                "-",
            ]
        );

        let interactive = build_codex_resume_command(
            PathBuf::from("C:\\tools\\codex.cmd"),
            "thr-55",
            &spec,
            true,
        );
        assert!(interactive.use_cmd_shim);
        assert_eq!(
            interactive.args,
            [
                "resume",
                "--model",
                "gpt-5.3-codex",
                "--sandbox",
                "read-only",
                "thr-55",
            ]
        );

        let init = app_server_initialize_frame(1);
        assert_eq!(init["method"], "initialize");
        let start = app_server_thread_start_frame(2, Path::new("/repo"), Some("gpt-5.3-codex"));
        assert_eq!(start["params"]["cwd"], "/repo");
        let reply = app_server_approval_response_frame(json!(9), &ApprovalDecision::AllowSession);
        assert_eq!(reply["result"]["decision"], "acceptForSession");
    }

    #[tokio::test]
    async fn pumps_mock_codex_jsonl_stream_and_handles_hibernate_resume() {
        let jsonl = concat!(
            "{\"type\":\"thread.started\",\"thread_id\":\"thr-404\"}\n",
            "{\"type\":\"turn.started\",\"turn_id\":\"t1\",\"model\":\"gpt-5.3-codex\"}\n",
            "{\"type\":\"item.completed\",\"item\":{\"id\":\"m1\",\"type\":\"agent_message\",\"text\":\"Ready.\"}}\n",
            "{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":10,\"output_tokens\":5}}\n",
        );

        let (tx, mut rx) = mpsc::channel(16);
        let mut parser = CodexStreamParser::new();
        let handle = pump_codex_stream(BufReader::new(Cursor::new(jsonl)), &mut parser, &tx)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            handle,
            ResumeHandle::new(BackendId::ProviderCli(ProviderCliKind::Codex), "thr-404")
        );
        drop(tx);

        let mut events = Vec::new();
        while let Some(ev) = rx.recv().await {
            events.push(ev);
        }
        assert!(events.iter().any(|ev| matches!(
            ev,
            AgentEvent::TextDelta { text, .. } if text == "Ready."
        )));

        let adapter = CodexCliAdapter::with_binary("/usr/local/bin/codex");
        assert!(!adapter.capabilities().mid_turn_steer);
        assert!(
            CodexCliAdapter::new()
                .with_mode(CodexTransportMode::AppServer)
                .capabilities()
                .mid_turn_steer
        );

        let mut spec = SessionSpec::new("tab-codex-1", "/tmp");
        spec.resume = Some(handle.clone());
        let mut session = adapter.start(spec).await.unwrap();
        let hibernated = adapter.hibernate(&mut session).await.unwrap();
        assert_eq!(hibernated, handle);
        assert_eq!(session.state(), SessionLifecycleState::Hibernated);

        let resumed = adapter
            .resume(hibernated.clone(), SessionSpec::new("tab-codex-1", "/tmp"))
            .await
            .unwrap();
        assert_eq!(resumed.resume_handle(), Some(&hibernated));
    }

    #[tokio::test]
    async fn app_server_stamps_delayed_turn_n_events_with_dispatch_captured_turn_gen() {
        let (tx, mut rx) = mpsc::channel(32);
        let runtime = Arc::new(CodexSessionRuntime {
            spec: SessionSpec::new("tab-codex-app", "/repo"),
            binary: PathBuf::from("/usr/local/bin/codex"),
            is_windows: false,
            mode: CodexTransportMode::AppServer,
            event_tx: tx.clone(),
            resume_handle: StdMutex::new(None),
            transcript: StdMutex::new(CliTranscriptJournal::new(
                BackendId::ProviderCli(ProviderCliKind::Codex),
                PathBuf::from("/repo"),
                None,
                None,
                None,
            )),
            active_cancel: TurnCancelSlot::new(),
            app_server_stdin: StdMutex::new(None),
            app_server_turns: StdMutex::new(AppServerTurnTracker::default()),
            next_rpc_id: AtomicU64::new(1),
        });

        // Dispatch turn 1 (gen=1) and turn 2 (gen=2) BEFORE turn 1's stream finishes!
        runtime.enqueue_app_server_turn(10, Some(1), Some("turn-1".to_owned()));
        runtime.enqueue_app_server_turn(11, Some(2), Some("turn-2".to_owned()));

        // Wire delivers turn 1's start, late delta, and completion, followed by turn 2's events.
        let wire = concat!(
            "{\"jsonrpc\":\"2.0\",\"method\":\"turn/started\",\"params\":{\"threadId\":\"thr-1\",\"turn\":{\"id\":\"srv-t1\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"item/agentMessage/delta\",\"params\":{\"itemId\":\"i1\",\"delta\":\"stale turn 1\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"turn/completed\",\"params\":{\"threadId\":\"thr-1\",\"turn\":{\"id\":\"srv-t1\",\"status\":\"completed\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"turn/started\",\"params\":{\"threadId\":\"thr-1\",\"turn\":{\"id\":\"srv-t2\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"item/agentMessage/delta\",\"params\":{\"itemId\":\"i2\",\"delta\":\"fresh turn 2\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"turn/completed\",\"params\":{\"threadId\":\"thr-1\",\"turn\":{\"id\":\"srv-t2\",\"status\":\"completed\"}}}\n",
        );

        let mut parser = CodexStreamParser::new();
        pump_codex_stream_inner(
            BufReader::new(Cursor::new(wire)),
            &mut parser,
            &tx,
            |raw| runtime.observe_app_server_line(raw),
            |raw, ev| runtime.resolve_app_server_turn_gen(raw, ev),
            &runtime,
        )
        .await
        .unwrap();
        drop(tx);
        drop(runtime);

        let mut stamped = Vec::new();
        while let Some(pair) = rx.recv().await {
            stamped.push(pair);
        }
        assert_eq!(stamped.len(), 6);
        // Every turn 1 event MUST carry its dispatch-time captured Some(1) (NOT the newer Some(2)!).
        assert_eq!(stamped[0].0, Some(1));
        assert!(matches!(stamped[0].1, AgentEvent::TurnStarted { .. }));
        assert_eq!(stamped[1].0, Some(1));
        assert!(matches!(
            &stamped[1].1,
            AgentEvent::TextDelta { text, .. } if text == "stale turn 1"
        ));
        assert_eq!(stamped[2].0, Some(1));
        assert!(matches!(stamped[2].1, AgentEvent::TurnFinished { .. }));

        // Every turn 2 event MUST carry Some(2).
        assert_eq!(stamped[3].0, Some(2));
        assert!(matches!(stamped[3].1, AgentEvent::TurnStarted { .. }));
        assert_eq!(stamped[4].0, Some(2));
        assert!(matches!(
            &stamped[4].1,
            AgentEvent::TextDelta { text, .. } if text == "fresh turn 2"
        ));
        assert_eq!(stamped[5].0, Some(2));
        assert!(matches!(stamped[5].1, AgentEvent::TurnFinished { .. }));
    }

    #[tokio::test]
    async fn app_server_surfaces_turn_start_rpc_error_and_terminates_streaming() {
        let (tx, mut rx) = mpsc::channel(32);
        let runtime = Arc::new(CodexSessionRuntime {
            spec: SessionSpec::new("tab-codex-rpc-err", "/repo"),
            binary: PathBuf::from("/usr/local/bin/codex"),
            is_windows: false,
            mode: CodexTransportMode::AppServer,
            event_tx: tx.clone(),
            resume_handle: StdMutex::new(Some(ResumeHandle::new(
                BackendId::ProviderCli(ProviderCliKind::Codex),
                "thr-99",
            ))),
            transcript: StdMutex::new(CliTranscriptJournal::new(
                BackendId::ProviderCli(ProviderCliKind::Codex),
                PathBuf::from("/repo"),
                None,
                None,
                None,
            )),
            active_cancel: TurnCancelSlot::new(),
            app_server_stdin: StdMutex::new(None),
            app_server_turns: StdMutex::new(AppServerTurnTracker::default()),
            next_rpc_id: AtomicU64::new(1),
        });

        // Turn 1 (`rpc_id = 10`, `turn_gen = Some(1)`) fails via JSON-RPC error response to `turn/start`.
        // Turn 2 (`rpc_id = 11`, `turn_gen = Some(2)`) then runs normally and completes cleanly.
        runtime.enqueue_app_server_turn(10, Some(1), Some("turn-1".to_owned()));
        runtime.enqueue_app_server_turn(11, Some(2), Some("turn-2".to_owned()));

        let wire = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":10,\"error\":{\"code\":-32602,\"message\":\"thread not found\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"turn/started\",\"params\":{\"threadId\":\"thr-99\",\"turn\":{\"id\":\"srv-t2\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"item/agentMessage/delta\",\"params\":{\"itemId\":\"i2\",\"delta\":\"recovered ok\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"turn/completed\",\"params\":{\"threadId\":\"thr-99\",\"turn\":{\"id\":\"srv-t2\",\"status\":\"completed\"}}}\n",
        );

        let mut parser = CodexStreamParser::new();
        let (_, saw_turn_finished) = pump_codex_stream_inner(
            BufReader::new(Cursor::new(wire)),
            &mut parser,
            &tx,
            |raw| runtime.observe_app_server_line(raw),
            |raw, ev| runtime.resolve_app_server_turn_gen(raw, ev),
            &runtime,
        )
        .await
        .unwrap();
        assert!(saw_turn_finished);
        assert_eq!(runtime.exit_app_server_turn_gen(), None);
        drop(tx);
        drop(runtime);

        let mut stamped = Vec::new();
        while let Some(pair) = rx.recv().await {
            stamped.push(pair);
        }

        // Turn 1 MUST emit terminal Error + TurnFinished(Error) stamped with Some(1) so streaming exits cleanly.
        assert_eq!(stamped.len(), 5);
        assert_eq!(stamped[0].0, Some(1));
        assert!(matches!(
            &stamped[0].1,
            AgentEvent::Error { code, message, retryable }
                if code == "rpc_error_-32602" && message == "thread not found" && !retryable
        ));
        assert_eq!(stamped[1].0, Some(1));
        assert!(matches!(
            &stamped[1].1,
            AgentEvent::TurnFinished {
                turn_id: Some(id),
                reason: TurnFinishReason::Error,
                resume_handle: Some(_),
            } if id == "turn-1"
        ));

        // Turn 2's events remain cleanly stamped with Some(2).
        assert_eq!(stamped[2].0, Some(2));
        assert!(matches!(stamped[2].1, AgentEvent::TurnStarted { .. }));
        assert_eq!(stamped[3].0, Some(2));
        assert!(matches!(
            &stamped[3].1,
            AgentEvent::TextDelta { text, .. } if text == "recovered ok"
        ));
        assert_eq!(stamped[4].0, Some(2));
        assert!(matches!(
            stamped[4].1,
            AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn app_server_late_usage_notification_does_not_consume_next_turn_start_rpc_error() {
        let (tx, mut rx) = mpsc::channel(32);
        let runtime = Arc::new(CodexSessionRuntime {
            spec: SessionSpec::new("tab-codex-usage-race", "/repo"),
            binary: PathBuf::from("/usr/local/bin/codex"),
            is_windows: false,
            mode: CodexTransportMode::AppServer,
            event_tx: tx.clone(),
            resume_handle: StdMutex::new(Some(ResumeHandle::new(
                BackendId::ProviderCli(ProviderCliKind::Codex),
                "thr-usage-1",
            ))),
            transcript: StdMutex::new(CliTranscriptJournal::new(
                BackendId::ProviderCli(ProviderCliKind::Codex),
                PathBuf::from("/repo"),
                None,
                None,
                None,
            )),
            active_cancel: TurnCancelSlot::new(),
            app_server_stdin: StdMutex::new(None),
            app_server_turns: StdMutex::new(AppServerTurnTracker::default()),
            next_rpc_id: AtomicU64::new(1),
        });

        // Turn 1 (`rpc_id = 10`, `turn_gen = Some(1)`) finishes; Turn 2 (`rpc_id = 11`,
        // `turn_gen = Some(2)`) is pending when a late `thread/tokenUsage/updated` notification
        // from Turn 1 arrives right before Turn 2's `turn/start` JSON-RPC error response.
        runtime.enqueue_app_server_turn(10, Some(1), Some("turn-1".to_owned()));
        runtime.enqueue_app_server_turn(11, Some(2), Some("turn-2".to_owned()));

        let wire = concat!(
            "{\"jsonrpc\":\"2.0\",\"method\":\"turn/started\",\"params\":{\"threadId\":\"thr-usage-1\",\"turn\":{\"id\":\"srv-t1\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"item/agentMessage/delta\",\"params\":{\"itemId\":\"i1\",\"delta\":\"turn 1 ok\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"turn/completed\",\"params\":{\"threadId\":\"thr-usage-1\",\"turn\":{\"id\":\"srv-t1\",\"status\":\"completed\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"thread/tokenUsage/updated\",\"params\":{\"threadId\":\"thr-usage-1\",\"usage\":{\"input_tokens\":42,\"output_tokens\":12}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":11,\"error\":{\"code\":-32603,\"message\":\"rate limited\"}}\n",
        );

        let mut parser = CodexStreamParser::new();
        let (_, saw_turn_finished) = pump_codex_stream_inner(
            BufReader::new(Cursor::new(wire)),
            &mut parser,
            &tx,
            |raw| runtime.observe_app_server_line(raw),
            |raw, ev| runtime.resolve_app_server_turn_gen(raw, ev),
            &runtime,
        )
        .await
        .unwrap();
        assert!(saw_turn_finished);
        assert_eq!(
            runtime.exit_app_server_turn_gen(),
            None,
            "failed turn 2 must clear active/pending turn tracking cleanly"
        );
        drop(tx);
        drop(runtime);

        let mut stamped = Vec::new();
        while let Some(pair) = rx.recv().await {
            stamped.push(pair);
        }

        // Turn 1 (3 events) + late Usage (unclaimed, None) + Turn 2 Error & TurnFinished(Error) = 6 events.
        assert_eq!(stamped.len(), 6, "unexpected event sequence: {stamped:?}");
        assert_eq!(stamped[0].0, Some(1));
        assert!(matches!(stamped[0].1, AgentEvent::TurnStarted { .. }));
        assert_eq!(stamped[1].0, Some(1));
        assert!(matches!(stamped[1].1, AgentEvent::TextDelta { .. }));
        assert_eq!(stamped[2].0, Some(1));
        assert!(matches!(
            stamped[2].1,
            AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed,
                ..
            }
        ));

        // Late usage notification must NOT steal Turn 2's turn_gen or consume its pending RPC.
        assert_eq!(stamped[3].0, None);
        assert!(matches!(stamped[3].1, AgentEvent::Usage { .. }));

        // Turn 2's `turn/start` JSON-RPC error MUST still match `rpc_id = 11` and emit BOTH
        // Error and terminal TurnFinished(Error) stamped with Some(2) so streaming exits cleanly.
        assert_eq!(stamped[4].0, Some(2));
        assert!(matches!(
            &stamped[4].1,
            AgentEvent::Error { code, message, retryable }
                if code == "rpc_error_-32603" && message == "rate limited" && !retryable
        ));
        assert_eq!(stamped[5].0, Some(2));
        assert!(matches!(
            &stamped[5].1,
            AgentEvent::TurnFinished {
                turn_id: Some(id),
                reason: TurnFinishReason::Error,
                resume_handle: Some(_),
            } if id == "turn-2"
        ));
    }

    #[tokio::test]
    async fn app_server_eviction_over_64_keeps_fifo_aligned_and_subsequent_error_terminates_turn() {
        let (tx, mut rx) = mpsc::channel(32);
        let runtime = Arc::new(CodexSessionRuntime {
            spec: SessionSpec::new("tab-codex-evict-64", "/repo"),
            binary: PathBuf::from("/usr/local/bin/codex"),
            is_windows: false,
            mode: CodexTransportMode::AppServer,
            event_tx: tx.clone(),
            resume_handle: StdMutex::new(Some(ResumeHandle::new(
                BackendId::ProviderCli(ProviderCliKind::Codex),
                "thr-evict-1",
            ))),
            transcript: StdMutex::new(CliTranscriptJournal::new(
                BackendId::ProviderCli(ProviderCliKind::Codex),
                PathBuf::from("/repo"),
                None,
                None,
                None,
            )),
            active_cancel: TurnCancelSlot::new(),
            app_server_stdin: StdMutex::new(None),
            app_server_turns: StdMutex::new(AppServerTurnTracker::default()),
            next_rpc_id: AtomicU64::new(1),
        });

        // Enqueue 65 turns without responses: rpc_id=1 must be evicted from BOTH pending_rpcs
        // and pending_turns so neither grows unbounded and FIFO order stays aligned with rpc_id=2..=65.
        for i in 1..=65u64 {
            runtime.enqueue_app_server_turn(i, Some(i), Some(format!("turn-{i}")));
        }
        {
            let guard = runtime
                .app_server_turns
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            assert_eq!(guard.pending_rpcs.len(), 64);
            assert_eq!(guard.pending_turns.len(), 64);
            assert!(!guard.pending_rpcs.contains_key(&1));
            assert_eq!(guard.pending_turns.front().map(|t| t.rpc_id), Some(2));
            assert_eq!(guard.pending_turns.back().map(|t| t.rpc_id), Some(65));
        }

        // Wire sequence:
        // 1) Late JSON-RPC error for evicted rpc_id=1 (emits unstamped Error, must not corrupt queue).
        // 2) TurnStarted for the earliest surviving queued turn -> must pop rpc_id=2 (Some(2)), not Some(1).
        // 3) JSON-RPC error for rpc_id=65 -> must emit Error + terminal TurnFinished(Error) stamped Some(65).
        let wire = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32603,\"message\":\"stale evicted rpc\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"turn/started\",\"params\":{\"threadId\":\"thr-evict-1\",\"turn\":{\"id\":\"srv-t2\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"turn/completed\",\"params\":{\"threadId\":\"thr-evict-1\",\"turn\":{\"id\":\"srv-t2\",\"status\":\"completed\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":65,\"error\":{\"code\":-32603,\"message\":\"turn 65 rejected\"}}\n",
        );

        let mut parser = CodexStreamParser::new();
        let (_, saw_turn_finished) = pump_codex_stream_inner(
            BufReader::new(Cursor::new(wire)),
            &mut parser,
            &tx,
            |raw| runtime.observe_app_server_line(raw),
            |raw, ev| runtime.resolve_app_server_turn_gen(raw, ev),
            &runtime,
        )
        .await
        .unwrap();
        assert!(saw_turn_finished);
        {
            let guard = runtime
                .app_server_turns
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            assert!(!guard.pending_rpcs.contains_key(&65));
            assert!(guard.pending_turns.iter().all(|t| t.rpc_id != 65));
        }
        drop(tx);
        drop(runtime);

        let mut stamped = Vec::new();
        while let Some(pair) = rx.recv().await {
            stamped.push(pair);
        }

        // Evicted rpc 1 Error (None) + turn 2 Started/Finished (Some(2)) + turn 65 Error/TurnFinished(Error) (Some(65)).
        assert_eq!(stamped.len(), 5, "unexpected event sequence: {stamped:?}");
        assert_eq!(stamped[0].0, None);
        assert!(matches!(
            &stamped[0].1,
            AgentEvent::Error { message, .. } if message == "stale evicted rpc"
        ));
        assert_eq!(stamped[1].0, Some(2));
        assert!(matches!(stamped[1].1, AgentEvent::TurnStarted { .. }));
        assert_eq!(stamped[2].0, Some(2));
        assert!(matches!(
            stamped[2].1,
            AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed,
                ..
            }
        ));
        assert_eq!(stamped[3].0, Some(65));
        assert!(matches!(
            &stamped[3].1,
            AgentEvent::Error { code, message, retryable }
                if code == "rpc_error_-32603" && message == "turn 65 rejected" && !retryable
        ));
        assert_eq!(stamped[4].0, Some(65));
        assert!(matches!(
            &stamped[4].1,
            AgentEvent::TurnFinished {
                turn_id: Some(id),
                reason: TurnFinishReason::Error,
                resume_handle: Some(_),
            } if id == "turn-65"
        ));
    }
}
