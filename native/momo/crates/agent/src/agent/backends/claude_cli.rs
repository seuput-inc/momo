//! Concrete [`AgentAdapter`] for Claude Code (`claude -p --output-format stream-json --verbose`).
//!
//! Spawns the user's installed `claude` CLI directly over `tokio::process` pipes (zero Node SDK
//! dependency), feeds stdout NDJSON lines through [`ClaudeStreamParser`], preserves `session_id`
//! across turns and hibernation via `--resume`, and cleanly kills active child processes on
//! `interrupt`, `hibernate`, or `stop`.

use crate::relock::Relock;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::ChildStdin;
use tokio::sync::{Mutex, mpsc};

use super::detect::{
    CliBinary, CliCommandSpec, DiscoveryEnv, TurnCancelSlot, build_tokio_command, finish_cli_child,
    format_nonzero_exit, resolve_effective_cli_env, spawn_bounded_stderr, spawn_cli_child,
};
use super::{CliJournal, Sessions, lookup_session};
use crate::agent::adapter::{AgentAdapter, AgentSession, BoxFuture};
use crate::agent::journal::{
    JournalStore, TurnCheckpointOutcome, is_pending_native_id, new_pending_handle,
};
use crate::agent::parsers::claude_stream::ClaudeStreamParser;
use crate::agent::types::{
    AgentCapabilities, AgentError, AgentEvent, ApprovalMode, BackendId, InstalledBackend,
    ProviderCliKind, ResumeHandle, SessionLifecycleState, SessionSpec, TurnFinishReason, TurnInput,
};

fn claude_user_message(prompt: &str, attachments: &[crate::agent::TurnAttachment]) -> Value {
    let mut content: Vec<_> = attachments
        .iter()
        .map(crate::agent::attachments::anthropic_image)
        .collect();
    // Claude reads the final text block for slash-command expansion.
    if !prompt.is_empty() {
        content.push(serde_json::json!({ "type": "text", "text": prompt }));
    }
    serde_json::json!({
        "type": "user",
        "message": { "role": "user", "content": content },
        "parent_tool_use_id": null,
        "session_id": ""
    })
}

async fn write_user_message(
    stdin: &mut ChildStdin,
    prompt: &str,
    attachments: &[crate::agent::TurnAttachment],
) -> Result<(), AgentError> {
    let mut line = claude_user_message(prompt, attachments).to_string();
    line.push('\n');
    stdin.write_all(line.as_bytes()).await?;
    Ok(())
}

const EVENT_CHANNEL_CAPACITY: usize = 256;
const CLAUDE_ENV_REMOVE: &[&str] = &["CLAUDECODE"];
/// Default idle bound when waiting for Claude Code stream-json output with no tool executing.
/// With `--include-partial-messages`, active thinking/text emits frequent deltas; 5 minutes of
/// total silence indicates a stalled network/OAuth/CLI connection rather than live generation.
const DEFAULT_STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// Default idle bound while a Claude Code tool call (e.g. Bash build/tests) or its compaction is actively running.
pub const DEFAULT_TOOL_IDLE_TIMEOUT: Duration = Duration::from_secs(900);
/// Claude Code's own bound on one MCP tool call (milliseconds). Its default ends an interactive `momo_ui` card's call
/// while the person is still reading it; Momo sets an hour unless the person set their own.
const MCP_TOOL_TIMEOUT_ENV: &str = "MCP_TOOL_TIMEOUT";
const DEFAULT_MCP_TOOL_TIMEOUT_MS: u64 = 3_600_000;
/// Bounded wait for `claude` to exit after stdout reaches EOF so a hung teardown cannot freeze a turn.
const DEFAULT_POST_EOF_EXIT_GRACE: Duration = Duration::from_secs(10);
/// Idle bound while Claude Code's reply is done and its turn waits on a background task (`run_in_background`) or a
/// `ScheduleWakeup`: it prints nothing until the task ends or the wake-up fires, then replies in the same process.
///
/// It is how often the reader looks again, not an end: while Claude Code still reports a background task running, the
/// task is alive (Claude Code watches its process and says when it ends), so the reader counts that as a sign of life
/// and keeps waiting; ending the process here would kill the task (`[killed]` in its output file), as it did a
/// worker's 30-minute release check at exactly this bound. Only a turn that waits on nothing Claude Code reports
/// (its tasks ended, no wake-up pending) and stays silent this long is ended, with [`BACKGROUND_WAIT_WARNING`].
const DEFAULT_BACKGROUND_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How long past its time a `ScheduleWakeup` wake-up may take to show (Claude Code rounds it to the minute).
const WAKEUP_GRACE: Duration = Duration::from_secs(5 * 60);
/// The notice of a turn whose reply was done and that waited on nothing Claude Code still reported but stayed silent
/// past [`DEFAULT_BACKGROUND_IDLE_TIMEOUT`] (a warning: the reply stands).
pub const BACKGROUND_WAIT_WARNING: &str = "background_wait_warning";

/// Claude Code's own tools a turn held to reading never runs (`--disallowedTools`): every one that writes a file, runs a
/// command or starts a sub-agent (which would run its own).
const SCOPED_REFUSED_TOOLS: [&str; 9] = [
    "Bash",
    "BashOutput",
    "KillShell",
    "Edit",
    "MultiEdit",
    "Write",
    "NotebookEdit",
    "Task",
    "Agent",
];

/// Every tool of Momo's MCP server (`--mcp-config`'s `momo`), allowed without a prompt in a turn held to reading.
const MOMO_MCP_TOOLS: &str = "mcp__momo";

/// Maps Momo [`ApprovalMode`] onto Claude Code `--permission-mode` values.
pub const fn claude_permission_mode(mode: ApprovalMode) -> &'static str {
    match mode {
        ApprovalMode::Ask => "default",
        ApprovalMode::AutoApprove => "acceptEdits",
        ApprovalMode::ReadOnly => "plan",
        ApprovalMode::FullAccess => "bypassPermissions",
    }
}

/// The standing instructions of a turn (or of the persistent stream): the turn's own, else the session's.
pub fn claude_instructions<'a>(
    spec: &'a SessionSpec,
    turn: Option<&'a TurnInput>,
) -> Option<&'a str> {
    turn.and_then(|input| input.system_prompt.as_deref())
        .or(spec.system_prompt.as_deref())
        .filter(|prompt| !prompt.is_empty())
}

/// A turn's instructions as the file `--append-system-prompt-file` names, removed when dropped (after the turn's
/// process ends). The text never rides the command line: Windows starts an npm `claude.cmd` through cmd.exe, which
/// ends the command at the first line break and expands `%NAME%`, so the rules arrived cut to their first line
/// (measured with Claude Code 2.1.333 against a loopback endpoint, 1 Dec 2026). The file is the user's own temp
/// file: owner-only (0600) on macOS, and on Windows under `%TEMP%`, whose ACL lets only the user, SYSTEM and
/// administrators in.
pub struct InstructionsFile(tempfile::NamedTempFile);

/// The first line of every instructions file Momo writes for Claude, which a stale-file sweep checks before it removes
/// one: an HTML comment, which the model reads past.
pub const INSTRUCTIONS_MARKER: &str = "<!-- momo-managed-ephemeral-instructions -->";

impl InstructionsFile {
    pub fn write(text: &str) -> std::io::Result<Self> {
        use std::io::Write as _;
        // A file a killed launch left behind goes once it is an hour old (Claude reads it when it starts).
        super::codex_cli::sweep_stale(
            &std::env::temp_dir(),
            "momo-instructions-",
            ".md",
            INSTRUCTIONS_MARKER,
        );
        let mut file = tempfile::Builder::new()
            .prefix("momo-instructions-")
            .suffix(".md")
            .rand_bytes(super::codex_cli::RANDOM_LEN)
            .tempfile()?;
        file.write_all(format!("{INSTRUCTIONS_MARKER}\n{text}").as_bytes())?;
        file.flush()?;
        Ok(Self(file))
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

/// The MCP servers the person installed in omp (`agent::user_mcp`) as the second file `--mcp-config` names, removed
/// when dropped (after the turn's process ends). Never the command line: a signed-in server's bearer token would show
/// in every process listing; the file is owner-only like [`InstructionsFile`].
pub struct McpConfigFile(tempfile::NamedTempFile);

/// The first line of every MCP config file Momo writes for Claude, which the stale-file sweep checks (valid JSON).
const MCP_CONFIG_MARKER: &str = "{\"mcpServers\":";

impl McpConfigFile {
    /// The turn's file, or none: a turn held to reading gets no server but Momo's, and a session without the person's
    /// servers gets no file.
    pub fn for_turn(
        spec: &SessionSpec,
        turn: &TurnInput,
        version: Option<&str>,
    ) -> std::io::Result<Option<Self>> {
        if turn.permission_scope.is_some() {
            return Ok(None);
        }
        let mcp = crate::agent::user_mcp::UserMcp::for_session(spec);
        let mut servers = claude_user_mcp_servers(&mcp);
        if servers.is_empty() {
            return Ok(None);
        }
        // Claude Code 2.1.287+ supports overriding a server author's upfront
        // tool hints. Claude still owns tool search, connection timing and the
        // fallback for models or deployments without it. Leave its env intact.
        if version
            .and_then(|v| momo_base::tailscale::compare_versions(v, "2.1.287"))
            .is_some_and(|order| order.is_ge())
        {
            for entry in servers.values_mut() {
                entry["alwaysLoad"] = Value::Bool(false);
            }
        }
        Self::write(&servers).map(Some)
    }

    fn write(servers: &serde_json::Map<String, serde_json::Value>) -> std::io::Result<Self> {
        use std::io::Write as _;
        super::codex_cli::sweep_stale(
            &std::env::temp_dir(),
            "momo-mcp-",
            ".json",
            MCP_CONFIG_MARKER,
        );
        let mut file = tempfile::Builder::new()
            .prefix("momo-mcp-")
            .suffix(".json")
            .rand_bytes(super::codex_cli::RANDOM_LEN)
            .tempfile()?;
        let body = serde_json::Value::Object(servers.clone()).to_string();
        file.write_all(format!("{MCP_CONFIG_MARKER}\n{body}}}").as_bytes())?;
        file.flush()?;
        Ok(Self(file))
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

/// Claude Code's `mcpServers` entries for the person's servers: stdio, `http` and `sse` with their headers (a
/// signed-in server's `Authorization: Bearer …`). A stdio server that needs its own working folder, which Claude Code's
/// config cannot state, stays out.
pub fn claude_user_mcp_servers(
    mcp: &crate::agent::user_mcp::UserMcp,
) -> serde_json::Map<String, serde_json::Value> {
    use crate::agent::user_mcp::UserMcpTransport;
    let mut servers = serde_json::Map::new();
    for server in &mcp.servers {
        let entry = match &server.transport {
            UserMcpTransport::Stdio { cwd: Some(_), .. } => continue,
            UserMcpTransport::Stdio {
                command, args, env, ..
            } => serde_json::json!({"type": "stdio", "command": command, "args": args, "env": env}),
            UserMcpTransport::Http { url, headers } => {
                serde_json::json!({"type": "http", "url": url, "headers": headers})
            }
            UserMcpTransport::Sse { url, headers } => {
                serde_json::json!({"type": "sse", "url": url, "headers": headers})
            }
        };
        servers.insert(server.name.clone(), entry);
    }
    servers
}

/// Gives Claude Code [`DEFAULT_MCP_TOOL_TIMEOUT_MS`] for one MCP tool call unless the session's env or Momo's own
/// (`inherited`, which the child inherits) already names one.
fn with_mcp_tool_timeout(
    env: &mut std::collections::BTreeMap<String, String>,
    inherited: Option<&std::ffi::OsStr>,
) {
    let set = |value: Option<&str>| value.is_some_and(|v| !v.trim().is_empty());
    if set(env.get(MCP_TOOL_TIMEOUT_ENV).map(String::as_str))
        || inherited.is_some_and(|v| set(v.to_str()))
    {
        return;
    }
    env.insert(
        MCP_TOOL_TIMEOUT_ENV.to_owned(),
        DEFAULT_MCP_TOOL_TIMEOUT_MS.to_string(),
    );
}

/// Builds the exact `claude` CLI invocation spec for a print/stream-json turn or persistent stream; `instructions`
/// is the file holding [`claude_instructions`].
pub fn build_claude_command(
    binary: PathBuf,
    spec: &SessionSpec,
    turn: Option<&TurnInput>,
    resume_id: Option<&str>,
    is_windows: bool,
    instructions: Option<&Path>,
    user_mcp: Option<&Path>,
) -> CliCommandSpec {
    let mut args = vec![
        "-p".to_owned(),
        "--output-format".to_owned(),
        "stream-json".to_owned(),
        "--verbose".to_owned(),
        "--include-partial-messages".to_owned(),
        "--input-format".to_owned(),
        "stream-json".to_owned(),
    ];

    if spec.bot_coordinator && !spec.disable_tools {
        // The hook inherits the host-set root and executable. A missing hook is a blocking
        // exit (2), even when Claude runs in bypassPermissions mode.
        let settings = serde_json::json!({"hooks":{"PreToolUse":[{"matcher":"^(Write|Edit|MultiEdit|NotebookEdit|Bash|PowerShell|Task|Agent|mcp__.*)$","hooks":[{
            "type":"command","command":"\"$MOMO_CLI_COMMAND\" bot-write-hook || exit 2"
        }]}]}});
        args.extend(["--settings".to_owned(), settings.to_string()]);
    } else if crate::agent::tool_output::enabled(spec)
        && turn.is_none_or(|t| t.permission_scope.is_none())
    {
        // Claude Code 2.1.121+ accepts updatedToolOutput for built-ins. No new
        // tool grant is needed. An unavailable helper leaves the result intact.
        let settings = serde_json::json!({"hooks":{"PostToolUse":[{"matcher":"^(Bash|Read|Grep)$","hooks":[{
            "type":"command","command":r#""$MOMO_CLI_COMMAND" output-hook || printf '{}'"#,"timeout":5
        }]}]}});
        args.extend(["--settings".to_owned(), settings.to_string()]);
    }
    if let Some(cli) = crate::agent::lease::mcp_cli(spec) {
        let config = serde_json::json!({"mcpServers":{"momo":{"command":cli,"args":["mcp"]}}});
        args.extend(["--mcp-config".to_owned(), config.to_string()]);
    }
    // The person's omp servers (`McpConfigFile`), never on a turn held to reading or a session without tools.
    if let Some(file) = user_mcp
        .filter(|_| !spec.disable_tools && turn.is_none_or(|turn| turn.permission_scope.is_none()))
    {
        args.extend([
            "--mcp-config".to_owned(),
            file.to_string_lossy().into_owned(),
        ]);
    }

    // A Momo-named conversation (`momo-pending-*`, recovered or new) is no Claude Code session yet: the turn starts
    // a new one, whose id then replaces Momo's.
    let effective_resume = resume_id
        .filter(|id| !id.is_empty())
        .or_else(|| spec.resume.as_ref().map(|handle| handle.native_id.as_str()))
        .filter(|id| !id.is_empty() && !is_pending_native_id(id));
    if let Some(id) = effective_resume {
        args.push("--resume".to_owned());
        args.push(id.to_owned());
    }

    if let Some(level) = turn.and_then(|input| input.effort.as_ref()) {
        args.extend(["--effort".to_owned(), level.clone()]);
    }
    let effective_model =
        spec.effective_model(turn.and_then(|input| input.model_override.as_deref()));
    if let Some(model) = effective_model {
        args.push("--model".to_owned());
        args.push(model.to_owned());
        // Claude Code's own Fast mode switch, stated both ways on a model that has it so a fast mode saved in the
        // account's Claude Code settings never runs unseen; a model without it gets no flag (`agent::speed`).
        if crate::agent::speed::account_claude_fast(
            spec.account_id.as_deref(),
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            model,
        ) {
            let fast = spec.effective_speed(turn) == crate::agent::speed::SpeedMode::Fast;
            args.push("--fast-mode".to_owned());
            args.push(if fast { "on" } else { "off" }.to_owned());
        }
    }

    // A turn the host held to reading (a bot's memory upkeep, `agent/permission_scope.rs`): Claude Code's own tools that
    // write, run or start an agent are refused, no MCP server loads but Momo's (whose calls the core's control boundary
    // holds to the scope), and nothing else is run without a prompt that `-p` never shows.
    let scoped = turn.is_some_and(|turn| turn.permission_scope.is_some());
    if scoped {
        args.push(format!(
            "--disallowedTools={}",
            SCOPED_REFUSED_TOOLS.join(",")
        ));
        args.push(format!("--allowedTools={MOMO_MCP_TOOLS}"));
        if !spec.disable_tools {
            args.push("--strict-mcp-config".to_owned());
        }
    }
    args.push("--permission-mode".to_owned());
    args.push(
        if scoped {
            claude_permission_mode(ApprovalMode::Ask)
        } else {
            claude_permission_mode(spec.approval_mode)
        }
        .to_owned(),
    );
    // A one-off session (`SessionSpec::ephemeral`: automatic titles, prompt suggestions): nothing in Claude Code's
    // own session history.
    if spec.ephemeral {
        args.push("--no-session-persistence".to_owned());
    }
    // No built-in tool (`--tools ""`), no MCP server (`--strict-mcp-config` with no `--mcp-config` loads none) and no
    // skill or command (Claude Code 2.1.336).
    if spec.disable_tools {
        args.extend(
            [
                "--tools",
                "",
                "--strict-mcp-config",
                "--disable-slash-commands",
            ]
            .map(str::to_owned),
        );
    }

    if let Some(file) = instructions {
        args.push("--append-system-prompt-file".to_owned());
        args.push(file.to_string_lossy().into_owned());
    }

    args.extend(spec.extra_args.iter().cloned());
    CliCommandSpec::new(binary, args, is_windows)
}

/// Pumps NDJSON lines from `reader` through [`ClaudeStreamParser`] into `tx`, returning the
/// observed [`ResumeHandle`] (if Claude emitted a `session_id`).
pub async fn pump_claude_stream<R: AsyncBufRead + Unpin>(
    reader: R,
    parser: &mut ClaudeStreamParser,
    tx: &mpsc::Sender<AgentEvent>,
) -> Result<Option<ResumeHandle>, AgentError> {
    super::pump_cli_lines(reader, tx, |line| parser.parse_line(line)).await?;
    Ok(parser.resume_handle())
}

/// How [`pump_claude_stream_inner`] ended a stream that did not fail.
struct PumpEnd {
    handle: Option<ResumeHandle>,
    /// The turn ended while Claude Code still waited on a background task: its process is ended now.
    end_child: bool,
}

impl TurnEndGuard {
    /// Remember delivery outside the pump. A new turn can cancel the reader after
    /// the result but before EOF, or cancel the subsequent wait for process exit.
    async fn forward(&mut self, runtime: &ClaudeSessionRuntime, event: AgentEvent) -> bool {
        let finished = matches!(event, AgentEvent::TurnFinished { .. });
        if let Err(error) = runtime.observe_event(&event, self.my_gen) {
            let _ = self
                .tx
                .send((self.my_gen, AgentEvent::failed(&error)))
                .await;
        }
        let sent = self.tx.send((self.my_gen, event)).await.is_ok();
        if finished {
            self.armed = false;
        }
        sent
    }
}

async fn pump_claude_stream_inner<R: AsyncBufRead + Unpin>(
    mut reader: R,
    parser: &mut ClaudeStreamParser,
    guard: &mut TurnEndGuard,
    runtime: &ClaudeSessionRuntime,
) -> Result<PumpEnd, AgentError> {
    let my_gen = guard.my_gen;
    let tx = &runtime.event_tx;
    let mut line = String::new();
    if let Some((id, baseline)) = runtime.journal.transcript().usage_baseline()
        && let Some(total) = baseline.cost_usd
    {
        parser.restore_cost(id, total);
    }
    let mut draining = false;
    let mut last_result = None;
    let mut synced_resume_id: Option<String> = None;
    // When the pending `ScheduleWakeup` wake-up is due.
    let mut wake_at: Option<tokio::time::Instant> = None;
    loop {
        line.clear();
        // A background task is a tool that runs past the reply, a wake-up a prompt Claude Code gives itself later:
        // Claude Code is silent until it ends or fires.
        let waits_on_background =
            parser.holds_finish() || parser.has_background_tasks() || wake_at.is_some();
        let mut idle_bound = if waits_on_background {
            runtime.background_idle_timeout
        } else if parser.works_in_silence() {
            runtime.tool_idle_timeout
        } else {
            runtime.stream_idle_timeout
        };
        if let Some(at) = wake_at {
            let until_wake = at.saturating_duration_since(tokio::time::Instant::now());
            idle_bound = idle_bound.max(until_wake + WAKEUP_GRACE);
        }
        let read = match tokio::time::timeout(idle_bound, reader.read_line(&mut line)).await {
            Ok(res) => res?,
            Err(_) => {
                // Claude Code still reports a background task running: the task lives (Claude Code says when it ends)
                // and its end is what the turn waits for. Ending the process would kill it.
                if parser.has_background_tasks() {
                    runtime.liveness.touch();
                    continue;
                }
                // An interactive `momo_ui` card waits on the person: their reading time is no stalled stream, and
                // ending the process would drop the card they are filling in. Claude Code's `MCP_TOOL_TIMEOUT` bounds it.
                if parser.waits_on_person() {
                    runtime.liveness.touch();
                    continue;
                }
                // The reply is done and only a background task's end was awaited: the turn ends as its `result` said.
                if let Some(held) = parser.take_held_finish() {
                    runtime.close_input(my_gen).await;
                    let _ = tx
                        .send((
                            my_gen,
                            AgentEvent::Error {
                                code: BACKGROUND_WAIT_WARNING.to_owned(),
                                message: format!(
                                    "Claude Code reported no running background task or pending wake-up yet stayed silent {} min after the reply; Momo ended its process",
                                    idle_bound.as_secs() / 60
                                ),
                                retryable: false,
                            },
                        ))
                        .await;
                    guard.forward(runtime, held).await;
                    return Ok(PumpEnd {
                        handle: parser.resume_handle(),
                        end_child: true,
                    });
                }
                return Err(AgentError::Timeout {
                    operation: format!(
                        "claude CLI stream idle for {}s without output",
                        idle_bound.as_secs()
                    ),
                });
            }
        };
        if read == 0 {
            break;
        }
        runtime.liveness.touch();
        // A `rate_limit_event` is the account's usage window (`usage` unit); a whole-account rejection also becomes a turn error.
        crate::usage::observe_claude_line(runtime.spec.account_id.as_deref(), &line);
        let parsed = parser.parse_line(&line);
        if let Some(question) = parser.take_context_question() {
            runtime.ask(my_gen, &question).await;
        }
        if let Some(change) = parser.take_wakeup_change() {
            wake_at = change.map(|delay| tokio::time::Instant::now() + delay);
        }
        runtime.liveness.set_working(
            parser.works_in_silence()
                || parser.has_background_tasks()
                || parser.holds_finish()
                || parser.has_pending_wakeup(),
        );
        match parsed {
            Ok(events) => {
                if let Some(handle) = parser.resume_handle()
                    && synced_resume_id.as_deref() != Some(handle.native_id.as_str())
                {
                    synced_resume_id = Some(handle.native_id.clone());
                    if let Err(error) = runtime.set_resume_handle(handle) {
                        let _ = tx.send((my_gen, AgentEvent::failed(&error))).await;
                    }
                }
                for event in events {
                    if let AgentEvent::Usage { usage } = &event
                        && usage.cost_usd.is_some()
                        && let (Some(id), Some(total)) = (parser.session_id(), parser.total_cost())
                    {
                        runtime.journal.transcript().set_usage_baseline(
                            id,
                            crate::agent::types::TokenUsage {
                                cost_usd: Some(total),
                                ..Default::default()
                            },
                            my_gen,
                        );
                    }
                    if matches!(event, AgentEvent::TurnFinished { .. }) {
                        // Claude may fold a steer into this result or give it its own reply. Closing stdin
                        // lets it drain all accepted lines. Only its last result ends the steered turn.
                        // A result held for background tasks or a wake-up never reaches this branch.
                        draining |= runtime.close_input(my_gen).await;
                        if draining {
                            last_result = Some(event);
                            continue;
                        }
                    } else if matches!(event, AgentEvent::TurnStarted { .. }) {
                        // A second reply has begun. EOF before its result is a disconnect.
                        last_result = None;
                    }
                    if !guard.forward(runtime, event).await {
                        return Ok(PumpEnd {
                            handle: parser.resume_handle(),
                            end_child: false,
                        });
                    }
                }
            }
            Err(error) => {
                let _ = tx.send((my_gen, AgentEvent::failed(&error))).await;
            }
        }
    }
    // The stream ended before Claude Code replied to its background tasks: the turn ends as its last `result` said.
    runtime.close_input(my_gen).await;
    if let Some(held) = parser.take_held_finish().or(last_result) {
        guard.forward(runtime, held).await;
    }
    Ok(PumpEnd {
        handle: parser.resume_handle(),
        end_child: false,
    })
}

/// Clears a session's `launching` mark however the start of its turn ends.
struct LaunchMark<'a>(&'a std::sync::atomic::AtomicBool);

impl Drop for LaunchMark<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// Ends the turn of a turn task that stopped before sending its end (a panic): the tab would otherwise run forever.
struct TurnEndGuard {
    tx: mpsc::Sender<(Option<u64>, AgentEvent)>,
    my_gen: Option<u64>,
    turn_id: Option<String>,
    armed: bool,
}

impl Drop for TurnEndGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let _ = self.tx.try_send((
            self.my_gen,
            AgentEvent::Error {
                code: "turn_task_lost".to_owned(),
                message: "Claude Code's turn stopped without finishing; Momo ended it".to_owned(),
                retryable: true,
            },
        ));
        let _ = self.tx.try_send((
            self.my_gen,
            AgentEvent::TurnFinished {
                turn_id: self.turn_id.take(),
                reason: TurnFinishReason::Error,
                resume_handle: None,
            },
        ));
    }
}

/// Only the lane's generation-tagged turns have a live channel for additional input.
struct ClaudeInput {
    turn_gen: u64,
    stdin: ChildStdin,
    steered: bool,
    effort_seq: u64,
}

struct ClaudeSessionRuntime {
    spec: SessionSpec,
    binary: PathBuf,
    cli_version: Option<String>,
    /// Keeps the managed version folder `binary` is in while this session can still run it (`cli_manager`).
    _cli_hold: Option<crate::agent::cli_manager::ActiveUse>,
    is_windows: bool,
    event_tx: mpsc::Sender<(Option<u64>, AgentEvent)>,
    journal: CliJournal,
    active_cancel: TurnCancelSlot,
    active_input: Mutex<Option<ClaudeInput>>,
    active_turn_task: StdMutex<Option<tokio::task::JoinHandle<()>>>,
    approval_mode: StdMutex<ApprovalMode>,
    /// R8 P1-6: Prior conversation history handed off on fresh thread after account switch.
    pending_handoff_history: StdMutex<Vec<crate::agent::types::HistoryMessage>>,
    stream_idle_timeout: Duration,
    tool_idle_timeout: Duration,
    background_idle_timeout: Duration,
    post_eof_exit_grace: Duration,
    /// The running turn's last sign of life (`AgentAdapter::turn_liveness`).
    liveness: crate::agent::LivenessClock,
    /// A turn is being started (sign-in check, spawn) and has no task in `active_turn_task` yet.
    launching: std::sync::atomic::AtomicBool,
    /// [`ClaudeStreamParser::fixed_tokens`] as the session's last process said.
    fixed_tokens: std::sync::atomic::AtomicU64,
}

impl ClaudeSessionRuntime {
    fn current_approval_mode(&self) -> ApprovalMode {
        *self.approval_mode.relock()
    }

    fn set_approval_mode_value(&self, mode: ApprovalMode) {
        *self.approval_mode.relock() = mode;
    }

    fn cancel_active_turn(&self) -> bool {
        self.active_cancel.cancel()
    }

    /// Serializes the last line with closing this child's stdin. A late EOF cannot close its successor.
    async fn close_input(&self, turn_gen: Option<u64>) -> bool {
        self.active_input
            .lock()
            .await
            .take_if(|input| Some(input.turn_gen) == turn_gen)
            .is_some_and(|input| input.steered)
    }

    /// Writes one line to the running turn's process, if its stdin is open and no steer writes to it now. A turn goes
    /// on without its answer.
    async fn ask(&self, turn_gen: Option<u64>, line: &str) {
        let Ok(mut active) = self.active_input.try_lock() else {
            return;
        };
        // A pipe that took only part of the line can take no other.
        let Some(mut pipe) = active.take_if(|pipe| Some(pipe.turn_gen) == turn_gen) else {
            return;
        };
        let write = pipe.stdin.write_all(line.as_bytes());
        if let Ok(Ok(())) = tokio::time::timeout(Duration::from_secs(1), write).await {
            *active = Some(pipe);
        }
    }

    fn set_resume_handle(&self, handle: ResumeHandle) -> Result<(), AgentError> {
        self.journal.bind_resume_handle(&self.spec, handle)
    }

    /// Records one event of the turn of generation `turn_gen` (a replaced turn's records nothing).
    fn observe_event(&self, event: &AgentEvent, turn_gen: Option<u64>) -> Result<(), AgentError> {
        self.journal.observe_event(event, turn_gen)
    }
}

/// Concrete [`AgentAdapter`] driving Claude Code over `--output-format stream-json`.
pub struct ClaudeCliAdapter {
    binary: CliBinary,
    journal_store: Option<Arc<JournalStore>>,
    sessions: Sessions<ClaudeSessionRuntime>,
    stream_idle_timeout: Duration,
    tool_idle_timeout: Duration,
    background_idle_timeout: Duration,
    post_eof_exit_grace: Duration,
}

impl Default for ClaudeCliAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl ClaudeCliAdapter {
    pub fn new() -> Self {
        Self {
            binary: CliBinary::Host,
            journal_store: None,
            sessions: Sessions::default(),
            stream_idle_timeout: DEFAULT_STREAM_IDLE_TIMEOUT,
            tool_idle_timeout: DEFAULT_TOOL_IDLE_TIMEOUT,
            background_idle_timeout: DEFAULT_BACKGROUND_IDLE_TIMEOUT,
            post_eof_exit_grace: DEFAULT_POST_EOF_EXIT_GRACE,
        }
    }

    /// Pins an explicit `claude` binary path (useful for tests and custom installs).
    pub fn with_binary(binary: impl Into<PathBuf>) -> Self {
        Self {
            binary: CliBinary::Path(binary.into()),
            ..Self::new()
        }
    }

    /// Uses a custom [`DiscoveryEnv`] instead of reading the host environment.
    pub fn with_discovery_env(env: DiscoveryEnv) -> Self {
        Self {
            binary: CliBinary::Environment(env),
            ..Self::new()
        }
    }

    /// Persists CLI session transcripts in `store` so restored sessions hydrate prior history.
    pub fn with_journal_store(mut self, store: Arc<JournalStore>) -> Self {
        self.journal_store = Some(store);
        self
    }

    #[cfg(all(test, unix))]
    pub fn with_stream_timeouts(
        mut self,
        stream_idle: Duration,
        tool_idle: Duration,
        post_eof_grace: Duration,
    ) -> Self {
        self.stream_idle_timeout = stream_idle;
        self.tool_idle_timeout = tool_idle;
        self.background_idle_timeout = tool_idle;
        self.post_eof_exit_grace = post_eof_grace;
        self
    }
}

impl AgentAdapter for ClaudeCliAdapter {
    fn id(&self) -> BackendId {
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode)
    }

    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::provider_cli(ProviderCliKind::ClaudeCode)
    }

    fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
        let report = self.binary.installed(self.id());
        Box::pin(async move { report })
    }

    fn start(&self, mut spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
        let resolved = self.binary.resolve(self.id());
        let injected = !matches!(self.binary, CliBinary::Host);
        let backend = self.id();
        let caps = self.capabilities();
        let sessions = Arc::clone(&self.sessions);
        let stream_idle_timeout = self.stream_idle_timeout;
        let tool_idle_timeout = self.tool_idle_timeout;
        let background_idle_timeout = self.background_idle_timeout;
        let post_eof_exit_grace = self.post_eof_exit_grace;
        // An ephemeral session (`SessionSpec::ephemeral`) leaves no journal of Momo's behind.
        let journal_store = self.journal_store.clone().filter(|_| !spec.ephemeral);
        Box::pin(async move {
            // A CLI that is missing is installed now (a new chat, a resumed one, a bot or a worker alike).
            let (binary, is_windows, cli_hold) =
                crate::agent::cli_manager::resolve_or_install(backend, resolved, injected).await?;
            if let Some(resume) = &spec.resume
                && resume.backend != backend
            {
                return Err(AgentError::InvalidResumeHandle {
                    expected: backend,
                    found: resume.backend,
                });
            }
            // Fail closed on invalid isolated_env / unisolated account_id before accepting the session.
            let _ = resolve_effective_cli_env(backend, &spec)?;
            let (tx, rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
            let mut initial_resume = spec
                .resume
                .clone()
                .filter(|h| h.compatible_with_account(spec.account_id.as_deref()));
            spec.resume = initial_resume.clone();
            // A conversation Claude Code has not named yet (a new tab, or one whose first turn never got that far) has
            // what has reached Claude Code to hand over; one it named has its own history there.
            let handoff_history = if initial_resume
                .as_ref()
                .is_none_or(|h| is_pending_native_id(&h.native_id))
            {
                spec.initial_history.clone()
            } else {
                Vec::new()
            };
            // A new tab's conversation gets a Momo id at once, so the pool saves it before the first turn and that
            // turn's message is on disk before Claude Code may run (and stays there if Momo stops before Claude Code
            // names the session). Claude Code's own id replaces it as soon as it reports one.
            if initial_resume.is_none() && journal_store.is_some() {
                let mut pending = new_pending_handle(backend)?;
                if let Some(acct) = &spec.account_id {
                    pending.set_account_id(acct.clone());
                }
                initial_resume = Some(pending);
            }
            let session_id = spec.session_id.clone();
            let transcript = super::open_cli_transcript(
                backend,
                &mut spec,
                journal_store,
                initial_resume.as_ref(),
            )
            .await?;

            let transcript = transcript.with_handoff(&handoff_history)?;
            let initial_mode = spec.approval_mode;
            // Capture the installed version with this session's executable, without
            // spawning another CLI process. A custom binary may differ from the host.
            let cli_version = if injected {
                None
            } else {
                crate::agent::cli_manager::shared()
                    .and_then(|manager| manager.status(ProviderCliKind::ClaudeCode))
                    .and_then(|status| status.version)
            };
            let runtime = Arc::new(ClaudeSessionRuntime {
                spec,
                binary,
                cli_version,
                _cli_hold: cli_hold,
                is_windows,
                event_tx: tx.clone(),
                journal: CliJournal::new(initial_resume.clone(), transcript),
                active_cancel: TurnCancelSlot::new(),
                active_input: Mutex::new(None),
                active_turn_task: StdMutex::new(None),
                approval_mode: StdMutex::new(initial_mode),
                pending_handoff_history: StdMutex::new(handoff_history),
                stream_idle_timeout,
                tool_idle_timeout,
                background_idle_timeout,
                post_eof_exit_grace,
                liveness: crate::agent::LivenessClock::default(),
                launching: std::sync::atomic::AtomicBool::new(false),
                fixed_tokens: Default::default(),
            });
            let mut session = AgentSession::new_tagged(session_id, backend, caps, rx);
            if let Some(handle) = initial_resume {
                session.set_resume_handle(handle);
            }
            session.track_runtime(&runtime);
            sessions.relock().insert(session.instance_id(), runtime);

            let _ = tx
                .send((None, AgentEvent::state(SessionLifecycleState::Ready)))
                .await;

            Ok(session)
        })
    }

    fn send_turn<'a>(
        &'a self,
        session: &'a AgentSession,
        input: TurnInput,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        let runtime = lookup_session(&self.sessions, session);
        let backend = self.id();
        Box::pin(async move {
            crate::agent::attachments::validate(backend, &input.attachments)?;
            let runtime = runtime?;
            runtime.liveness.restart();
            runtime.launching.store(true, Ordering::Relaxed);
            let launching = LaunchMark(&runtime.launching);
            let my_gen = input.turn_gen;
            // A Momo-named conversation is not Claude Code's: its first turn starts a new Claude Code session.
            let resume_id = runtime
                .journal
                .current_resume_handle()
                .map(|handle| handle.native_id)
                .filter(|id| !is_pending_native_id(id));
            if input.compact.is_some() && resume_id.is_none() {
                super::finish_uncompacted(&runtime.event_tx, my_gen, input.turn_id).await;
                return Ok(());
            }
            runtime.journal.record_user(&input)?;
            let launch = async {
                let instructions = claude_instructions(&runtime.spec, Some(&input))
                    .filter(|_| resume_id.is_none())
                    .map(InstructionsFile::write)
                    .transpose()?;
                let mut turn_spec = runtime.spec.clone();
                turn_spec.approval_mode = runtime.current_approval_mode();
                let user_mcp =
                    McpConfigFile::for_turn(&turn_spec, &input, runtime.cli_version.as_deref())?;
                let cmd_spec = build_claude_command(
                    runtime.binary.clone(),
                    &turn_spec,
                    Some(&input),
                    resume_id.as_deref(),
                    runtime.is_windows,
                    instructions.as_ref().map(InstructionsFile::path),
                    user_mcp.as_ref().map(McpConfigFile::path),
                );
                let mut effective_env = resolve_effective_cli_env(backend, &runtime.spec)?;
                with_mcp_tool_timeout(
                    &mut effective_env,
                    std::env::var_os(MCP_TOOL_TIMEOUT_ENV).as_deref(),
                );
                // Serialize OAuth token refresh per account BEFORE spawning `claude` so parallel
                // workers and the usage poller never race on the single-use rotating `refresh_token`.
                if !effective_env.contains_key("ANTHROPIC_API_KEY")
                    && (effective_env
                        .get("CLAUDE_CONFIG_DIR")
                        .is_some_and(|d| !d.is_empty())
                        || runtime.spec.account_id.is_some())
                {
                    let config_dir = effective_env
                        .get("CLAUDE_CONFIG_DIR")
                        .filter(|d| !d.is_empty())
                        .map(Path::new);
                    let user_data = crate::accounts::shared_registry().user_data().to_path_buf();
                    if let Err(_code) = crate::usage::active::claude_oauth::preflight_for_cli(
                        config_dir, &user_data,
                    )
                    .await
                    {
                        if let Some(account_id) = runtime.spec.account_id.as_deref() {
                            crate::accounts::shared_registry().record_sign_in(account_id, false);
                        }
                        return Err(AgentError::Provider {
                            status: Some(401),
                            message: "Claude Code sign-in expired. Please sign in again."
                                .to_owned(),
                            retryable: false,
                        });
                    }
                }
                let mut cmd = build_tokio_command(
                    &cmd_spec,
                    Some(&runtime.spec.cwd),
                    &effective_env,
                    CLAUDE_ENV_REMOVE,
                );

                if runtime.spec.bot_coordinator {
                    cmd.env("MOMO_BOT_WRITE_ROOT", &runtime.spec.cwd);
                }
                if input.effort.is_some() {
                    cmd.env_remove("CLAUDE_CODE_EFFORT_LEVEL");
                }
                let (mut child, process_tree) = spawn_cli_child(
                    &mut cmd,
                    "claude CLI",
                    ProviderCliKind::ClaudeCode,
                    &runtime.binary,
                )?;
                // Counted under this chat tab's row in the resources view until the child is reaped.
                let live_cli =
                    crate::procs::live_cli::register(&runtime.spec.session_id, child.id());
                let stderr_task = spawn_bounded_stderr(child.stderr.take());

                // `/compact` is Claude Code's own command only as the whole message.
                let mut effective_prompt = if let Some(focus) = &input.compact {
                    format!("/compact {focus}").trim_end().to_owned()
                } else {
                    let handoff = std::mem::take(&mut *runtime.pending_handoff_history.relock());
                    let effective_prompt = runtime.journal.handoff_prompt(&handoff, &input.prompt);
                    runtime.journal.instructions.relock().message(
                        claude_instructions(&runtime.spec, Some(&input)),
                        resume_id.is_some(),
                        &input,
                        effective_prompt,
                    )
                };
                let mut stdin = child.stdin.take().ok_or_else(|| AgentError::SpawnFailed {
                    message: "claude CLI child stdin pipe unavailable".to_owned(),
                })?;
                if input.compact.is_none() {
                    super::context_compiler::TurnReference::current().append(&mut effective_prompt);
                }
                write_user_message(&mut stdin, &effective_prompt, &input.attachments).await?;

                let stdout = child.stdout.take().ok_or_else(|| AgentError::SpawnFailed {
                    message: "claude CLI child stdout pipe unavailable".to_owned(),
                })?;
                Ok::<_, AgentError>((
                    (instructions, user_mcp),
                    child,
                    process_tree,
                    live_cli,
                    stderr_task,
                    stdin,
                    stdout,
                ))
            };
            let (instructions, mut child, mut process_tree, live_cli, stderr_task, stdin, stdout) =
                match launch.await {
                    Ok(launched) => launched,
                    Err(error) => {
                        // The turn ends here, as failed: a restart never revives it as one Momo was running. A
                        // failed write of that end is the next open's to close (interrupted).
                        let _ = runtime.journal.record_not_sent(
                            &format!("Claude Code could not start this turn: {error}"),
                            TurnCheckpointOutcome::Error,
                            my_gen,
                        );
                        return Err(error);
                    }
                };

            let (turn_gen, mut cancel_rx) = runtime.active_cancel.begin();
            // One-shot callers have no lane generation. Drop their stdin after the first line as before.
            *runtime.active_input.lock().await = my_gen.map(|turn_gen| ClaudeInput {
                turn_gen,
                stdin,
                steered: false,
                effort_seq: 0,
            });

            let runtime_bg = Arc::clone(&runtime);
            let turn_id = input.turn_id.clone();
            let compacts = input.compact.is_some();
            let handle = tokio::spawn(async move {
                // A turn task that ends without its turn's end (a panic) still ends the turn.
                let mut end_guard = TurnEndGuard {
                    tx: runtime_bg.event_tx.clone(),
                    my_gen,
                    turn_id,
                    armed: true,
                };
                // Held until the turn's process has ended, then removed (with the MCP config file).
                let _instructions = instructions;
                let mut parser = if compacts {
                    ClaudeStreamParser::for_compaction()
                } else {
                    ClaudeStreamParser::new()
                }
                .with_fixed_tokens(runtime_bg.fixed_tokens.load(Ordering::Relaxed));
                let reader = BufReader::new(stdout);
                let tx = runtime_bg.event_tx.clone();
                let mut stream_interrupted = false;
                let mut stream_timed_out = false;
                let mut stream_errored = false;
                let mut end_child = false;

                tokio::select! {
                    result = pump_claude_stream_inner(reader, &mut parser, &mut end_guard, &runtime_bg) => {
                        match result {
                            Ok(end) => {
                                if let Some(handle) = end.handle
                                    && let Err(error) = runtime_bg.set_resume_handle(handle)
                                {
                                    let _ = tx
                                        .send((
                                            my_gen,
                                            AgentEvent::failed(&error),
                                        ))
                                        .await;
                                }
                                end_child = end.end_child;
                            }
                            Err(error) => {
                                stream_errored = true;
                                let is_timeout = matches!(error, AgentError::Timeout { .. });
                                if is_timeout {
                                    stream_timed_out = true;
                                }
                                let _ = tx
                                    .send((
                                        my_gen,
                                        AgentEvent::Error {
                                            code: if is_timeout {
                                                "stream_timeout".to_owned()
                                            } else {
                                                error.code().to_owned()
                                            },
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

                runtime_bg
                    .fixed_tokens
                    .store(parser.fixed_tokens(), Ordering::Relaxed);
                runtime_bg.close_input(my_gen).await;
                // If stdout timed out, terminate the hung process tree immediately; if stdout hit EOF
                // normally, bound `child.wait()` so a hung teardown cannot block turn completion forever.
                let (interrupted, exit_status, stderr_tail) =
                    if stream_interrupted || stream_timed_out || end_child {
                        let (_, status, tail) = finish_cli_child(
                            &mut child,
                            &mut process_tree,
                            stderr_task,
                            &mut cancel_rx,
                            true,
                        )
                        .await;
                        (stream_interrupted, status, tail)
                    } else {
                        let grace = runtime_bg.post_eof_exit_grace;
                        let mut post_eof_timed_out = false;
                        let (waited_interrupted, waited_status) = tokio::select! {
                            status = child.wait() => (false, status.ok()),
                            _ = &mut cancel_rx => {
                                process_tree.terminate_and_wait(&mut child).await;
                                (true, None)
                            }
                            _ = tokio::time::sleep(grace) => {
                                post_eof_timed_out = true;
                                process_tree.terminate_and_wait(&mut child).await;
                                (false, None)
                            }
                        };
                        if !waited_interrupted && !post_eof_timed_out {
                            process_tree.mark_reaped();
                        }
                        let mut stderr_task = stderr_task;
                        let tail = match tokio::time::timeout(
                            super::detect::STDERR_POST_EXIT_DRAIN,
                            &mut stderr_task,
                        )
                        .await
                        {
                            Ok(Ok(tail)) => tail,
                            _ => {
                                stderr_task.abort();
                                String::new()
                            }
                        };
                        if post_eof_timed_out && end_guard.armed && !stream_errored {
                            stream_errored = true;
                            let detail = if tail.is_empty() {
                                format!(
                                    "claude CLI closed stdout and did not exit within {}s",
                                    grace.as_secs()
                                )
                            } else {
                                format!(
                                    "claude CLI closed stdout and did not exit within {}s: {tail}",
                                    grace.as_secs()
                                )
                            };
                            let _ = tx
                                .send((
                                    my_gen,
                                    AgentEvent::Error {
                                        code: "stream_disconnected".to_owned(),
                                        message: detail,
                                        retryable: true,
                                    },
                                ))
                                .await;
                        }
                        (waited_interrupted, waited_status, tail)
                    };
                drop(live_cli);

                if let Some(handle) = parser.resume_handle()
                    && let Err(error) = runtime_bg.set_resume_handle(handle)
                {
                    let _ = tx.send((my_gen, AgentEvent::failed(&error))).await;
                }
                if let Some(status) = exit_status.filter(|status| !status.success()) {
                    let _ = tx
                        .send((
                            my_gen,
                            AgentEvent::Error {
                                code: "cli_exit_error".to_owned(),
                                message: format_nonzero_exit("claude CLI", status, &stderr_tail),
                                retryable: false,
                            },
                        ))
                        .await;
                } else if end_guard.armed && !interrupted && !stream_errored {
                    let detail = if stderr_tail.is_empty() {
                        "claude CLI stream closed before completing the turn".to_owned()
                    } else {
                        format!(
                            "claude CLI stream closed before completing the turn: {stderr_tail}"
                        )
                    };
                    let _ = tx
                        .send((
                            my_gen,
                            AgentEvent::Error {
                                code: "stream_disconnected".to_owned(),
                                message: detail,
                                retryable: true,
                            },
                        ))
                        .await;
                }
                if end_guard.armed {
                    let ev = AgentEvent::TurnFinished {
                        turn_id: input.turn_id,
                        reason: if interrupted {
                            TurnFinishReason::Interrupted
                        } else {
                            TurnFinishReason::Error
                        },
                        resume_handle: runtime_bg.journal.current_resume_handle().map(Box::new),
                    };
                    end_guard.forward(&runtime_bg, ev).await;
                }
                runtime_bg.active_cancel.finish(turn_gen);
            });
            *runtime.active_turn_task.relock() = Some(handle);
            drop(launching);

            Ok(())
        })
    }

    fn steer<'a>(
        &'a self,
        session: &'a AgentSession,
        input: TurnInput,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        let runtime = lookup_session(&self.sessions, session);
        let backend = self.id();
        Box::pin(async move {
            crate::agent::attachments::validate(backend, &input.attachments)?;
            let runtime = runtime?;
            let mut active = runtime.active_input.lock().await;
            // On a partial write or cancellation, close the broken pipe so no other line can join it.
            let mut pipe = active
                .take_if(|pipe| Some(pipe.turn_gen) == input.turn_gen)
                .ok_or_else(|| AgentError::UnsupportedCapability {
                    backend,
                    capability: "mid_turn_steer".to_owned(),
                })?;
            tokio::time::timeout(Duration::from_secs(5), async {
                // Claude Code merges flag settings with the launch settings.
                // Keep this line and its user message on the same input lock.
                if let Some(level) = input.steer_effort() {
                    pipe.effort_seq += 1;
                    let update = serde_json::json!({
                        "type":"control_request",
                        "request_id":format!("momo-effort-{}-{level}",pipe.effort_seq),
                        "request":{"subtype":"apply_flag_settings","settings":{"effortLevel":level}}
                    });
                    pipe.stdin
                        .write_all(format!("{update}\n").as_bytes())
                        .await?;
                }
                write_user_message(&mut pipe.stdin, &input.prompt, &input.attachments).await
            })
            .await
            .map_err(|_| AgentError::Timeout {
                operation: "writing to Claude Code".to_owned(),
            })??;
            pipe.steered = true;
            *active = Some(pipe);
            // The child already took this message. A journal error cannot safely prompt a retry.
            if let Err(error) = runtime.journal.record_steer(&input) {
                let _ = runtime
                    .event_tx
                    .try_send((input.turn_gen, AgentEvent::failed(&error)));
            }
            Ok(())
        })
    }

    fn turn_liveness(&self, session_id: &str) -> Option<crate::agent::TurnLiveness> {
        let runtime = self
            .sessions
            .relock()
            .values()
            .find(|runtime| runtime.spec.session_id == session_id)
            .cloned()?;
        // A turn being started is alive; otherwise its task is, until it ended (with its turn's end, or a panic).
        let alive = runtime.launching.load(Ordering::Relaxed)
            || runtime
                .active_turn_task
                .relock()
                .as_ref()
                .is_some_and(|task| !task.is_finished());
        Some(runtime.liveness.snapshot(alive))
    }

    fn interrupt<'a>(&'a self, session: &'a AgentSession) -> BoxFuture<'a, Result<(), AgentError>> {
        let runtime = lookup_session(&self.sessions, session);
        Box::pin(async move {
            let runtime = runtime?;
            let _ = runtime.cancel_active_turn();
            Ok(())
        })
    }

    fn set_approval_mode<'a>(
        &'a self,
        session: &'a AgentSession,
        mode: ApprovalMode,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        let runtime = lookup_session(&self.sessions, session);
        Box::pin(async move {
            let runtime = runtime?;
            let prev_mode = runtime.current_approval_mode();
            runtime.set_approval_mode_value(mode);
            // When lowering permissions mid-turn, terminate and await the active child running
            // under broader flags before confirming success (#4).
            if mode.strictness() > prev_mode.strictness() {
                let _ = runtime.cancel_active_turn();
                let in_flight = runtime.active_turn_task.relock().take();
                if let Some(task) = in_flight {
                    let _ = task.await;
                }
            }
            Ok(())
        })
    }

    fn hibernate<'a>(
        &'a self,
        session: &'a mut AgentSession,
    ) -> BoxFuture<'a, Result<ResumeHandle, AgentError>> {
        let instance_id = session.instance_id();
        let sessions = Arc::clone(&self.sessions);
        let runtime = sessions.relock().get(&instance_id).cloned();
        Box::pin(async move {
            let handle = if let Some(rt) = runtime {
                let found = rt
                    .journal
                    .current_resume_handle()
                    .or_else(|| session.resume_handle().cloned())
                    .or_else(|| rt.spec.resume.clone());
                let Some(handle) = found else {
                    return Err(AgentError::InvalidSpec {
                        message: "Claude session has no observed session_id to hibernate with"
                            .to_owned(),
                    });
                };
                rt.journal.flush_checkpoint(&handle)?;
                let _ = rt.cancel_active_turn();
                sessions.relock().remove(&instance_id);
                let _ = rt
                    .event_tx
                    .try_send((None, AgentEvent::state(SessionLifecycleState::Hibernated)));
                handle
            } else {
                let Some(handle) = session.resume_handle().cloned() else {
                    return Err(AgentError::InvalidSpec {
                        message: "Claude session has no observed session_id to hibernate with"
                            .to_owned(),
                    });
                };
                handle
            };

            Ok(session.mark_hibernated(handle))
        })
    }

    fn resume(
        &self,
        handle: ResumeHandle,
        spec: SessionSpec,
    ) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
        crate::agent::adapter::resume_by_start(self, handle, spec)
    }

    fn session_messages<'a>(&'a self, session: &'a AgentSession) -> BoxFuture<'a, Vec<Value>> {
        let messages = lookup_session(&self.sessions, session)
            .map(|rt| rt.journal.transcript_messages())
            .unwrap_or_default();
        Box::pin(async move { messages })
    }

    fn stop<'a>(&'a self, session: &'a mut AgentSession) -> BoxFuture<'a, Result<(), AgentError>> {
        let instance_id = session.instance_id();
        let runtime = self.sessions.relock().remove(&instance_id);
        Box::pin(async move {
            if let Some(rt) = runtime {
                let _ = rt.cancel_active_turn();
                let _ = rt
                    .event_tx
                    .try_send((None, AgentEvent::state(SessionLifecycleState::Stopped)));
            }
            session.mark_stopped();
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use crate::agent::backends::test_steps::{downgrade_after_result, write_fake_cli};
    use std::io::Cursor;

    use super::*;
    use crate::agent::backends::test_steps::{send_text, start_session};

    #[test]
    fn attached_turn_uses_stream_json_and_ordered_image_blocks() {
        let spec = SessionSpec::new("s", "/repo");
        for text in ["look", ""] {
            let mut turn = TurnInput::text(text);
            turn.attachments = crate::agent::attachments::pictures();
            let cmd =
                build_claude_command("claude".into(), &spec, Some(&turn), None, false, None, None);
            assert!(
                cmd.args
                    .windows(2)
                    .any(|p| p == ["--input-format", "stream-json"])
            );
            let frame = claude_user_message(text, &turn.attachments);
            assert_eq!(frame["type"], "user");
            let blocks = frame["message"]["content"].as_array().unwrap();
            let offset = usize::from(!text.is_empty());
            assert_eq!(blocks.len(), offset + 2);
            if offset == 1 {
                assert_eq!(blocks.last().unwrap()["text"], text);
            }
            for (block, img) in blocks.iter().zip(&turn.attachments) {
                assert_eq!(
                    block,
                    &serde_json::json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":img.data_base64}})
                );
            }
        }
    }
    #[test]
    fn lazy_mcp_claude_defers_user_tool_schemas_only_on_supported_versions() {
        use crate::agent::user_mcp::tests::{hosted_spec, mobbin_dir};
        let dir = mobbin_dir();
        let spec = hosted_spec(dir.path());
        let turn = TurnInput::text("design");
        for (version, deferred) in [
            (None, false),
            (Some("2.1.286"), false),
            (Some("2.1.287"), true),
        ] {
            let file = McpConfigFile::for_turn(&spec, &turn, version)
                .unwrap()
                .unwrap();
            let body: Value = serde_json::from_slice(&std::fs::read(file.path()).unwrap()).unwrap();
            for name in ["files", "mobbin", "public"] {
                assert_eq!(
                    body["mcpServers"][name]["alwaysLoad"].as_bool(),
                    deferred.then_some(false)
                );
            }
        }
    }

    /// A turn held to reading (a bot's memory upkeep) refuses every writing or running tool, loads no MCP server but
    /// Momo's and prompts for nothing, whatever the session's own mode; the next turn is the session's again.
    /// #180: the person's omp servers (a stdio one, a signed-in Mobbin) reach Claude Code through an owner-only file
    /// beside Momo's own inline `momo`, never the command line; a `momo` of the person's never replaces Momo's, and one
    /// never signed in or expired is left out without failing the turn.
    #[test]
    fn the_person_s_omp_mcp_servers_ride_a_second_config_file_beside_momo_s() {
        use crate::agent::user_mcp::tests::{MOBBIN, TOKEN, hosted_spec, mobbin_dir};
        let dir = mobbin_dir();
        let spec = hosted_spec(dir.path());
        let turn = TurnInput::text("design");
        let file = McpConfigFile::for_turn(&spec, &turn, None)
            .unwrap()
            .unwrap();
        let text = std::fs::read_to_string(file.path()).unwrap();
        assert!(text.starts_with(MCP_CONFIG_MARKER));
        let config: Value = serde_json::from_str(&text).unwrap();
        let servers = config["mcpServers"].as_object().unwrap();
        assert_eq!(
            servers.keys().map(String::as_str).collect::<Vec<_>>(),
            ["files", "mobbin", "public"]
        );
        assert_eq!(servers["files"]["command"], "npx");
        assert_eq!(servers["mobbin"]["type"], "http");
        assert_eq!(servers["mobbin"]["url"], MOBBIN);
        assert_eq!(
            servers["mobbin"]["headers"]["Authorization"],
            format!("Bearer {TOKEN}")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(file.path()).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "owner-only: {mode:o}");
        }

        let args = build_claude_command(
            "claude".into(),
            &spec,
            Some(&turn),
            None,
            false,
            None,
            Some(file.path()),
        )
        .args;
        let configs: Vec<&String> = args
            .windows(2)
            .filter(|p| p[0] == "--mcp-config")
            .map(|p| &p[1])
            .collect();
        assert_eq!(configs.len(), 2, "{args:?}");
        let momo: Value = serde_json::from_str(configs[0]).unwrap();
        assert_eq!(momo["mcpServers"]["momo"]["command"], "/momo tools/momo");
        assert_eq!(configs[1], &file.path().to_string_lossy());
        assert!(!args.iter().any(|a| a.contains(TOKEN)));

        // A turn held to reading gets Momo's server only, and the strict config keeps the account's own out.
        let mut scoped = turn.clone();
        scoped.permission_scope = Some(crate::agent::TurnPermissionScope::MemoryUpkeep);
        assert!(
            McpConfigFile::for_turn(&spec, &scoped, None)
                .unwrap()
                .is_none()
        );
        let args = build_claude_command(
            "claude".into(),
            &spec,
            Some(&scoped),
            None,
            false,
            None,
            Some(file.path()),
        )
        .args;
        assert_eq!(args.iter().filter(|a| *a == "--mcp-config").count(), 1);

        // No source, or nothing configured: no file at all.
        let mut bare = spec.clone();
        bare.user_mcp = None;
        assert!(
            McpConfigFile::for_turn(&bare, &turn, None)
                .unwrap()
                .is_none()
        );
        let path = file.path().to_path_buf();
        drop(file);
        assert!(!path.exists(), "removed after the turn");
    }

    #[test]
    fn a_turn_held_to_reading_refuses_writing_tools_and_other_mcp_servers() {
        let mut spec = SessionSpec::new("s", "/repo");
        spec.approval_mode = ApprovalMode::FullAccess;
        let mut turn = TurnInput::text("look");
        turn.permission_scope = Some(crate::agent::TurnPermissionScope::MemoryUpkeep);
        let args =
            build_claude_command("claude".into(), &spec, Some(&turn), None, false, None, None).args;
        let refused = args
            .iter()
            .find_map(|arg| arg.strip_prefix("--disallowedTools="))
            .unwrap();
        for tool in [
            "Bash",
            "Edit",
            "MultiEdit",
            "Write",
            "NotebookEdit",
            "Task",
            "Agent",
        ] {
            assert!(refused.split(',').any(|named| named == tool), "{tool}");
        }
        assert!(args.iter().any(|arg| arg == "--allowedTools=mcp__momo"));
        assert!(args.iter().any(|arg| arg == "--strict-mcp-config"));
        assert!(
            args.windows(2)
                .any(|p| p == ["--permission-mode", "default"])
        );
        assert!(!args.iter().any(|arg| arg == "bypassPermissions"));
        let plain = build_claude_command(
            "claude".into(),
            &spec,
            Some(&TurnInput::text("fix")),
            None,
            false,
            None,
            None,
        )
        .args;
        assert!(
            plain
                .windows(2)
                .any(|p| p == ["--permission-mode", "bypassPermissions"])
        );
        assert!(!plain.iter().any(|arg| arg.starts_with("--disallowedTools")));
        assert!(!plain.iter().any(|arg| arg == "--strict-mcp-config"));
    }

    #[test]
    fn builds_exact_claude_stream_json_argv_with_resume_model_and_permissions() {
        let mut spec = SessionSpec::new("tab-claude", "/repo");
        spec.model = Some("claude-sonnet-4-6".to_owned());
        spec.approval_mode = ApprovalMode::AutoApprove;
        spec.system_prompt = Some("Be concise.".to_owned());
        spec.extra_args = vec!["--max-turns".to_owned(), "12".to_owned()];

        let mut turn = TurnInput::text("Inspect Cargo.toml");
        turn.model_override = Some("claude-opus-4-6".to_owned());

        let cmd = build_claude_command(
            PathBuf::from("C:\\Users\\dev\\AppData\\Roaming\\npm\\claude.cmd"),
            &spec,
            Some(&turn),
            Some("sess-999"),
            true,
            Some(Path::new("C:\\Temp\\momo-instructions-1.md")),
            None,
        );

        assert!(cmd.use_cmd_shim);
        assert_eq!(
            cmd.args,
            [
                "-p",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "--input-format",
                "stream-json",
                "--resume",
                "sess-999",
                "--model",
                "claude-opus-4-6",
                "--fast-mode",
                "off",
                "--permission-mode",
                "acceptEdits",
                "--append-system-prompt-file",
                "C:\\Temp\\momo-instructions-1.md",
                "--max-turns",
                "12",
            ]
        );
    }

    /// An automatic title's throwaway session: no session in Claude Code's history, no built-in tool, no MCP server,
    /// no skill; an ordinary session gets none of these flags.
    #[test]
    fn a_throwaway_session_keeps_no_history_and_gets_no_tools() {
        let mut spec = SessionSpec::new("momo-title-1", "/tmp/momo-title-x");
        spec.approval_mode = ApprovalMode::ReadOnly;
        spec.ephemeral = true;
        spec.disable_tools = true;
        let turn = TurnInput::text("Name this chat");
        let args = build_claude_command(
            PathBuf::from("claude"),
            &spec,
            Some(&turn),
            None,
            false,
            None,
            None,
        )
        .args;
        let tail = &args[args.iter().position(|a| a == "--permission-mode").unwrap()..];
        assert_eq!(
            tail,
            [
                "--permission-mode",
                "plan",
                "--no-session-persistence",
                "--tools",
                "",
                "--strict-mcp-config",
                "--disable-slash-commands",
            ]
        );
        // On Windows the empty tool list survives cmd.exe as `""`.
        assert_eq!(super::super::detect::quote_cmd_arg(""), "\"\"");

        spec.ephemeral = false;
        spec.disable_tools = false;
        let args = build_claude_command(
            PathBuf::from("claude"),
            &spec,
            Some(&turn),
            None,
            false,
            None,
            None,
        )
        .args;
        for flag in ["--no-session-persistence", "--tools", "--strict-mcp-config"] {
            assert!(!args.iter().any(|a| a == flag), "{flag} in {args:?}");
        }
    }

    #[test]
    fn tool_output_hook_needs_a_local_lease_and_no_new_grant() {
        let mut spec = SessionSpec::new("test", ".");
        spec.hosted = true;
        spec.backend = Some(BackendId::ProviderCli(
            crate::agent::ProviderCliKind::ClaudeCode,
        ));
        spec.env.insert("MOMO_CLI_COMMAND".into(), "momo".into());
        let has_hook = |s: &SessionSpec| {
            build_claude_command("claude".into(), s, None, None, false, None, None)
                .args
                .iter()
                .any(|a| a.contains("output-hook"))
        };
        spec.approval_mode = ApprovalMode::FullAccess;
        assert!(!has_hook(&spec));
        spec.env
            .insert(crate::agent::lease::ENV.into(), "synthetic".into());
        assert!(has_hook(&spec));
        let args = build_claude_command("claude".into(), &spec, None, None, false, None, None).args;
        let settings = args
            .windows(2)
            .find(|pair| pair[0] == "--settings")
            .unwrap();
        let settings: serde_json::Value = serde_json::from_str(&settings[1]).unwrap();
        assert_eq!(
            settings["hooks"]["PostToolUse"][0]["matcher"],
            "^(Bash|Read|Grep)$"
        );
        for mode in [
            ApprovalMode::Ask,
            ApprovalMode::ReadOnly,
            ApprovalMode::AutoApprove,
        ] {
            spec.approval_mode = mode;
            assert!(!has_hook(&spec));
        }
    }

    #[test]
    fn coordinator_hook_applies_even_in_bypass_permissions() {
        let mut spec = SessionSpec::new("bot", "/bot");
        let build = |s: &SessionSpec| {
            build_claude_command("claude".into(), s, None, None, false, None, None).args
        };
        assert!(!build(&spec).iter().any(|arg| arg == "--settings"));
        spec.bot_coordinator = true;
        for mode in [
            ApprovalMode::Ask,
            ApprovalMode::AutoApprove,
            ApprovalMode::FullAccess,
        ] {
            spec.approval_mode = mode;
            let args = build(&spec);
            let settings = args.windows(2).find(|p| p[0] == "--settings").unwrap();
            let settings: serde_json::Value = serde_json::from_str(&settings[1]).unwrap();
            let pre_tool = &settings["hooks"]["PreToolUse"][0];
            let matcher = regex::Regex::new(pre_tool["matcher"].as_str().unwrap()).unwrap();
            for (tool, refused) in [
                ("mcp__momo__momo_ptc", false),
                ("mcp__files__write_file", true),
            ] {
                assert!(matcher.is_match(tool));
                assert_eq!(
                    crate::agent::bot_guard::refuses(
                        &spec.cwd,
                        &spec.cwd,
                        tool,
                        &serde_json::Value::Null
                    ),
                    refused,
                    "{tool}"
                );
            }
            assert!(
                pre_tool["hooks"][0]["command"]
                    .as_str()
                    .unwrap()
                    .contains("bot-write-hook || exit 2")
            );
        }
    }

    #[test]
    fn a_session_without_tools_starts_claude_code_with_none() {
        let mut spec = SessionSpec::new("momo-suggest", "/tmp/momo-suggest-1");
        spec.approval_mode = ApprovalMode::ReadOnly;
        let build = |spec: &SessionSpec| {
            build_claude_command(PathBuf::from("claude"), spec, None, None, false, None, None).args
        };
        let normal = build(&spec);
        assert!(
            !normal
                .iter()
                .any(|arg| arg == "--tools" || arg == "--strict-mcp-config")
        );
        spec.ephemeral = true;
        spec.disable_tools = true;
        let args = build(&spec);
        let at = args
            .iter()
            .position(|arg| arg == "--tools")
            .expect("--tools");
        assert_eq!(args[at + 1], "", "{args:?}");
        assert!(args.iter().any(|arg| arg == "--strict-mcp-config"));
        assert!(args.iter().any(|arg| arg == "--no-session-persistence"));
        // On Windows an npm `claude.cmd` gets the empty list as `""`, not as nothing.
        let windows = build_claude_command(
            PathBuf::from("claude.cmd"),
            &spec,
            None,
            None,
            true,
            None,
            None,
        );
        assert!(windows.use_cmd_shim);
    }

    /// An ephemeral session (the prompt suggestion) leaves no journal of Momo's behind, though its turn runs as any.
    #[tokio::test]
    async fn an_ephemeral_session_writes_no_journal() {
        let dir = tempfile::tempdir().unwrap();
        let journal_dir = dir.path().join("journals");
        let store = Arc::new(JournalStore::new(&journal_dir));
        let ndjson_path = dir.path().join("claude-turn.ndjson");
        std::fs::write(
            &ndjson_path,
            concat!(
                "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"cl-eph-1\",\"model\":\"claude-haiku-4-5\"}\n",
                "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"show the log\"}]}}\n",
                "{\"type\":\"result\",\"subtype\":\"success\",\"session_id\":\"cl-eph-1\"}\n"
            ),
        )
        .unwrap();
        #[cfg(windows)]
        let script = {
            let path = dir.path().join("fake-claude-eph.cmd");
            std::fs::write(
                &path,
                format!(
                    "@echo off\r\nif defined CLAUDE_CODE_EFFORT_LEVEL exit /b 1\r\ntype \"{}\"\r\n",
                    ndjson_path.display()
                ),
            )
            .unwrap();
            path
        };
        #[cfg(not(windows))]
        let script = {
            let escaped = ndjson_path.display().to_string().replace('\'', "'\''");
            write_fake_cli(
                dir.path(),
                "fake-claude-eph.sh",
                &format!(
                    "#!/bin/sh\ntest -z \"$CLAUDE_CODE_EFFORT_LEVEL\" || exit 1\ncat >/dev/null\ncat '{escaped}'\n"
                ),
            )
        };
        let adapter = ClaudeCliAdapter::with_binary(&script).with_journal_store(Arc::clone(&store));
        let mut spec = SessionSpec::new("momo-suggest-1", dir.path());
        spec.ephemeral = true;
        spec.disable_tools = true;
        spec.env
            .insert("CLAUDE_CODE_EFFORT_LEVEL".into(), "max".into());
        let mut turn = TurnInput::text("suggest");
        turn.effort = Some("low".into());
        let (mut session, mut rx) = start_session(&adapter, spec).await;
        adapter.send_turn(&session, turn).await.unwrap();
        let mut text = String::new();
        while let Some(ev) = tokio::time::timeout(std::time::Duration::from_secs(15), rx.recv())
            .await
            .expect("turn must finish promptly")
        {
            if let AgentEvent::TextDelta { text: delta, .. } = &ev {
                text.push_str(delta);
            }
            if matches!(ev, AgentEvent::TurnFinished { .. }) {
                break;
            }
        }
        assert!(text.contains("show the log"), "{text}");
        adapter.stop(&mut session).await.unwrap();
        assert_eq!(
            std::fs::read_dir(&journal_dir).map_or(0, Iterator::count),
            0,
            "no journal for an ephemeral session"
        );
    }

    #[test]
    fn an_ephemeral_session_keeps_no_claude_code_transcript() {
        let mut spec = SessionSpec::new("momo-suggest", "/tmp/momo-suggest-1");
        let build = |spec: &SessionSpec| {
            build_claude_command(PathBuf::from("claude"), spec, None, None, false, None, None).args
        };
        assert!(
            !build(&spec)
                .iter()
                .any(|arg| arg == "--no-session-persistence")
        );
        spec.ephemeral = true;
        assert!(
            build(&spec)
                .iter()
                .any(|arg| arg == "--no-session-persistence")
        );
    }

    #[test]
    fn fast_mode_rides_claude_codes_own_flag_only_on_models_that_offer_it() {
        use crate::agent::speed::SpeedMode;
        let fast_flag = |args: &[String]| {
            args.iter()
                .position(|arg| arg == "--fast-mode")
                .map(|at| args[at + 1].clone())
        };
        let mut spec = SessionSpec::new("tab-claude", "/repo");
        spec.model = Some("claude-opus-5-5".to_owned());
        let mut turn = TurnInput::text("hi");
        turn.speed = Some(SpeedMode::Fast);
        let cmd = build_claude_command(
            PathBuf::from("claude"),
            &spec,
            Some(&turn),
            None,
            false,
            None,
            None,
        );
        assert_eq!(fast_flag(&cmd.args).as_deref(), Some("on"));
        // Standard on a Fast-capable model says so, so a fast mode Claude Code saved earlier never runs unseen.
        turn.speed = Some(SpeedMode::Standard);
        let cmd = build_claude_command(
            PathBuf::from("claude"),
            &spec,
            Some(&turn),
            None,
            false,
            None,
            None,
        );
        assert_eq!(fast_flag(&cmd.args).as_deref(), Some("off"));
        // The session's speed applies to a turn that names none.
        spec.speed = SpeedMode::Fast;
        let cmd = build_claude_command(
            PathBuf::from("claude"),
            &spec,
            Some(&TurnInput::text("hi")),
            None,
            false,
            None,
            None,
        );
        assert_eq!(fast_flag(&cmd.args).as_deref(), Some("on"));
        // A model without Fast mode gets no flag at all (an older Claude Code would refuse an unknown one).
        turn.speed = Some(SpeedMode::Fast);
        turn.model_override = Some("claude-sonnet-4-6".to_owned());
        let cmd = build_claude_command(
            PathBuf::from("claude"),
            &spec,
            Some(&turn),
            None,
            false,
            None,
            None,
        );
        assert_eq!(fast_flag(&cmd.args), None);
    }

    #[test]
    fn a_turns_instructions_go_in_the_system_channel_never_in_the_prompt() {
        let mut spec = SessionSpec::new("tab-claude", "/repo");
        spec.system_prompt = Some("Be concise.".to_owned());
        let mut turn = TurnInput::text("/review hello");
        let rules = "<momo-bot>\n첫 줄 \"인용\" \\ 100% & | ^ !x! %PATH%\n</momo-bot>";
        turn.system_prompt = Some(rules.to_owned());
        assert_eq!(claude_instructions(&spec, Some(&turn)), Some(rules));
        assert_eq!(
            claude_instructions(&spec, Some(&TurnInput::text("hi"))),
            Some("Be concise.")
        );
        let file =
            InstructionsFile::write(claude_instructions(&spec, Some(&turn)).unwrap()).unwrap();
        let path = file.path().to_path_buf();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("{INSTRUCTIONS_MARKER}\n{rules}")
        );
        let cmd = build_claude_command(
            PathBuf::from("claude.cmd"),
            &spec,
            Some(&turn),
            None,
            true,
            Some(file.path()),
            None,
        );
        let at = cmd
            .args
            .iter()
            .position(|arg| arg == "--append-system-prompt-file")
            .unwrap();
        assert_eq!(Path::new(&cmd.args[at + 1]), path);
        // Nothing of the rules rides the command line a Windows `.cmd` shim hands to cmd.exe.
        assert!(
            !cmd.args.iter().any(|arg| arg.contains("momo-bot")
                || arg.contains('\n')
                || arg.contains("/review"))
        );
        assert_eq!(turn.prompt, "/review hello");
        drop(file);
        assert!(!path.exists(), "the file goes with the turn");
        // One a killed launch left (re-review F3) goes with the next turn's write once it is an hour old.
        let left = InstructionsFile::write("killed turn")
            .unwrap()
            .0
            .into_temp_path()
            .keep()
            .unwrap();
        // The user's own file of that name shape stays: it has no marker (re-review W1-1).
        let mine = tempfile::Builder::new()
            .prefix("momo-instructions-")
            .suffix(".md")
            .tempfile()
            .unwrap()
            .into_temp_path()
            .keep()
            .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&left)
            .unwrap()
            .set_modified(
                std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 60 * 60),
            )
            .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&mine)
            .unwrap()
            .set_modified(
                std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 60 * 60),
            )
            .unwrap();
        let next = InstructionsFile::write("next turn").unwrap();
        assert!(!left.exists(), "the stale file is gone");
        assert!(mine.exists(), "a file without the marker stays");
        let _ = std::fs::remove_file(&mine);
        assert!(next.path().exists());
    }

    #[tokio::test]
    async fn pumps_mock_claude_ndjson_stream_and_preserves_resume_handle() {
        let ndjson = concat!(
            "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"cl-sess-7\",\"model\":\"claude-sonnet-4-6\"}\n",
            "{\"type\":\"stream_event\",\"event\":{\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"model\":\"claude-sonnet-4-6\"}}}\n",
            "{\"type\":\"stream_event\",\"event\":{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello!\"}}}\n",
            "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"session_id\":\"cl-sess-7\"}\n",
        );
        let (tx, mut rx) = mpsc::channel(16);
        let mut parser = ClaudeStreamParser::new();
        let handle = pump_claude_stream(BufReader::new(Cursor::new(ndjson)), &mut parser, &tx)
            .await
            .unwrap()
            .unwrap();

        assert_eq!(
            handle,
            ResumeHandle::new(
                BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
                "cl-sess-7"
            )
        );
        drop(tx);

        let mut events = Vec::new();
        while let Some(ev) = rx.recv().await {
            events.push(ev);
        }
        assert!(events.iter().any(|ev| matches!(
            ev,
            AgentEvent::TextDelta { text, .. } if text == "Hello!"
        )));
        assert!(events.iter().any(|ev| matches!(
            ev,
            AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed,
                ..
            }
        )));
    }

    #[tokio::test]
    async fn hibernate_and_resume_preserve_claude_resume_handle_and_reject_mismatched_backend() {
        let adapter = ClaudeCliAdapter::with_binary("/usr/local/bin/claude");
        let mut spec = SessionSpec::new("tab-2", "/tmp");
        spec.resume = Some(ResumeHandle::new(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            "cl-resume-42",
        ));

        let mut session = adapter.start(spec).await.unwrap();
        let handle = adapter.hibernate(&mut session).await.unwrap();
        assert_eq!(session.state(), SessionLifecycleState::Hibernated);
        assert_eq!(handle.native_id, "cl-resume-42");

        let resumed = adapter
            .resume(handle.clone(), SessionSpec::new("tab-2", "/tmp"))
            .await
            .unwrap();
        assert_eq!(resumed.resume_handle(), Some(&handle));

        let err = adapter
            .resume(
                ResumeHandle::new(BackendId::Omp, "/tmp/omp.jsonl"),
                SessionSpec::new("tab-3", "/tmp"),
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), "invalid_resume_handle");
    }

    #[tokio::test]
    async fn claude_adapter_drains_verbose_stderr_without_deadlock_and_surfaces_nonzero_exit() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(windows)]
        let script = {
            let path = dir.path().join("fake-claude-fail.cmd");
            std::fs::write(
                &path,
                concat!(
                    "@echo off\r\n",
                    "for /L %%i in (1,1,2000) do @echo CLAUDE-STDERR-NOISE-%%i-0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ 1>&2\r\n",
                    "echo FINAL-FATAL-DIAGNOSTIC 1>&2\r\n",
                    "exit /b 42\r\n"
                ),
            )
            .unwrap();
            path
        };
        #[cfg(not(windows))]
        let script = {
            write_fake_cli(
                dir.path(),
                "fake-claude-fail.sh",
                "#!/bin/sh\ni=0\nwhile [ $i -lt 2500 ]; do\n  echo \"CLAUDE-STDERR-NOISE-$i-0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ\" >&2\n  i=$((i+1))\ndone\necho FINAL-FATAL-DIAGNOSTIC >&2\nexit 42\n",
            )
        };

        let adapter = ClaudeCliAdapter::with_binary(&script);
        let (session, mut rx) =
            start_session(&adapter, SessionSpec::new("tab-stderr-fail", dir.path())).await;
        send_text(&adapter, &session, "hello").await;

        let mut events = Vec::new();
        while let Some(ev) = tokio::time::timeout(std::time::Duration::from_secs(15), rx.recv())
            .await
            .expect("adapter must not deadlock on >128 KiB stderr")
        {
            let done = matches!(ev, AgentEvent::TurnFinished { .. });
            events.push(ev);
            if done {
                break;
            }
        }

        assert!(events.iter().any(|ev| matches!(
            ev,
            AgentEvent::Error { code, message, .. }
                if code == "cli_exit_error"
                    && message.contains("42")
                    && message.contains("FINAL-FATAL-DIAGNOSTIC")
        )));
        assert!(events.iter().any(|ev| matches!(
            ev,
            AgentEvent::TurnFinished {
                reason: TurnFinishReason::Error,
                ..
            }
        )));
    }

    /// The child waits for both steers while its tool runs, then exits only when the parent closes stdin.
    /// It can answer everything together or issue another result for the extra input.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_running_claude_tool_and_steers_share_one_process_and_one_turn() {
        for separate in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            if separate {
                std::fs::write(dir.path().join("separate"), "").unwrap();
            }
            let bin = write_fake_cli(
                dir.path(),
                "claude",
                r#"#!/bin/sh
set -e
IFS= read -r first
echo '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Read","input":{"path":"file"}}]}}'
IFS= read -r settings
echo '{"type":"control_response","response":{"subtype":"success","request_id":"momo-effort-1-high"}}'
IFS= read -r second
IFS= read -r third
printf '%s\n' "$first" "$settings" "$second" "$third" > inputs
echo '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}'
if test -f separate; then
  echo '{"type":"result","subtype":"success"}'
fi
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"updated"}]}}'
echo '{"type":"result","subtype":"success"}'
cat >/dev/null
"#,
            );
            let adapter = ClaudeCliAdapter::with_binary(bin);
            let (mut session, mut events) =
                start_session(&adapter, SessionSpec::new("claude-steer", dir.path())).await;
            let mut input = TurnInput::text("read");
            input.turn_gen = Some(7);
            adapter.send_turn(&session, input.clone()).await.unwrap();
            let mut saw_result = false;
            let mut text = String::new();
            loop {
                let (tag, event) =
                    tokio::time::timeout(Duration::from_secs(10), events.recv_tagged())
                        .await
                        .expect("the turn must finish without a replacement")
                        .unwrap();
                if matches!(event, AgentEvent::SessionStateChanged { .. }) {
                    continue;
                }
                assert_eq!(tag, Some(7));
                match event {
                    AgentEvent::ToolCallStarted { .. } => {
                        let mut stale = TurnInput::text("stale");
                        stale.turn_gen = Some(6);
                        assert!(matches!(
                            adapter.steer(&session, stale).await,
                            Err(AgentError::UnsupportedCapability { .. })
                        ));
                        input.prompt = "also\ncheck".into();
                        input.auto_levels = vec!["low".into(), "high".into()];
                        input.effort = Some("high".into());
                        adapter.steer(&session, input.clone()).await.unwrap();
                        input.auto_levels.clear();
                        input.prompt.clear();
                        input.attachments = crate::agent::attachments::pictures();
                        adapter.steer(&session, input.clone()).await.unwrap();
                    }
                    AgentEvent::ToolCallFinished { call_id, .. } => saw_result = call_id == "t1",
                    AgentEvent::TextDelta { text: delta, .. } => text.push_str(&delta),
                    AgentEvent::Error { message, .. } => panic!("{message}"),
                    AgentEvent::TurnFinished { reason, .. } => {
                        assert_eq!(reason, TurnFinishReason::Completed);
                        break;
                    }
                    _ => {}
                }
            }
            assert!(saw_result);
            assert_eq!(text, "updated");
            let lines = std::fs::read_to_string(dir.path().join("inputs")).unwrap();
            let frames: Vec<Value> = lines
                .lines()
                .map(|s| serde_json::from_str(s).unwrap())
                .collect();
            assert_eq!(
                frames,
                [
                    claude_user_message("read", &[]),
                    serde_json::json!({"type":"control_request","request_id":"momo-effort-1-high",
                        "request":{"subtype":"apply_flag_settings","settings":{"effortLevel":"high"}}}),
                    claude_user_message("also\ncheck", &[]),
                    claude_user_message("", &input.attachments),
                ]
            );
            assert!(matches!(
                adapter.steer(&session, input).await,
                Err(AgentError::UnsupportedCapability { .. })
            ));
            adapter.stop(&mut session).await.unwrap();
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_home_reference_reaches_only_the_current_user_message() {
        let dir = tempfile::tempdir().unwrap();
        let bin = write_fake_cli(
            dir.path(),
            "claude",
            r#"#!/bin/sh
IFS= read -r input
printf '%s\n' "$input" >> inputs
echo '{"type":"result","subtype":"success","session_id":"cl-home"}'
"#,
        );
        let adapter = ClaudeCliAdapter::with_binary(bin);
        let spec = SessionSpec::new("home-claude", dir.path());
        let expected = super::super::test_steps::home_reference_turns(&adapter, spec).await;
        let lines = std::fs::read_to_string(dir.path().join("inputs")).unwrap();
        let frames: Vec<Value> = lines
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(frames, expected.map(|text| claude_user_message(&text, &[])));
    }

    #[tokio::test]
    async fn claude_adapter_persists_transcript_across_restore_and_tags_turn_gen() {
        let dir = tempfile::tempdir().unwrap();
        let journal_dir = dir.path().join("journals");
        let store = Arc::new(JournalStore::new(&journal_dir));

        let ndjson_path = dir.path().join("claude-turn.ndjson");
        std::fs::write(
            &ndjson_path,
            concat!(
                "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"cl-restore-99\",\"model\":\"claude-sonnet-4-6\"}\n",
                "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Restored hello from Claude!\"}]}}\n",
                "{\"type\":\"result\",\"subtype\":\"success\",\"total_cost_usd\":20.5,\"session_id\":\"cl-restore-99\"}\n"
            ),
        )
        .unwrap();

        #[cfg(windows)]
        let script = {
            let path = dir.path().join("fake-claude-ok.cmd");
            std::fs::write(
                &path,
                format!("@echo off\r\ntype \"{}\"\r\n", ndjson_path.display()),
            )
            .unwrap();
            path
        };
        #[cfg(not(windows))]
        let script = {
            let escaped = ndjson_path.display().to_string().replace('\'', "'\\''");
            write_fake_cli(
                dir.path(),
                "fake-claude-ok.sh",
                &format!("#!/bin/sh\nIFS= read -r line\ncat '{escaped}'\n"),
            )
        };

        let adapter1 =
            ClaudeCliAdapter::with_binary(&script).with_journal_store(Arc::clone(&store));
        let mut session1 = adapter1
            .start(SessionSpec::new("tab-cli-restore-1", dir.path()))
            .await
            .unwrap();
        // B3: a new tab's conversation has a Momo-named id from the start, until Claude Code names its session.
        let pending = session1.resume_handle().cloned().expect("named at start");
        assert!(is_pending_native_id(&pending.native_id));
        let mut rx = session1.take_events().unwrap();

        let mut input = TurnInput::text("Remember this prompt");
        input.turn_gen = Some(7);
        adapter1.send_turn(&session1, input).await.unwrap();

        let mut tagged_turn_events = Vec::new();
        while let Some((gen_tag, ev)) =
            tokio::time::timeout(std::time::Duration::from_secs(15), rx.recv_tagged())
                .await
                .expect("turn must finish promptly")
        {
            if !matches!(ev, AgentEvent::SessionStateChanged { .. }) {
                tagged_turn_events.push((gen_tag, ev.clone()));
            }
            if matches!(ev, AgentEvent::TurnFinished { .. }) {
                break;
            }
        }
        assert!(!tagged_turn_events.is_empty());
        assert!(
            tagged_turn_events.iter().all(|(tag, _)| *tag == Some(7)),
            "every emitted turn event must carry captured turn_gen=Some(7): {tagged_turn_events:?}"
        );

        let handle = adapter1.hibernate(&mut session1).await.unwrap();
        assert_eq!(handle.native_id, "cl-restore-99");
        // The conversation moved to Claude Code's id and the Momo-named journal is gone with the turn's end.
        let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        assert!(
            !store
                .exists(&crate::agent::journal::cli_journal_id(
                    backend,
                    &pending.native_id
                ))
                .unwrap()
        );

        // Simulate a fresh adapter instance after app restart and resume the session.
        let adapter2 =
            ClaudeCliAdapter::with_binary(&script).with_journal_store(Arc::clone(&store));
        let mut resumed = adapter2
            .resume(handle, SessionSpec::new("tab-cli-restore-2", dir.path()))
            .await
            .unwrap();
        let messages = adapter2.session_messages(&resumed).await;
        assert_eq!(
            messages.len(),
            2,
            "restored CLI session must reload user + assistant history"
        );
        assert_eq!(messages[0]["role"], "user");
        assert_eq!(messages[0]["content"][0]["text"], "Remember this prompt");
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(
            messages[1]["content"][0]["text"],
            "Restored hello from Claude!"
        );

        // Each turn starts a fresh parser. Recover the prior session total from disk,
        // then carry the new counter into the next turn of this same adapter.
        let mut rx = resumed.take_events().unwrap();
        for (total, expected) in [(23.0, 2.5), (1.0, 1.0), (1.5, 0.5)] {
            let result = serde_json::json!({"type":"result","subtype":"success",
                "session_id":"cl-restore-99","total_cost_usd":total});
            std::fs::write(&ndjson_path, format!("{result}\n")).unwrap();
            adapter2
                .send_turn(&resumed, TurnInput::text("next"))
                .await
                .unwrap();
            let mut charges = Vec::new();
            loop {
                match tokio::time::timeout(std::time::Duration::from_secs(15), rx.recv_tagged())
                    .await
                    .unwrap()
                    .unwrap()
                    .1
                {
                    AgentEvent::Usage { usage } => charges.extend(usage.cost_usd),
                    AgentEvent::TurnFinished { reason, .. } => {
                        assert_eq!(reason, TurnFinishReason::Completed, "total {total}");
                        break;
                    }
                    AgentEvent::Error { message, .. } => panic!("{message}"),
                    _ => {}
                }
            }
            assert_eq!(charges, [expected]);
        }
        adapter2.hibernate(&mut resumed).await.unwrap();
        let journal = crate::agent::journal::cli_journal_id(backend, "cl-restore-99");
        assert_eq!(
            store.load(&journal).unwrap().total_usage.cost_usd,
            Some(24.5)
        );
    }

    /// A fake `claude` that reads its prompt and exits without a word: no session id ever comes.
    fn silent_claude(dir: &std::path::Path) -> PathBuf {
        #[cfg(windows)]
        {
            let path = dir.join("fake-claude-silent.cmd");
            std::fs::write(&path, "@echo off\r\nset /p line=\r\nexit /b 0\r\n").unwrap();
            path
        }
        #[cfg(not(windows))]
        {
            write_fake_cli(
                dir,
                "fake-claude-silent.sh",
                "#!/bin/sh\nIFS= read -r line\nexit 0\n",
            )
        }
    }

    /// Stop the old writer at the crash boundary. On the current-thread test runtime
    /// send_turn has persisted the prompt but its spawned reader has not run yet.
    /// Otherwise a normal EOF could finish the turn during the new adapter's disk read.
    async fn crash_before_session_id(adapter: &ClaudeCliAdapter, session: &AgentSession) {
        let runtime = lookup_session(&adapter.sessions, session).unwrap();
        let task = runtime.active_turn_task.relock().take().unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        runtime.close_input(Some(1)).await;
    }

    /// B3: a new tab's first message is on disk before Claude Code runs, under the Momo-named id the pool saved at
    /// start. Momo dies before Claude Code reports a session id: the restart reopens the message (the turn shown as
    /// interrupted) and sends nothing again.
    #[tokio::test]
    async fn a_new_tabs_first_message_survives_a_crash_before_claude_code_names_its_session() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path().join("journals")));
        let script = silent_claude(dir.path());
        let adapter = ClaudeCliAdapter::with_binary(&script).with_journal_store(Arc::clone(&store));
        let session = adapter
            .start(SessionSpec::new("tab-new-crash", dir.path()))
            .await
            .unwrap();
        // What the pool saves at start (no id injected by the test).
        let saved = session.resume_handle().cloned().expect("named at start");
        assert!(is_pending_native_id(&saved.native_id));
        let mut input = TurnInput::text("do not lose me");
        input.turn_gen = Some(1);
        adapter.send_turn(&session, input).await.unwrap();
        crash_before_session_id(&adapter, &session).await;

        // The restart: a fresh adapter reopens the saved handle while the first one never finished the turn.
        let restarted =
            ClaudeCliAdapter::with_binary(&script).with_journal_store(Arc::clone(&store));
        let reopened = restarted
            .resume(saved.clone(), SessionSpec::new("tab-new-crash", dir.path()))
            .await
            .unwrap();
        let messages = restarted.session_messages(&reopened).await;
        assert_eq!(messages.len(), 2, "{messages:?}");
        assert_eq!(messages[0]["content"][0]["text"], "do not lose me");
        assert_eq!(messages[1]["stopReason"], "error");
        assert_eq!(
            messages[1]["errorMessage"],
            crate::agent::journal::INTERRUPTED_TURN_NOTICE
        );
        assert_eq!(
            reopened.resume_handle().map(|h| h.native_id.as_str()),
            Some(saved.native_id.as_str())
        );
    }

    /// B3: after the crash above, the reopened tab's next message starts a new Claude Code session (no `--resume` of
    /// the Momo-named id Claude Code never heard of), and the conversation moves to the id Claude Code then reports.
    #[tokio::test]
    async fn a_follow_up_after_a_crash_before_the_session_was_named_starts_claude_code_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path().join("journals")));
        let silent = silent_claude(dir.path());
        let adapter = ClaudeCliAdapter::with_binary(&silent).with_journal_store(Arc::clone(&store));
        let session = adapter
            .start(SessionSpec::new("tab-follow-up", dir.path()))
            .await
            .unwrap();
        let saved = session.resume_handle().cloned().expect("named at start");
        let mut first = TurnInput::text("first, then a crash");
        first.turn_gen = Some(1);
        adapter.send_turn(&session, first).await.unwrap();
        crash_before_session_id(&adapter, &session).await;

        let argv_log = dir.path().join("claude-args.log");
        let ndjson = dir.path().join("named.ndjson");
        std::fs::write(
            &ndjson,
            concat!(
                "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"cl-named-after-crash\"}\n",
                "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"ok\"}]}}\n",
                "{\"type\":\"result\",\"subtype\":\"success\",\"session_id\":\"cl-named-after-crash\"}\n"
            ),
        )
        .unwrap();
        #[cfg(windows)]
        let logging = {
            let path = dir.path().join("fake-claude-logging.cmd");
            std::fs::write(
                &path,
                format!(
                    "@echo off\r\necho %*>>\"{}\"\r\ntype \"{}\"\r\n",
                    argv_log.display(),
                    ndjson.display()
                ),
            )
            .unwrap();
            path
        };
        #[cfg(not(windows))]
        let logging = {
            write_fake_cli(
                dir.path(),
                "fake-claude-logging.sh",
                &format!(
                    "#!/bin/sh\nprintf '%s\n' \"$*\" >> '{}'\nIFS= read -r line\ncat '{}'\n",
                    argv_log.display(),
                    ndjson.display()
                ),
            )
        };

        let restarted =
            ClaudeCliAdapter::with_binary(&logging).with_journal_store(Arc::clone(&store));
        let mut reopened = restarted
            .resume(saved.clone(), SessionSpec::new("tab-follow-up", dir.path()))
            .await
            .unwrap();
        let mut events = reopened.take_events().unwrap();
        let mut follow_up = TurnInput::text("and now?");
        follow_up.turn_gen = Some(2);
        restarted.send_turn(&reopened, follow_up).await.unwrap();
        loop {
            let ev = tokio::time::timeout(std::time::Duration::from_secs(15), events.recv())
                .await
                .expect("the follow-up ends")
                .expect("events");
            if matches!(ev, AgentEvent::TurnFinished { .. }) {
                break;
            }
        }

        let argv = std::fs::read_to_string(&argv_log).unwrap();
        assert_eq!(argv.lines().count(), 1, "{argv}");
        assert!(!argv.contains("--resume"), "{argv}");
        assert!(!argv.contains(&saved.native_id), "{argv}");
        let handle = restarted.hibernate(&mut reopened).await.unwrap();
        assert_eq!(handle.native_id, "cl-named-after-crash");
        let named = restarted.resume(handle, SessionSpec::new("tab-follow-up", dir.path()));
        let named = named.await.unwrap();
        let texts: Vec<String> = restarted
            .session_messages(&named)
            .await
            .iter()
            .filter(|m| m["role"] == "user")
            .map(|m| {
                m["content"][0]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect();
        assert_eq!(
            texts,
            ["first, then a crash", "and now?"],
            "the conversation moved whole"
        );
    }

    /// The compaction the person asked for is Claude Code's own command, alone in its message, and no part of the
    /// conversation: a reopened tab shows no message of it and what it left in the context.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_compaction_turn_sends_the_command_alone_and_leaves_no_message() {
        use crate::agent::turn_state::NOTHING_TO_COMPACT;

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path().join("journals")));
        let stdin_log = dir.path().join("stdin.log");
        let capture = dir.path().join("compact.ndjson");
        std::fs::write(&capture, include_str!("fixtures/claude/compact.ndjson")).unwrap();
        let bin = write_fake_cli(
            dir.path(),
            "fake-claude-compact.sh",
            &format!(
                "#!/bin/sh\nIFS= read -r line\nprintf '%s\n' \"$line\" >> '{}'\ncat '{}'\n",
                stdin_log.display(),
                capture.display()
            ),
        );
        let adapter = ClaudeCliAdapter::with_binary(&bin).with_journal_store(Arc::clone(&store));
        let compact = |turn_gen| {
            let mut input = TurnInput::text("");
            input.turn_gen = Some(turn_gen);
            input.compact = Some("keep the file names".into());
            input
        };
        let ended = async |events: &mut crate::agent::adapter::AgentEventStream| {
            let mut seen = Vec::new();
            loop {
                let (turn_gen, event) =
                    tokio::time::timeout(Duration::from_secs(15), events.recv_tagged())
                        .await
                        .expect("the turn ends")
                        .expect("events");
                let last = matches!(event, AgentEvent::TurnFinished { .. });
                seen.push((turn_gen, event));
                if last {
                    return seen;
                }
            }
        };

        // Nothing said yet: Claude Code is not even started.
        let (fresh, mut events) =
            start_session(&adapter, SessionSpec::new("tab-fresh", dir.path())).await;
        adapter.send_turn(&fresh, compact(1)).await.unwrap();
        let seen = ended(&mut events).await;
        assert!(seen.iter().any(|(turn_gen, event)| *turn_gen == Some(1)
            && matches!(event, AgentEvent::Error { code, .. } if code == NOTHING_TO_COMPACT)));
        assert!(!stdin_log.exists());

        let native = "d5d9a6be-18da-459d-9a46-a30ea7bf22be";
        let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let mut session = adapter
            .resume(
                ResumeHandle::new(backend, native),
                SessionSpec::new("tab-compact", dir.path()),
            )
            .await
            .unwrap();
        let mut events = session.take_events().unwrap();
        adapter.send_turn(&session, compact(2)).await.unwrap();
        ended(&mut events).await;
        let sent: Value =
            serde_json::from_str(std::fs::read_to_string(&stdin_log).unwrap().trim()).unwrap();
        assert_eq!(
            sent["message"]["content"][0]["text"],
            "/compact keep the file names"
        );
        assert!(adapter.session_messages(&session).await.is_empty());
        let snapshot = store
            .load(&crate::agent::journal::cli_journal_id(backend, native))
            .unwrap();
        assert!(snapshot.open_turn.is_none());
        let reading = snapshot.context_reading().unwrap();
        assert_eq!((reading.tokens, reading.estimated), (Some(2_973), true));
        assert!(reading.compacted_at_ms.is_some());
        adapter.stop(&mut session).await.unwrap();
    }

    /// B4: a turn whose Claude Code process never started ends there as failed, on disk: a restart shows the message
    /// and why, and never revives it as a turn that was running.
    #[tokio::test]
    async fn a_turn_whose_claude_code_never_spawned_is_closed_as_failed_and_not_revived() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path().join("journals")));
        let missing = dir.path().join("no-such-claude-binary");
        let adapter =
            ClaudeCliAdapter::with_binary(&missing).with_journal_store(Arc::clone(&store));
        let session = adapter
            .start(SessionSpec::new("tab-spawn-fail", dir.path()))
            .await
            .unwrap();
        let saved = session.resume_handle().cloned().expect("named at start");
        let mut input = TurnInput::text("never ran");
        input.turn_gen = Some(1);
        let err = adapter
            .send_turn(&session, input)
            .await
            .expect_err("the binary does not exist");

        let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let jid = crate::agent::journal::cli_journal_id(backend, &saved.native_id);
        let snapshot = store.load(&jid).unwrap();
        assert!(snapshot.open_turn.is_none(), "no turn is left open on disk");
        assert_eq!(
            snapshot.last_turn_outcome,
            Some(TurnCheckpointOutcome::Error)
        );
        let restarted = ClaudeCliAdapter::with_binary(&missing).with_journal_store(store);
        let reopened = restarted
            .resume(saved, SessionSpec::new("tab-spawn-fail", dir.path()))
            .await
            .unwrap();
        let messages = restarted.session_messages(&reopened).await;
        assert_eq!(messages.len(), 2, "{messages:?}");
        assert_eq!(messages[0]["content"][0]["text"], "never ran");
        let why = messages[1]["errorMessage"].as_str().unwrap();
        assert!(why.contains("could not start"), "{why}");
        assert!(why.contains(&err.to_string()), "{why}");
        assert_ne!(why, crate::agent::journal::INTERRUPTED_TURN_NOTICE);
    }

    #[tokio::test]
    async fn hibernate_fails_and_preserves_live_session_when_cli_journal_write_fails() {
        let dir = tempfile::tempdir().unwrap();
        let blocking_file = dir.path().join("blocked-journal-root");
        let bad_store = Arc::new(JournalStore::new(&blocking_file));

        let adapter =
            ClaudeCliAdapter::with_binary("/usr/local/bin/claude").with_journal_store(bad_store);
        let handle = ResumeHandle::new(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            "cl-fail-checkpoint",
        );
        let mut spec = SessionSpec::new("tab-cli-checkpoint-fail", dir.path());
        spec.resume = Some(handle.clone());
        // A known-bad root must block resume before the adapter registers a
        // session. Separately exercise a store that fails only after startup.
        std::fs::write(&blocking_file, b"not a directory").unwrap();
        assert!(matches!(
            adapter.start(spec.clone()).await,
            Err(AgentError::InvalidSpec { .. })
        ));
        std::fs::remove_file(&blocking_file).unwrap();
        let mut session = adapter.start(spec).await.unwrap();
        std::fs::write(&blocking_file, b"not a directory").unwrap();

        let err = adapter
            .hibernate(&mut session)
            .await
            .expect_err("hibernate must fail when CLI journal checkpoint write fails");
        assert!(
            matches!(err, AgentError::Transport { .. }),
            "expected Transport IO error from journal failure, got: {err:?}"
        );
        // Live session must remain intact and registered (never falsely marked Hibernated).
        assert_ne!(session.state(), SessionLifecycleState::Hibernated);
        assert!(
            lookup_session(&adapter.sessions, &session).is_ok(),
            "live runtime must stay registered after failed hibernate checkpoint"
        );
    }

    #[tokio::test]
    async fn pump_records_resume_handle_before_turn_finished_even_before_stdout_eof() {
        let (mut writer, reader) = tokio::io::duplex(4096);
        let (tx, mut rx) = mpsc::channel(16);
        let runtime = Arc::new(ClaudeSessionRuntime {
            spec: SessionSpec::new("tab-before-eof", "/repo"),
            binary: PathBuf::from("/usr/local/bin/claude"),
            cli_version: None,
            _cli_hold: None,
            is_windows: false,
            event_tx: tx.clone(),
            journal: CliJournal::new(
                None,
                crate::agent::journal::CliTranscriptJournal::new(
                    BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
                    PathBuf::from("/repo"),
                    None,
                    None,
                    None,
                ),
            ),
            active_cancel: TurnCancelSlot::new(),
            active_input: Mutex::new(None),
            active_turn_task: StdMutex::new(None),
            approval_mode: StdMutex::new(ApprovalMode::Ask),
            pending_handoff_history: StdMutex::new(Vec::new()),
            stream_idle_timeout: DEFAULT_STREAM_IDLE_TIMEOUT,
            tool_idle_timeout: DEFAULT_TOOL_IDLE_TIMEOUT,
            background_idle_timeout: DEFAULT_BACKGROUND_IDLE_TIMEOUT,
            post_eof_exit_grace: DEFAULT_POST_EOF_EXIT_GRACE,
            liveness: crate::agent::LivenessClock::default(),
            launching: std::sync::atomic::AtomicBool::new(false),
            fixed_tokens: Default::default(),
        });

        let runtime_bg = Arc::clone(&runtime);
        let pump_task = tokio::spawn(async move {
            let mut parser = ClaudeStreamParser::new();
            let mut guard = TurnEndGuard {
                tx,
                my_gen: Some(3),
                turn_id: None,
                armed: true,
            };
            let end = pump_claude_stream_inner(
                BufReader::new(reader),
                &mut parser,
                &mut guard,
                &runtime_bg,
            )
            .await
            .unwrap();
            assert!(!guard.armed);
            end
        });

        writer
            .write_all(
                concat!(
                    "{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"cl-before-eof-1\",\"model\":\"claude-sonnet-4-6\"}\n",
                    "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"hi\"}]}}\n",
                    "{\"type\":\"result\",\"subtype\":\"success\",\"session_id\":\"cl-before-eof-1\"}\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        writer.flush().await.unwrap();

        // Keep `writer` open (NO stdout EOF yet!): wait until `TurnFinished` arrives.
        while let Some((tag, ev)) =
            tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
                .await
                .expect("TurnFinished must arrive before EOF")
        {
            assert_eq!(tag, Some(3));
            if matches!(ev, AgentEvent::TurnFinished { .. }) {
                break;
            }
        }

        // `runtime.journal.current_resume_handle()` MUST already be populated BEFORE stdout EOF so an
        // immediate `hibernate()` right after `TurnFinished` never fails on Linux/macOS.
        assert_eq!(
            runtime.journal.current_resume_handle(),
            Some(ResumeHandle::new(
                BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
                "cl-before-eof-1",
            ))
        );

        drop(writer);
        let end = pump_task.await.unwrap();
        assert_eq!(
            end.handle,
            Some(ResumeHandle::new(
                BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
                "cl-before-eof-1",
            ))
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn set_approval_mode_updates_permission_flag_on_next_turn() {
        let dir = tempfile::tempdir().unwrap();
        let argv_log = dir.path().join("claude-args.log");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\nIFS= read -r line\necho '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"cl-perm-1\"}}'\necho '{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"ok\"}}]}}}}'\necho '{{\"type\":\"result\",\"subtype\":\"success\",\"session_id\":\"cl-perm-1\"}}'\ncase \"$*\" in *bypass*) exec sleep 30 ;; esac\n",
            argv_log.display()
        );
        let bin = write_fake_cli(dir.path(), "claude", &script);

        let adapter = ClaudeCliAdapter::with_binary(bin);
        downgrade_after_result(
            &adapter,
            SessionSpec::new("tab-claude-perm", dir.path()),
            ApprovalMode::Ask,
        )
        .await;

        let logged = std::fs::read_to_string(&argv_log).unwrap();
        let lines: Vec<&str> = logged.lines().collect();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines[0].contains("--permission-mode bypassPermissions"),
            "{lines:?}"
        );
        assert!(lines[1].contains("--permission-mode default"), "{lines:?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn downgrading_mid_turn_terminates_active_claude_child() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("claude.pid");
        let script = format!(
            "#!/bin/sh\necho $$ > \"{}\"\nsleep 30\n",
            pid_file.display()
        );
        let bin = write_fake_cli(dir.path(), "claude", &script);

        let adapter = ClaudeCliAdapter::with_binary(bin);
        let mut spec = SessionSpec::new("tab-claude-midturn", dir.path());
        spec.approval_mode = ApprovalMode::FullAccess;
        let (mut session, _events) = start_session(&adapter, spec).await;

        send_text(&adapter, &session, "long turn").await;
        for _ in 0..50 {
            if pid_file.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let child_pid: u32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();

        // #4: Downgrading FullAccess -> Ask mid-turn terminates the broader-permission child
        // before `set_approval_mode` returns `Ok(())`.
        adapter
            .set_approval_mode(&session, ApprovalMode::Ask)
            .await
            .unwrap();
        assert!(
            !crate::sys::alive(child_pid),
            "mid-turn Claude child {child_pid} must be terminated on downgrade"
        );
        adapter.stop(&mut session).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn premature_eof_without_result_emits_disconnect_error_and_turn_finished() {
        let dir = tempfile::tempdir().unwrap();
        // Emits init + partial text, then exits 0 WITHOUT a terminal `result` frame.
        let bin = write_fake_cli(
            dir.path(),
            "fake-claude-drop.sh",
            concat!(
                "#!/bin/sh\n",
                "cat >/dev/null\n",
                "echo '{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"cl-drop-1\"}'\n",
                "echo '{\"type\":\"stream_event\",\"event\":{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}}'\n",
                "exit 0\n"
            ),
        );

        let adapter = ClaudeCliAdapter::with_binary(bin);
        let (mut session, mut rx) =
            start_session(&adapter, SessionSpec::new("tab-claude-drop", dir.path())).await;
        send_text(&adapter, &session, "hello").await;

        let mut saw_disconnect = false;
        let mut finish_reason = None;
        while let Some(ev) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("turn must finish instead of hanging on premature EOF")
        {
            if let AgentEvent::Error {
                code, retryable, ..
            } = &ev
                && code == "stream_disconnected"
            {
                saw_disconnect = *retryable;
            }
            if let AgentEvent::TurnFinished { reason, .. } = ev {
                finish_reason = Some(reason);
                break;
            }
        }
        assert!(
            saw_disconnect,
            "expected retryable stream_disconnected error"
        );
        assert_eq!(finish_reason, Some(TurnFinishReason::Error));
        adapter.stop(&mut session).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stalled_claude_stream_times_out_kills_child_and_finishes_turn() {
        let dir = tempfile::tempdir().unwrap();
        const LANE: &str = "tab-claude-stall";
        let bin = write_fake_cli(
            dir.path(),
            "fake-claude-stall.sh",
            "#!/bin/sh\nexec sleep 30\n",
        );

        let adapter = ClaudeCliAdapter::with_binary(bin).with_stream_timeouts(
            Duration::from_millis(200),
            Duration::from_millis(500),
            Duration::from_millis(200),
        );
        let (mut session, mut rx) =
            start_session(&adapter, SessionSpec::new(LANE, dir.path())).await;
        send_text(&adapter, &session, "hello").await;

        // The timeout may fire before the script can write a PID file.
        // send_turn has already registered the spawned child on this lane.
        let [pid]: [u32; 1] = crate::procs::live_cli::of_lane(LANE).try_into().unwrap();
        assert!(crate::sys::alive(pid));
        let mut saw_timeout = false;
        let mut finish_reason = None;
        while let Some(ev) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("stalled stream must time out instead of hanging")
        {
            if let AgentEvent::Error {
                code, retryable, ..
            } = &ev
                && code == "stream_timeout"
            {
                saw_timeout = *retryable;
            }
            if let AgentEvent::TurnFinished { reason, .. } = ev {
                finish_reason = Some(reason);
                break;
            }
        }
        assert!(saw_timeout, "expected retryable stream_timeout error");
        assert_eq!(finish_reason, Some(TurnFinishReason::Error));

        // Confirm the stalled child process was actually terminated.
        assert!(
            !crate::sys::alive(pid),
            "stalled claude child {pid} must be terminated"
        );
        adapter.stop(&mut session).await.unwrap();
    }

    /// Claude Code replies again after its `result` once a background task ends (the captured stream, split at that
    /// result by a pause): the tab's turn ends once, after that reply, and the reply is part of the turn.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_reply_after_a_background_task_is_one_turn_that_ends_with_its_last_result() {
        let capture = include_str!("fixtures/claude/background_task.ndjson");
        let lines: Vec<&str> = capture.lines().collect();
        let first_result = lines
            .iter()
            .position(|line| line.contains(r#""type":"result""#))
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let before = dir.path().join("before.ndjson");
        let after = dir.path().join("after.ndjson");
        std::fs::write(&before, lines[..=first_result].join("\n") + "\n").unwrap();
        std::fs::write(&after, lines[first_result + 1..].join("\n") + "\n").unwrap();
        let bin = write_fake_cli(
            dir.path(),
            "fake-claude-background.sh",
            &format!(
                "#!/bin/sh\nIFS= read -r line\ncat \"{}\"\nsleep 0.3\ncat \"{}\"\n",
                before.display(),
                after.display()
            ),
        );

        let adapter = ClaudeCliAdapter::with_binary(bin);
        let (mut session, mut rx) = start_session(
            &adapter,
            SessionSpec::new("tab-claude-background", dir.path()),
        )
        .await;
        let mut input = TurnInput::text("start it in the background");
        input.turn_gen = Some(1);
        adapter.send_turn(&session, input).await.unwrap();
        let mut text = String::new();
        let mut finishes = Vec::new();
        while let Some(ev) = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("the turn ends")
        {
            match ev {
                AgentEvent::TextDelta { text: delta, .. } => text.push_str(&delta),
                AgentEvent::TurnFinished { reason, .. } => {
                    finishes.push(reason);
                    // Anything after it would be a second end.
                    if let Ok(Some(late)) =
                        tokio::time::timeout(Duration::from_millis(300), rx.recv()).await
                    {
                        assert!(
                            !matches!(late, AgentEvent::TurnFinished { .. }),
                            "one end per turn"
                        );
                    }
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(finishes, vec![TurnFinishReason::Completed]);
        assert!(text.contains("started"), "{text}");
        assert!(text.contains("background probe finished"), "{text}");
        adapter.stop(&mut session).await.unwrap();
    }

    /// Runs a fake `claude` printing `script` (shell lines after it read its prompt) with a 400 ms tool and background
    /// bound, and collects its turn: the text, the warnings, the end, whether the lane read it as working meanwhile.
    #[cfg(unix)]
    async fn run_fake_claude_turn(tab: &str, script: &str) -> FakeTurn {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("claude.pid");
        let bin = write_fake_cli(
            dir.path(),
            "fake-claude.sh",
            &format!(
                "#!/bin/sh\nIFS= read -r line\necho $$ > \"{}\"\n{script}\n",
                pid_file.display()
            ),
        );
        // Background tasks share the tool bound here (`with_stream_timeouts`): shorter than the stream's, so only the
        // wait after the reply can time out.
        let adapter = ClaudeCliAdapter::with_binary(bin).with_stream_timeouts(
            Duration::from_secs(5),
            Duration::from_millis(400),
            Duration::from_millis(200),
        );
        let (mut session, mut rx) =
            start_session(&adapter, SessionSpec::new(tab, dir.path())).await;
        let mut input = TurnInput::text("hello");
        input.turn_gen = Some(1);
        adapter.send_turn(&session, input).await.unwrap();
        let mut turn = FakeTurn::default();
        while let Some(ev) = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("the turn ends")
        {
            if let Some(now) = adapter.turn_liveness(tab) {
                turn.working |= now.working && now.alive;
            }
            match ev {
                AgentEvent::TextDelta { text, .. } => turn.text.push_str(&text),
                AgentEvent::Error { code, .. } => turn.errors.push(code),
                AgentEvent::TurnFinished { reason, .. } => {
                    turn.finishes.push(reason);
                    if let Ok(Some(AgentEvent::TurnFinished { reason, .. })) =
                        tokio::time::timeout(Duration::from_millis(300), rx.recv()).await
                    {
                        turn.finishes.push(reason);
                    }
                    break;
                }
                _ => {}
            }
        }
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        turn.process_left = crate::sys::alive(pid.trim().parse().unwrap());
        turn.task_alive = adapter.turn_liveness(tab).is_some_and(|now| now.alive);
        adapter.stop(&mut session).await.unwrap();
        turn
    }

    #[cfg(unix)]
    #[derive(Default)]
    struct FakeTurn {
        text: String,
        errors: Vec<String>,
        finishes: Vec<TurnFinishReason>,
        working: bool,
        process_left: bool,
        task_alive: bool,
    }

    /// #232: a worker's `run_in_background` release check was killed (`[killed]`) exactly 30 min after its reply,
    /// because the reader ended Claude Code's process once the wait for a background task outlasted its bound. While
    /// Claude Code still reports the task running, silence is no end: the process (and with it the task) is kept until
    /// Claude Code says the task ended and replies, here several bounds later.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_background_task_claude_code_still_reports_running_is_never_ended_by_silence() {
        let turn = run_fake_claude_turn(
            "tab-claude-bg-long",
            "echo '{\"type\":\"system\",\"subtype\":\"task_started\",\"task_id\":\"bg1\",\"is_backgrounded\":true}'\n\
             echo '{\"type\":\"assistant\",\"message\":{\"id\":\"m1\",\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"started \"}]}}'\n\
             echo '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"session_id\":\"s-bg\"}'\n\
             sleep 1.5\n\
             echo '{\"type\":\"system\",\"subtype\":\"task_notification\",\"task_id\":\"bg1\",\"status\":\"completed\"}'\n\
             echo '{\"type\":\"system\",\"subtype\":\"background_tasks_changed\",\"tasks\":[]}'\n\
             echo '{\"type\":\"assistant\",\"message\":{\"id\":\"m2\",\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"check passed\"}]}}'\n\
             echo '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"session_id\":\"s-bg\"}'",
        )
        .await;
        assert!(
            !turn
                .errors
                .iter()
                .any(|code| code == BACKGROUND_WAIT_WARNING),
            "{:?}",
            turn.errors
        );
        assert!(!turn.errors.iter().any(|code| code == "stream_timeout"));
        assert_eq!(turn.finishes, vec![TurnFinishReason::Completed]);
        assert!(turn.text.contains("check passed"), "{}", turn.text);
        assert!(turn.working, "the lane's watchdog reads the wait as work");
        assert!(!turn.process_left);
    }

    /// #391: an interactive `momo_ui` card holds its MCP call open until the person answers. That wait outlasts the
    /// tool bound here, yet it is the person's, not a stalled stream: the turn waits for the card's result and goes on.
    /// Claude Code is given an hour for one MCP call (`MCP_TOOL_TIMEOUT`) when nothing set its own.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_a2ui_card_waiting_on_the_person_is_never_ended_by_the_tool_bound() {
        let turn = run_fake_claude_turn(
            "tab-claude-a2ui-wait",
            "echo '{\"type\":\"assistant\",\"message\":{\"id\":\"m1\",\"role\":\"assistant\",\"content\":[{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"mcp__momo__momo_ui\",\"input\":{}}]}}'\n\
             sleep 1.5\n\
             echo '{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"t1\",\"content\":\"pressed\"}]}}'\n\
             echo \"{\\\"type\\\":\\\"assistant\\\",\\\"message\\\":{\\\"id\\\":\\\"m2\\\",\\\"role\\\":\\\"assistant\\\",\\\"content\\\":[{\\\"type\\\":\\\"text\\\",\\\"text\\\":\\\"answered mcp=$MCP_TOOL_TIMEOUT\\\"}]}}\"\n\
             echo '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"session_id\":\"s-a2ui\"}'",
        )
        .await;
        assert!(
            !turn.errors.iter().any(|code| code == "stream_timeout"),
            "{:?}",
            turn.errors
        );
        assert_eq!(turn.finishes, vec![TurnFinishReason::Completed]);
        assert!(turn.text.contains("answered"), "{}", turn.text);
        if std::env::var_os(MCP_TOOL_TIMEOUT_ENV).is_none() {
            assert!(turn.text.contains("mcp=3600000"), "{}", turn.text);
        }
    }

    #[test]
    fn mcp_tool_timeout_defaults_to_an_hour_unless_the_person_set_one() {
        let mut env = std::collections::BTreeMap::new();
        with_mcp_tool_timeout(&mut env, None);
        assert_eq!(
            env.get(MCP_TOOL_TIMEOUT_ENV).map(String::as_str),
            Some("3600000")
        );
        let mut own = std::collections::BTreeMap::from([(
            MCP_TOOL_TIMEOUT_ENV.to_owned(),
            "120000".to_owned(),
        )]);
        with_mcp_tool_timeout(&mut own, None);
        assert_eq!(
            own.get(MCP_TOOL_TIMEOUT_ENV).map(String::as_str),
            Some("120000")
        );
        let mut inherited = std::collections::BTreeMap::new();
        with_mcp_tool_timeout(&mut inherited, Some(std::ffi::OsStr::new("90000")));
        assert!(!inherited.contains_key(MCP_TOOL_TIMEOUT_ENV));
    }

    /// The bound still ends a turn that waits on nothing Claude Code reports: its background task ended but no reply
    /// came. The turn ends as its reply's `result` said, with a warning, and the silent process is ended.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_turn_whose_background_task_ended_without_a_reply_ends_with_a_warning() {
        let turn = run_fake_claude_turn(
            "tab-claude-bg-silent",
            "echo '{\"type\":\"system\",\"subtype\":\"task_started\",\"task_id\":\"bg1\",\"is_backgrounded\":true}'\n\
             echo '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"session_id\":\"s-bg\"}'\n\
             echo '{\"type\":\"system\",\"subtype\":\"task_notification\",\"task_id\":\"bg1\",\"status\":\"completed\"}'\n\
             exec sleep 30",
        )
        .await;
        assert!(
            turn.errors
                .iter()
                .any(|code| code == BACKGROUND_WAIT_WARNING),
            "{:?}",
            turn.errors
        );
        assert_eq!(turn.finishes, vec![TurnFinishReason::Completed]);
        assert!(turn.working);
        assert!(!turn.process_left, "the waiting claude process is ended");
        assert!(!turn.task_alive, "the turn task ended");
    }

    /// Claude Code waits for its `ScheduleWakeup` silently in the same process (the captured stream, split at the
    /// reply's `result` by a pause longer than the background bound): the turn is held, not ended or timed out, until
    /// the wake-up's prompt is answered.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_scheduled_wakeup_keeps_claude_code_and_its_turn_until_the_wakeup_is_answered() {
        let capture = include_str!("fixtures/claude/schedule_wakeup.ndjson");
        let dir = tempfile::tempdir().unwrap();
        let lines: Vec<&str> = capture.lines().collect();
        let first_result = lines
            .iter()
            .position(|line| line.contains(r#""type":"result""#))
            .unwrap();
        let before = dir.path().join("before.ndjson");
        let after = dir.path().join("after.ndjson");
        std::fs::write(&before, lines[..=first_result].join("\n") + "\n").unwrap();
        std::fs::write(&after, lines[first_result + 1..].join("\n") + "\n").unwrap();
        let turn = run_fake_claude_turn(
            "tab-claude-wakeup",
            &format!(
                "cat \"{}\"\nsleep 1.5\ncat \"{}\"",
                before.display(),
                after.display()
            ),
        )
        .await;
        assert!(turn.errors.is_empty(), "{:?}", turn.errors);
        assert_eq!(turn.finishes, vec![TurnFinishReason::Completed]);
        assert!(turn.text.contains("scheduled"), "{}", turn.text);
        assert!(turn.text.contains("WOKE"), "{}", turn.text);
        assert!(turn.working, "the lane's watchdog reads the wait as work");
    }
}
