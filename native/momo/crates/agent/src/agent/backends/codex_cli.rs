//! Concrete [`AgentAdapter`] for Codex CLI (`codex exec --json`, `codex exec resume --json`, and
//! `codex app-server` JSON-RPC 2.0).
//!
//! Spawns the user's installed `codex` CLI directly over `tokio::process` pipes, feeds stdout
//! JSONL lines through [`CodexStreamParser`], persists `thread_id` across turns and hibernation,
//! and cleanly cancels active processes on `interrupt`, `hibernate`, or `stop`.
//!
//! Interactive tabs run on `codex app-server` so they can accept `turn/steer`. Ask also requires
//! that transport for Momo's approval card ([`AgentAdapter::respond_approval`]). One-shot and
//! scoped tasks keep their per-turn `codex exec` limits.
//! Every turn and every resume states its mode, so a resumed thread never
//! keeps the policy of the mode it ran in before. Verified against Codex CLI
//! [`CODEX_VERIFIED_VERSIONS`].

use crate::relock::Relock;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use super::codex_shared::{
    CodexAppServerIo, CodexLeaseEvent, CodexServerKey, CodexServerLease, CodexSharedServerPool,
};
use super::detect::{
    CliBinary, CliCommandSpec, DiscoveryEnv, TurnCancelSlot, build_tokio_command, finish_cli_child,
    format_nonzero_exit, resolve_effective_cli_env, run_version_probe, spawn_bounded_stderr,
    spawn_cli_child,
};
use super::{CliJournal, Sessions, lookup_session};
use crate::agent::adapter::{AgentAdapter, AgentSession, BoxFuture};
use crate::agent::journal::{CliTranscriptJournal, JournalStore, TurnCheckpointOutcome};
use crate::agent::parsers::codex_stream::{
    CodexServerRequest, CodexStreamParser, codex_error_fields, codex_request_key,
    fieldless_mcp_form, is_compaction_item,
};
use crate::agent::types::{
    AgentCapabilities, AgentError, AgentEvent, ApprovalDecision, ApprovalMode, BackendId,
    InstalledBackend, ProviderCliKind, ResumeHandle, SessionLifecycleState, SessionSpec,
    TurnFinishReason, TurnInput,
};

const EVENT_CHANNEL_CAPACITY: usize = 256;

/// The Codex CLI versions whose argument parser and `app-server` protocol this adapter was run
/// against (the npm CLI and the CLI bundled with the ChatGPT app on macOS).
pub const CODEX_VERIFIED_VERSIONS: &str = "0.171.0-alpha.13.2 and 0.172.0";

/// How long `codex app-server` may take to answer `initialize` and `thread/start` /
/// `thread/resume` before the tab reports a failed start.
pub(super) const APP_SERVER_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);

/// A steer holds the session lock (including Stop). Bound both the wait for a just-started
/// turn's id and the RPC itself within the composer's request deadline.
pub(super) const STEER_TIMEOUT: Duration = Duration::from_secs(3);

/// How long `codex --version` may take when a session starts.
const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Transport strategy used by [`CodexCliAdapter`] for the modes that do not ask a person.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexTransportMode {
    /// Per-turn non-interactive `codex exec --json` / `codex exec resume --json`.
    #[default]
    ExecJson,
    /// Persistent `codex app-server` JSON-RPC 2.0 session over NDJSON stdio.
    AppServer,
}

/// The `codex exec` flags of one approval mode: `parent` goes right after `exec` (before
/// `resume`, the only place `exec resume` accepts `--sandbox`), `child` after `--json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodexExecPolicy {
    pub parent: &'static [&'static str],
    pub child: &'static [&'static str],
}

/// The `workspace-write` limits Momo states for every mode that writes inside the workspace: the
/// project folder only, no `$TMPDIR`, no `/tmp`, no network (Codex's own defaults write to both
/// temp folders). The same keys go to `exec` as `-c` flags and to `app-server` as `config`.
pub const WORKSPACE_LIMITS: [(&str, bool); 3] = [
    ("exclude_tmpdir_env_var", true),
    ("exclude_slash_tmp", true),
    ("network_access", false),
];

/// Maps a Momo [`ApprovalMode`] onto `codex exec` flags, or `None` for
/// [`ApprovalMode::Ask`]: noninteractive exec cannot handle approval prompts. Codex
/// 0.177.3 defaults to on-request and rejects them, so set never explicitly. Ask
/// runs on `codex app-server` ([`codex_thread_policy`]).
///
/// - AutoApprove: `--sandbox workspace-write` with [`WORKSPACE_LIMITS`]: commands and edits run
///   inside the project folder without asking; writes anywhere else (the temp folders too) and
///   network are refused, never escalated.
/// - ReadOnly: `--sandbox read-only`: reads only; writes and escalations are refused.
/// - FullAccess: `--dangerously-bypass-approvals-and-sandbox`: no sandbox and no prompts. Codex
///   refuses a forced delete here, because `exec` has no way to ask ([`codex_thread_policy`] asks).
pub const fn codex_exec_policy_args(mode: ApprovalMode) -> Option<CodexExecPolicy> {
    match mode {
        ApprovalMode::Ask => None,
        ApprovalMode::AutoApprove => Some(CodexExecPolicy {
            parent: &[
                "--sandbox",
                "workspace-write",
                "-c",
                r#"approval_policy="never""#,
                "-c",
                "sandbox_workspace_write.exclude_tmpdir_env_var=true",
                "-c",
                "sandbox_workspace_write.exclude_slash_tmp=true",
                "-c",
                "sandbox_workspace_write.network_access=false",
            ],
            child: &[],
        }),
        ApprovalMode::ReadOnly => Some(CodexExecPolicy {
            parent: &["--sandbox", "read-only", "-c", r#"approval_policy="never""#],
            child: &[],
        }),
        ApprovalMode::FullAccess => Some(CodexExecPolicy {
            parent: &[],
            child: &["--dangerously-bypass-approvals-and-sandbox"],
        }),
    }
}

/// A bot's write access ends at its cwd, including after an approval-mode change.
fn coordinator_mode(spec: &SessionSpec, mode: ApprovalMode) -> ApprovalMode {
    if spec.bot_coordinator && mode == ApprovalMode::FullAccess {
        ApprovalMode::AutoApprove
    } else {
        mode
    }
}

/// The thread policy `codex app-server` is given on `thread/start` and `thread/resume`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodexThreadPolicy {
    /// `approvalPolicy` (`AskForApproval`).
    pub approval_policy: &'static str,
    /// `approvalsReviewer`: always the person, never Codex's own reviewer.
    pub approvals_reviewer: &'static str,
    /// `sandbox` (`SandboxMode`).
    pub sandbox: &'static str,
}

/// Maps a Momo [`ApprovalMode`] onto the `codex app-server` thread policy. Ask is `untrusted`
/// with the person as reviewer inside `workspace-write` with [`WORKSPACE_LIMITS`]: Codex 0.172.0
/// then asks before every shell command (even `ls`), every patch and every escalation, and runs
/// it only after the person approves (measured with the real CLI; `on-request` asks only for
/// what leaves the sandbox and runs workspace writes without a card).
///
/// FullAccess is `on-request` without a sandbox (the owner's decision, #982): commands run at
/// once except for Codex approvals (see #1272 in `accept_command_once`). Those cover its own
/// dangerous list (`rm -rf`, `Remove-Item -Force`, `rd /s /q`, on Windows also opening a URL with
/// `Start-Process`) and what the person's Codex `prompt` rules name. Under `never` Codex refuses
/// them outright ("blocked by policy"). `on-request` also asks about MCP calls, which
/// [`full_access_mcp_accept`] settles.
pub const fn codex_thread_policy(mode: ApprovalMode) -> CodexThreadPolicy {
    let (approval_policy, sandbox) = match mode {
        ApprovalMode::Ask => ("untrusted", "workspace-write"),
        ApprovalMode::AutoApprove => ("never", "workspace-write"),
        ApprovalMode::ReadOnly => ("never", "read-only"),
        ApprovalMode::FullAccess => ("on-request", "danger-full-access"),
    };
    CodexThreadPolicy {
        approval_policy,
        approvals_reviewer: "user",
        sandbox,
    }
}

/// How a sandbox Codex reports (`SandboxPolicy`) compares with the one Momo asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxFit {
    /// The mode as asked: for `workspace-write`, no extra writable roots, no network and both
    /// temp folders excluded; for `read-only`, no network.
    Exact,
    /// Reaches less far (Codex 0.172.0 on Windows without its Windows sandbox set up runs
    /// `workspace-write` as `readOnly`). Carries the sandbox Codex reported.
    Narrower(String),
    /// Reaches further than the mode allows. Carries the sandbox Codex reported.
    Wider(String),
}

/// Compares the whole `sandbox` of a `thread/start` / `thread/resume` result with `asked`
/// (`SandboxMode`): its type, writable roots, network and temp-folder exclusions.
pub fn sandbox_fit(result: &Value, asked: &str) -> SandboxFit {
    sandbox_fit_with_root(result, asked, None)
}

fn sandbox_fit_with_root(result: &Value, asked: &str, scratch: Option<&str>) -> SandboxFit {
    let sandbox = &result["sandbox"];
    let reported = sandbox.to_string();
    let no_network = sandbox["networkAccess"] == Value::Bool(false);
    match (asked, sandbox["type"].as_str().unwrap_or("unknown")) {
        ("read-only", "readOnly") if no_network => SandboxFit::Exact,
        ("workspace-write", "workspaceWrite")
            if no_network
                && sandbox["writableRoots"]
                    .as_array()
                    .is_some_and(|roots| match scratch {
                        Some(path) => roots.len() == 1 && roots[0].as_str() == Some(path),
                        None => roots.is_empty(),
                    })
                && sandbox["excludeTmpdirEnvVar"] == Value::Bool(true)
                && sandbox["excludeSlashTmp"] == Value::Bool(true) =>
        {
            SandboxFit::Exact
        }
        ("workspace-write", "readOnly") if no_network => SandboxFit::Narrower(reported),
        ("danger-full-access", "dangerFullAccess") => SandboxFit::Exact,
        ("danger-full-access", _) => SandboxFit::Narrower(reported),
        _ => SandboxFit::Wider(reported),
    }
}

/// Checks a `thread/start` / `thread/resume` result: the policy and reviewer are the ones asked
/// for and the sandbox reaches no further than the mode ([`sandbox_fit`]). Returns the thread id
/// and the fit; a wider sandbox is an error.
pub fn verify_thread_policy(
    result: &Value,
    policy: CodexThreadPolicy,
) -> Result<(String, SandboxFit), AgentError> {
    verify_thread_with_root(result, policy, None)
}

fn verify_thread_with_root(
    result: &Value,
    policy: CodexThreadPolicy,
    scratch: Option<&str>,
) -> Result<(String, SandboxFit), AgentError> {
    let thread_id = result["thread"]["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| AgentError::Protocol {
            message: "codex app-server answered without a thread id".to_owned(),
        })?;
    let got_policy = &result["approvalPolicy"];
    let got_reviewer = &result["approvalsReviewer"];
    let fit = sandbox_fit_with_root(result, policy.sandbox, scratch);
    if got_policy.as_str() != Some(policy.approval_policy)
        || got_reviewer.as_str() != Some(policy.approvals_reviewer)
        || matches!(fit, SandboxFit::Wider(_))
    {
        return Err(AgentError::Protocol {
            message: format!(
                "Codex did not apply the requested policy (asked approval {} / reviewer {} / sandbox {} limited to the project folder, got {got_policy} / {got_reviewer} / {}); Momo will not run this tab with a different policy",
                policy.approval_policy,
                policy.approvals_reviewer,
                policy.sandbox,
                result["sandbox"]
            ),
        });
    }
    Ok((thread_id.to_owned(), fit))
}

/// Builds the `codex exec --json` (or `codex exec resume --json <id>`) command spec for one turn
/// of a mode that does not ask ([`codex_exec_policy_args`]).
///
/// Always appends `-` so the prompt is delivered safely over piped stdin without OS argv limits.
pub fn build_codex_exec_command(
    binary: PathBuf,
    spec: &SessionSpec,
    turn: &TurnInput,
    resume_id: Option<&str>,
    is_windows: bool,
    instructions: Option<&InstructionsProfile>,
) -> Result<CliCommandSpec, AgentError> {
    // A turn the host held to reading (a bot's memory upkeep, `agent/permission_scope.rs`) runs in the read-only sandbox,
    // never asking, with none of the account's own MCP servers: only Momo's, whose calls the core holds to the scope.
    let scoped = turn.permission_scope.is_some();
    let mode = if scoped {
        ApprovalMode::ReadOnly
    } else {
        coordinator_mode(spec, spec.approval_mode)
    };
    let policy = codex_exec_policy_args(mode).ok_or_else(|| AgentError::InvalidSpec {
        message: "Codex Ask runs through codex app-server, not codex exec".to_owned(),
    })?;
    let effective_resume = resume_id
        .filter(|id| !id.is_empty())
        .or_else(|| spec.resume.as_ref().map(|handle| handle.native_id.as_str()))
        .filter(|id| !id.is_empty());

    let mut args = vec!["exec".to_owned()];
    // The turn's standing instructions ride Codex's own channel, its `developer_instructions` setting (a developer
    // message in the thread, never the user's), from a profile file (`-p`, an option of `exec` that `exec resume`
    // takes only before `resume`): like Claude Code, a resumed thread keeps the ones it started with.
    add_momo_mcp(&mut args, spec);
    if let Some(profile) = instructions {
        args.push("-p".to_owned());
        args.push(profile.name().to_owned());
    }
    args.extend(policy.parent.iter().map(|s| (*s).to_owned()));
    if spec.bot_coordinator && mode == ApprovalMode::AutoApprove {
        args.extend([
            "-c".to_owned(),
            "sandbox_workspace_write.writable_roots=[]".to_owned(),
        ]);
    }
    // Codex's own `service_tier` setting (`priority` = Fast, `ultrafast`), a parent option like the sandbox's `-c`.
    if let Some(level) = &turn.effort {
        args.extend([
            "-c".to_owned(),
            format!("model_reasoning_effort={}", toml_basic_string(level)),
        ]);
    }
    if let Some(tier) = spec.effective_speed(Some(turn)).openai_service_tier() {
        args.push("-c".to_owned());
        args.push(format!("service_tier={}", toml_basic_string(tier)));
    }
    if scoped || spec.disable_tools {
        disable_configured_servers(&mut args, &spec.env, !spec.disable_tools)?;
    }
    if spec.disable_tools {
        // A session whose model may use no tool (`SessionSpec::disable_tools`: automatic titles, prompt suggestions)
        // reads the user's config.toml (its `model_provider` and `base_url` pick the endpoint the account signs in to)
        // but starts none of its MCP servers, offers no web search and none of Codex's switchable tools or side
        // effects (`CODEX_TOOL_FEATURES_OFF`). Features go as `-c features.<name>=false`, never `--disable`: `--disable`
        // refuses a name the installed Codex does not know (Codex 0.172.0: `Unknown feature flag`), while an unknown
        // config key is only ignored, so the list holds across versions. What Codex 0.172 cannot switch off (its JavaScript `exec` cell,
        // `apply_patch`, the clock, asking the user, sub-agents) runs under the read-only sandbox in the empty scratch
        // folder. An unreadable config fails the session before any of its servers can start.
        args.extend(["-c".to_owned(), "web_search=\"disabled\"".to_owned()]);
        for feature in CODEX_TOOL_FEATURES_OFF {
            args.extend(["-c".to_owned(), format!("features.{feature}=false")]);
        }
    }
    if effective_resume.is_some() {
        args.push("resume".to_owned());
    }
    args.push("--json".to_owned());
    if spec.ephemeral {
        // Keep one-off sessions out of Codex history.
        args.push("--ephemeral".to_owned());
    }

    // Bot homes and other user-picked working directories need not be Git repositories.
    const SKIP_GIT_CHECK: &str = "--skip-git-repo-check";
    args.push(SKIP_GIT_CHECK.to_owned());

    if let Some(model) = spec.effective_model(turn.model_override.as_deref()) {
        args.push("--model".to_owned());
        args.push(model.to_owned());
    }

    args.extend(policy.child.iter().map(|s| (*s).to_owned()));

    if effective_resume.is_none() {
        args.push("-C".to_owned());
        args.push(spec.cwd.to_string_lossy().into_owned());
    }

    // Existing callers may already supply this switch; clap rejects it twice.
    args.extend(
        spec.extra_args
            .iter()
            .filter(|arg| arg.as_str() != SKIP_GIT_CHECK)
            .cloned(),
    );

    if let Some(id) = effective_resume {
        args.push(id.to_owned());
    }
    args.push("-".to_owned());

    Ok(CliCommandSpec::new(binary, args, is_windows))
}

/// Codex merges `-c mcp_servers={}` into the user's table. Turn off each configured
/// server by name, retaining Momo only for scoped sessions that use its tools.
fn disable_configured_servers(
    args: &mut Vec<String>,
    env: &BTreeMap<String, String>,
    keep_momo: bool,
) -> Result<(), AgentError> {
    if let Some(home) = codex_home(env) {
        let mut servers = super::codex_config::configured_mcp_servers(&home)
            .map_err(|message| AgentError::InvalidSpec { message })?;
        if keep_momo {
            servers.remove("momo");
        }
        if let Some(off) = super::codex_config::mcp_servers_off_override(&servers) {
            args.extend(["-c".to_owned(), off]);
        }
    }
    Ok(())
}

/// A private app-server for built-in ChatGPT connectors. Never attach to a chat's
/// server or pass its MCP lease, workspace, user MCP servers or instructions.
pub(crate) async fn isolated_apps_server(
    pool: &Arc<CodexSharedServerPool>,
    account_id: &str,
    scratch: &Path,
    process_tag: Option<&str>,
) -> Result<Arc<CodexServerLease>, AgentError> {
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    let mut spec = SessionSpec::new(scratch.to_string_lossy(), scratch);
    spec.account_id = Some(account_id.to_owned());
    super::detect::with_host_tool_env(&mut spec.env).await;
    if let Some(tag) = process_tag {
        // The tag comes from the owning core lane. Non-hosted specs strip it.
        spec.hosted = true;
        spec.env
            .insert(crate::procs::SESSION_TAG_ENV.to_owned(), tag.to_owned());
    }
    spec.env = resolve_effective_cli_env(backend, &spec)?;
    spec.extra_args = vec!["--forced-login-method".into(), "chatgpt".into()];
    disable_configured_servers(&mut spec.extra_args, &spec.env, false)?;
    // Keep the executable until spawn_cli_child has its own hold on it.
    let (binary, windows, _hold) = crate::agent::cli_manager::resolve_or_install(
        backend,
        CliBinary::Host.resolve(backend),
        false,
    )
    .await?;
    let key = CodexServerKey::from_spec(binary, windows, &spec, pool.pool_revision());
    pool.acquire(key, None).await
}

/// The Codex features a tool-less session (`SessionSpec::disable_tools`) turns off (`-c features.<name>=false`), each
/// a name `codex features list` shows.
const CODEX_TOOL_FEATURES_OFF: [&str; 16] = [
    "shell_tool",
    "unified_exec",
    "view_image",
    "image_generation",
    "sleep_tool",
    "apps",
    "plugins",
    "multi_agent",
    "browser_use",
    "browser_use_external",
    "computer_use",
    "in_app_browser",
    "tool_suggest",
    "skill_search",
    "hooks",
    "memories",
];

/// `text` as a TOML basic string.
pub(super) fn toml_basic_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch < ' ' || ch == '\u{7f}' => out.push_str(&format!("\\u{:04X}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

const PROFILE_PREFIX: &str = "momo-instructions-";
const PROFILE_SUFFIX: &str = ".config.toml";
/// The first line of every instruction file Momo writes; a stale-file sweep removes only a file that starts with it,
/// never one of the user's own that happens to share the name's shape (re-review W1-1).
pub const EPHEMERAL_MARKER: &str = "# momo-managed-ephemeral-instructions";
/// The random part of a generated name: `tempfile`'s default, six ASCII letters or digits.
pub const RANDOM_LEN: usize = 6;
/// A profile a crash left behind is removed by the next turn once it is this old; Codex reads its profile when it
/// starts, so a running turn no longer needs its file by then.
const PROFILE_STALE: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// A turn's standing instructions as a Codex profile, `$CODEX_HOME/<name>.config.toml` holding
/// `developer_instructions`, which `codex exec -p <name>` layers over the user's config. Never the command line: an
/// npm `codex.cmd` goes through cmd.exe, whose line stops at 8,191 characters (and expands `%NAME%`), and
/// CreateProcess stops at 32,767, while a bot's rules, SOUL.md and MEMORY.md index run to many kilobytes. The file
/// is created owner-only (0600) on macOS and takes the Codex home's ACL on Windows (the user's profile: the user,
/// SYSTEM and administrators), and is removed when dropped, after the turn's process ends.
pub struct InstructionsProfile {
    file: tempfile::NamedTempFile,
    name: String,
}

impl InstructionsProfile {
    pub fn write(codex_home: &Path, text: &str) -> std::io::Result<Self> {
        use std::io::Write as _;
        std::fs::create_dir_all(codex_home)?;
        sweep_profiles(codex_home);
        let mut file = tempfile::Builder::new()
            .prefix(PROFILE_PREFIX)
            .suffix(PROFILE_SUFFIX)
            .rand_bytes(RANDOM_LEN)
            .tempfile_in(codex_home)?;
        file.write_all(
            format!(
                "{EPHEMERAL_MARKER}\ndeveloper_instructions = {}\n",
                toml_basic_string(text)
            )
            .as_bytes(),
        )?;
        file.flush()?;
        let name = file
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(PROFILE_SUFFIX))
            .ok_or_else(|| std::io::Error::other("unnamed Codex profile"))?
            .to_owned();
        Ok(Self { file, name })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn path(&self) -> &Path {
        self.file.path()
    }
}

/// Removes the instruction profiles in `codex_home` older than [`PROFILE_STALE`] (left by a crash).
fn sweep_profiles(codex_home: &Path) {
    sweep_stale(codex_home, PROFILE_PREFIX, PROFILE_SUFFIX, EPHEMERAL_MARKER);
}

/// Removes the regular files of `dir` Momo wrote as a turn's instructions and a crash or a kill left behind (the CLI
/// read it when it started): named `<prefix><six letters or digits><suffix>` as Momo names them, older than
/// [`PROFILE_STALE`], and whose first line is `marker` (the [`EPHEMERAL_MARKER`] line of its format). A file of the
/// user's, whatever its name, never starts with the marker and stays.
pub fn sweep_stale(dir: &Path, prefix: &str, suffix: &str, marker: &str) {
    use std::io::Read as _;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let generated = name
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(suffix))
            .is_some_and(|random| {
                random.len() == RANDOM_LEN && random.chars().all(|c| c.is_ascii_alphanumeric())
            });
        if !generated || !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age > PROFILE_STALE);
        if !old {
            continue;
        }
        let mut head = vec![0; marker.len() + 1];
        let marked = std::fs::File::open(entry.path())
            .and_then(|mut file| file.read_exact(&mut head))
            .is_ok_and(|()| {
                head.starts_with(marker.as_bytes()) && matches!(head[marker.len()], b'\n' | b'\r')
            });
        if marked {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The Codex home a turn runs with: the session's `CODEX_HOME`, else the process's, else `~/.codex`.
pub fn codex_home(env: &std::collections::BTreeMap<String, String>) -> Option<PathBuf> {
    env.iter()
        .find(|(key, value)| key.eq_ignore_ascii_case("CODEX_HOME") && !value.is_empty())
        .map(|(_, value)| PathBuf::from(value))
        .or_else(|| {
            std::env::var_os("CODEX_HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| {
            crate::private_profile::home()
                .or_else(std::env::home_dir)
                .map(|home| home.join(".codex"))
        })
}

/// Codex gates MCP separately from its shell sandbox. Only the lease-backed Momo
/// transport gets this override. The control service still authorizes every call.
fn momo_tool_approval(mode: ApprovalMode) -> &'static str {
    match mode {
        ApprovalMode::Ask | ApprovalMode::ReadOnly => "prompt",
        ApprovalMode::FullAccess | ApprovalMode::AutoApprove => "approve",
    }
}

fn add_momo_mcp(args: &mut Vec<String>, spec: &SessionSpec) {
    if let Some(cli) = crate::agent::lease::mcp_cli(spec) {
        let command = toml_basic_string(cli);
        let approval = momo_tool_approval(spec.approval_mode);
        // The lease can outlive a change to Ask or Read Only.
        let disabled = if approval == "prompt" && !spec.bot_coordinator {
            format!(r#",disabled_tools=["{}"]"#, crate::agent::tool_output::TOOL)
        } else {
            String::new()
        };
        let config = format!(
            r#"mcp_servers.momo={{command={command},args=["mcp"],default_tools_approval_mode="{approval}"{disabled},tool_timeout_sec=3600,startup_timeout_sec=30,env_vars=["MOMO_SESSION_LEASE","MOMO_CONTROL_DIR","MOMO_SOCKET"]}}"#
        );
        args.extend(["-c".into(), config]);
    }
}

/// Whether Codex takes `name` as an MCP server's name (its config accepts `^[A-Za-z0-9_-]+$` only).
pub(crate) fn codex_server_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// The person's omp servers (`agent::user_mcp`) Codex can reach: stdio and streamable HTTP under a name Codex takes.
/// Codex has no SSE transport, and an `sse` server stays out.
fn codex_user_mcp(spec: &SessionSpec) -> crate::agent::user_mcp::UserMcp {
    use crate::agent::user_mcp::UserMcpTransport;
    let mut mcp = crate::agent::user_mcp::UserMcp::for_session(spec);
    mcp.retain(|server| {
        codex_server_name(&server.name) && !matches!(server.transport, UserMcpTransport::Sse { .. })
    });
    mcp
}

// Codex 0.172+ can use a valid catalog while connecting. Execution still
// needs the live server. Codex owns schema deferral (0.180 ignores the old
// tool_search flags), so keep all reachable tools and their approval modes.
// Momo's own lease-specific catalog must always come from the running host.
fn supports_mcp_catalog(version: Option<&str>) -> bool {
    version
        .and_then(|v| momo_base::tailscale::compare_versions(v, "0.172.0"))
        .is_some_and(|order| order.is_ge())
}

/// The person's servers for one `codex exec` turn: `-c mcp_servers.<name>={…}` settings that hold no secret, and the
/// variables the turn's process gets for them. A stdio server's `env` is forwarded by name (`env_vars`), a remote
/// server's headers (a signed-in server's `Authorization: Bearer …`) by `env_http_headers` from
/// `MOMO_MCP_TOKEN_<n>_<m>` (named so Codex's default shell environment policy, which drops `*TOKEN*`, keeps them
/// from the commands the model runs). A stdio variable another server or the turn's own environment already sets to
/// something else leaves its server out. None on a turn held to reading.
pub fn codex_exec_user_mcp(
    spec: &SessionSpec,
    turn: &TurnInput,
    env: &BTreeMap<String, String>,
    version: Option<&str>,
) -> (Vec<String>, BTreeMap<String, String>) {
    use crate::agent::user_mcp::UserMcpTransport;
    let mut args = Vec::new();
    let mut vars = BTreeMap::new();
    if turn.permission_scope.is_some() || spec.disable_tools {
        return (args, vars);
    }
    let quoted =
        |items: &mut dyn Iterator<Item = String>| -> String { items.collect::<Vec<_>>().join(",") };
    let readiness = if supports_mcp_catalog(version) {
        r#",startup_readiness="catalog""#
    } else {
        ""
    };
    for (n, server) in codex_user_mcp(spec).servers.iter().enumerate() {
        let table = match &server.transport {
            UserMcpTransport::Stdio {
                command,
                args: server_args,
                env: server_env,
                cwd,
            } => {
                let clash = server_env.iter().any(|(key, value)| {
                    vars.get(key)
                        .or_else(|| env.get(key))
                        .cloned()
                        .or_else(|| std::env::var(key).ok())
                        .is_some_and(|set| &set != value)
                });
                if clash {
                    continue;
                }
                vars.extend(server_env.clone());
                let mut fields = vec![
                    format!("command={}", toml_basic_string(command)),
                    format!(
                        "args=[{}]",
                        quoted(&mut server_args.iter().map(|a| toml_basic_string(a)))
                    ),
                ];
                if !server_env.is_empty() {
                    fields.push(format!(
                        "env_vars=[{}]",
                        quoted(&mut server_env.keys().map(|k| toml_basic_string(k)))
                    ));
                }
                if let Some(cwd) = cwd {
                    fields.push(format!("cwd={}", toml_basic_string(cwd)));
                }
                fields.join(",")
            }
            UserMcpTransport::Http { url, headers } => {
                let mut fields = vec![format!("url={}", toml_basic_string(url))];
                if !headers.is_empty() {
                    let mut named = Vec::new();
                    for (m, (header, value)) in headers.iter().enumerate() {
                        let var = format!("MOMO_MCP_TOKEN_{}_{}", n + 1, m + 1);
                        named.push(format!(
                            "{}={}",
                            toml_basic_string(header),
                            toml_basic_string(&var)
                        ));
                        vars.insert(var, value.clone());
                    }
                    fields.push(format!("env_http_headers={{{}}}", named.join(",")));
                }
                fields.join(",")
            }
            UserMcpTransport::Sse { .. } => continue,
        };
        let table = if spec.bot_coordinator {
            format!(
                "{table},{}",
                super::codex_bot::deny_list(&crate::agent::bot_guard::policy().file_tools)
            )
        } else {
            table
        };
        args.extend([
            "-c".to_owned(),
            format!("mcp_servers.{}={{{table}{readiness}}}", server.name),
        ]);
    }
    (args, vars)
}

/// Builds the persistent `codex app-server` command spec.
pub fn build_codex_app_server_command(
    binary: PathBuf,
    spec: &SessionSpec,
    is_windows: bool,
) -> CliCommandSpec {
    let mut args = vec!["app-server".to_owned()];
    add_momo_mcp(&mut args, spec);
    args.extend(spec.extra_args.iter().cloned());
    CliCommandSpec::new(binary, args, is_windows)
}

/// The installed version out of `codex --version` (`codex-cli 0.172.0` → `0.172.0`).
pub fn parse_codex_version(line: &str) -> Option<String> {
    line.split_whitespace()
        .rev()
        .find(|word| word.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .map(str::to_owned)
}

/// The tab's message for a Codex CLI that exited with a non-zero status. A parser rejection
/// (status 2 with clap's `error:` line) names the installed version and the versions Momo was
/// verified with instead of a bare status; anything else keeps the stderr tail.
pub fn describe_codex_exit(
    cli_name: &str,
    version: Option<&str>,
    status: std::process::ExitStatus,
    stderr_tail: &str,
) -> (&'static str, String) {
    let parser_error = (status.code() == Some(2))
        .then(|| {
            stderr_tail
                .lines()
                .map(str::trim)
                .find(|line| line.starts_with("error:"))
        })
        .flatten();
    match parser_error {
        Some(error) => (
            "cli_version_unsupported",
            format!(
                "Codex CLI {} rejected Momo's arguments ({error}). Momo supports the Codex CLI arguments of {CODEX_VERIFIED_VERSIONS}; update Codex CLI or install one of those versions.",
                version.unwrap_or("(version unknown)")
            ),
        ),
        None => (
            "cli_exit_error",
            format_nonzero_exit(cli_name, status, stderr_tail),
        ),
    }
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
            },
            "capabilities": {
                "experimentalApi": true, // turn/settings/update for live auto effort
                "requestAttestation": false,
            },
        }
    })
}

/// JSON-RPC 2.0 `initialized` notification that ends the `initialize` handshake.
pub fn app_server_initialized_frame() -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "initialized",
        "params": {},
    })
}

/// What `thread/start` and `thread/resume` set on a thread. In Codex 0.172.0 instructions reach
/// an `app-server` thread only here (`developerInstructions` / `baseInstructions` on these two
/// requests; `turn/start` takes none), so a caller with per-turn developer instructions passes
/// them as `developer_instructions` on the thread it opens or resumes.
#[derive(Debug, Clone, Copy)]
pub struct AppServerThread<'a> {
    pub cwd: &'a Path,
    pub model: Option<&'a str>,
    pub policy: CodexThreadPolicy,
    pub developer_instructions: Option<&'a str>,
    /// A thread Codex keeps no rollout of (the sandbox check at start).
    pub ephemeral: bool,
    /// The thread's `serviceTier` (`priority` = Fast, `ultrafast`); `None` leaves Codex's standard speed.
    pub service_tier: Option<&'a str>,
}

impl AppServerThread<'_> {
    fn params(&self) -> serde_json::Map<String, Value> {
        let mut params = serde_json::Map::new();
        params.insert(
            "cwd".to_owned(),
            Value::String(self.cwd.to_string_lossy().into_owned()),
        );
        if let Some(model) = self.model.and_then(crate::agent::concrete_model) {
            params.insert("model".to_owned(), Value::String(model.to_owned()));
        }
        params.insert(
            "approvalPolicy".to_owned(),
            json!(self.policy.approval_policy),
        );
        params.insert(
            "approvalsReviewer".to_owned(),
            json!(self.policy.approvals_reviewer),
        );
        params.insert("sandbox".to_owned(), json!(self.policy.sandbox));
        if self.policy.sandbox == "workspace-write" {
            let limits: serde_json::Map<String, Value> = WORKSPACE_LIMITS
                .iter()
                .map(|(key, value)| ((*key).to_owned(), Value::Bool(*value)))
                .collect();
            params.insert(
                "config".to_owned(),
                json!({ "sandbox_workspace_write": limits }),
            );
        }
        if let Some(text) = self.developer_instructions.filter(|t| !t.is_empty()) {
            params.insert("developerInstructions".to_owned(), json!(text));
        }
        if self.ephemeral {
            params.insert("ephemeral".to_owned(), json!(true));
        }
        if let Some(tier) = self.service_tier {
            params.insert("serviceTier".to_owned(), json!(tier));
        }
        params
    }
}

/// Injects per-thread `mcp_servers.momo` config (carrying this session's own `MOMO_SESSION_LEASE`,
/// `MOMO_CONTROL_DIR`, and `MOMO_SOCKET`) into a `thread/start` or `thread/resume` frame so
/// multiple hosted sessions sharing one `codex app-server` never share or leak session leases.
///
/// The person's omp servers (`codex_user_mcp`) ride the same per-thread config, with their values (a signed-in
/// server's `Authorization: Bearer …` as `http_headers`): the frame goes over the app-server's stdin, never a command
/// line, and a shared app-server's other threads never see them.
///
/// Returns the [`crate::agent::user_mcp::UserMcp::fingerprint`] of the person's servers it put in.
pub(crate) fn inject_momo_mcp_thread_config(
    frame: &mut Value,
    spec: &SessionSpec,
    mode: ApprovalMode,
    version: Option<&str>,
) -> String {
    use crate::agent::user_mcp::UserMcpTransport;
    let mut servers = serde_json::Map::new();
    let user_mcp = codex_user_mcp(spec);
    let fingerprint = user_mcp.fingerprint();
    let catalog = supports_mcp_catalog(version);
    for server in user_mcp.servers {
        let mut entry = match server.transport {
            UserMcpTransport::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                let mut entry = json!({"command": command, "args": args, "env": env});
                if let Some(cwd) = cwd {
                    entry["cwd"] = json!(cwd);
                }
                entry
            }
            UserMcpTransport::Http { url, headers } => json!({"url": url, "http_headers": headers}),
            UserMcpTransport::Sse { .. } => continue,
        };
        if catalog {
            entry["startup_readiness"] = json!("catalog");
        }
        if spec.bot_coordinator {
            entry["disabled_tools"] = json!(crate::agent::bot_guard::policy().file_tools);
        }
        servers.insert(server.name, entry);
    }
    if let Some(cli) = crate::agent::lease::mcp_cli(spec) {
        let mut env_obj = serde_json::Map::new();
        for key in [crate::agent::lease::ENV, "MOMO_CONTROL_DIR", "MOMO_SOCKET"] {
            if let Some(val) = spec.env.get(key) {
                env_obj.insert(key.to_owned(), Value::String(val.clone()));
            }
        }
        servers.insert(
            "momo".to_owned(),
            json!({
                "command": cli,
                "args": ["mcp"],
                "default_tools_approval_mode": momo_tool_approval(mode),
                "tool_timeout_sec": 3600,
                "startup_timeout_sec": 30,
                "env": Value::Object(env_obj),
            }),
        );
        if momo_tool_approval(mode) == "prompt" && !spec.bot_coordinator {
            servers.get_mut("momo").expect("just inserted")["disabled_tools"] =
                json!([crate::agent::tool_output::TOOL]);
        }
    }
    if servers.is_empty() {
        return fingerprint;
    }
    let Some(params) = frame.get_mut("params").and_then(Value::as_object_mut) else {
        return fingerprint;
    };
    let config = params
        .entry("config".to_owned())
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    if let Some(config_obj) = config.as_object_mut() {
        let mcp_servers = config_obj
            .entry("mcp_servers".to_owned())
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if let Some(mcp_obj) = mcp_servers.as_object_mut() {
            mcp_obj.extend(servers);
        }
    }
    fingerprint
}

/// JSON-RPC 2.0 `thread/start` frame opening a new Codex `app-server` thread.
pub fn app_server_thread_start_frame(request_id: u64, thread: &AppServerThread<'_>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "method": "thread/start",
        "params": Value::Object(thread.params()),
    })
}

/// JSON-RPC 2.0 `thread/resume` frame reattaching to `thread_id`, its policy stated again so the
/// thread's earlier policy never carries over.
pub fn app_server_thread_resume_frame(
    request_id: u64,
    thread_id: &str,
    thread: &AppServerThread<'_>,
) -> Value {
    let mut params = thread.params();
    params.insert("threadId".to_owned(), Value::String(thread_id.to_owned()));
    json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "method": "thread/resume",
        "params": Value::Object(params),
    })
}

fn exec_images(
    cmd: &mut CliCommandSpec,
    prompt: &str,
    attachments: &[crate::agent::TurnAttachment],
) -> Result<Option<tempfile::TempDir>, AgentError> {
    if attachments.is_empty() {
        return Ok(None);
    }
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let dir = builder.prefix("momo-images-").tempdir()?;
    let mut flags = Vec::new();
    for (index, att) in attachments.iter().enumerate() {
        let mime = att.mime_type.trim().to_ascii_lowercase();
        let extension = mime
            .strip_prefix("image/")
            .ok_or_else(|| AgentError::InvalidSpec {
                message: "Expected an image".into(),
            })?;
        let mut file = tempfile::Builder::new()
            .prefix(&format!("{index}-"))
            .suffix(&format!(".{extension}"))
            .tempfile_in(dir.path())?;
        std::io::Write::write_all(
            file.as_file_mut(),
            &crate::agent::attachments::decoded(att)?,
        )?;
        let path = file.into_temp_path().keep().map_err(|e| e.error)?;
        flags.extend(["--image".into(), path.to_string_lossy().into_owned()]);
    }
    // Codex's variadic --image would consume the positional stdin marker as another image path.
    flags.push("--".into());
    // With "-" Codex rejects empty stdin even with images. An explicit empty positional prompt accepts them.
    if prompt.is_empty() {
        cmd.args.last_mut().expect("exec stdin marker").clear();
    }
    cmd.args
        .splice(cmd.args.len() - 1..cmd.args.len() - 1, flags);
    Ok(Some(dir))
}

fn app_server_input(prompt: &str, attachments: &[crate::agent::TurnAttachment]) -> Value {
    Value::Array(crate::agent::attachments::content(
        prompt,
        attachments,
        |att| {
            let data = att.data_base64.as_deref().unwrap_or_default();
            json!({ "type": "image", "url": format!("data:{};base64,{data}", att.mime_type.trim().to_ascii_lowercase()) })
        },
    ))
}

/// JSON-RPC 2.0 `turn/start` frame submitting one user prompt to an open `app-server` thread. `model` and `speed`
/// apply to this turn and the ones after (`turn/start`'s `model` / `serviceTier`); a turn at Standard says `default`,
/// Codex's id for standard speed, so a thread that ran Fast goes back.
pub fn app_server_turn_start_frame(
    request_id: u64,
    thread_id: &str,
    prompt: &str,
    attachments: &[crate::agent::TurnAttachment],
    model: Option<&str>,
    speed: Option<crate::agent::speed::SpeedMode>,
    effort: Option<&str>,
) -> Value {
    let mut params = serde_json::Map::new();
    params.insert("threadId".to_owned(), json!(thread_id));
    params.insert("input".to_owned(), app_server_input(prompt, attachments));
    if let Some(model) = model.and_then(crate::agent::concrete_model) {
        params.insert("model".to_owned(), json!(model));
    }
    // The level as the catalog (`model/list` `supportedReasoningEfforts`) spells it: `xhigh`, `max` and `ultra` are
    // three different efforts, never mapped onto one another.
    if let Some(level) = effort {
        params.insert("effort".to_owned(), json!(level));
    }
    if let Some(speed) = speed {
        params.insert(
            "serviceTier".to_owned(),
            json!(speed.openai_service_tier().unwrap_or("default")),
        );
    }
    json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "method": "turn/start",
        "params": Value::Object(params),
    })
}

/// JSON-RPC 2.0 `thread/compact/start` frame: Codex compacts the thread in a turn of its own (`turn/started`, its
/// `contextCompaction` item, `turn/completed`) and answers the request at once with nothing. It takes no words on what
/// to keep (codex-cli 0.180.0).
fn app_server_compact_frame(request_id: u64, thread_id: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "method": "thread/compact/start",
        "params": { "threadId": thread_id },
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

impl CodexServerRequest {
    /// Refusing an unsupported or unowned command must not interrupt the whole turn.
    pub(super) fn refusal_decision(self) -> ApprovalDecision {
        match self {
            Self::CommandApproval => ApprovalDecision::Deny { reason: None },
            _ => ApprovalDecision::Cancelled,
        }
    }
}

/// JSON-RPC 2.0 response answering one Codex approval request with the person's decision, in the
/// shape its method takes (0.172.0 `ServerRequest` responses).
pub fn app_server_approval_response_frame(
    request_id: Value,
    request: CodexServerRequest,
    params: &Value,
    decision: &ApprovalDecision,
) -> Value {
    let result = match request {
        CodexServerRequest::McpToolApproval => match decision {
            ApprovalDecision::AllowOnce | ApprovalDecision::AllowSession => {
                json!({"action":"accept","content":{},"_meta":null})
            }
            ApprovalDecision::Deny { .. } => {
                json!({"action":"decline","content":null,"_meta":null})
            }
            ApprovalDecision::Cancelled => {
                json!({"action":"cancel","content":null,"_meta":{"codex_approval_cancellation_reason":"interrupted"}})
            }
        },
        CodexServerRequest::PermissionsApproval => {
            let (permissions, scope) = match decision {
                ApprovalDecision::Deny { .. } | ApprovalDecision::Cancelled => (json!({}), "turn"),
                ApprovalDecision::AllowOnce => (granted_permissions(params), "turn"),
                ApprovalDecision::AllowSession => (granted_permissions(params), "session"),
            };
            json!({ "permissions": permissions, "scope": scope })
        }
        CodexServerRequest::LegacyExecApproval | CodexServerRequest::LegacyPatchApproval => {
            match decision {
                ApprovalDecision::AllowOnce => json!({ "decision": "approved" }),
                ApprovalDecision::AllowSession => json!({ "decision": "approved_for_session" }),
                ApprovalDecision::Deny { reason } => json!({
                    "decision": { "denied": { "rejection": reason.as_deref().unwrap_or("Declined in Momo") } }
                }),
                ApprovalDecision::Cancelled => json!({
                    "decision": { "denied": { "rejection": "Cancelled in Momo" } }
                }),
            }
        }
        _ => match decision {
            ApprovalDecision::AllowOnce => json!({ "decision": "accept" }),
            // Codex lists the decisions it offers; where it lists no session approval (Windows
            // 0.172.0), the person's "for this session" is given as this one action only, never
            // wider. A decline is sent even when unlisted: Codex accepts it (measured on Windows).
            ApprovalDecision::AllowSession if !offers(params, "acceptForSession") => {
                json!({ "decision": "accept" })
            }
            ApprovalDecision::AllowSession => json!({ "decision": "acceptForSession" }),
            ApprovalDecision::Cancelled
                if request == CodexServerRequest::CommandApproval
                    && params["availableDecisions"].is_array()
                    && offers(params, "cancel") =>
            {
                json!({ "decision": "cancel" })
            }
            ApprovalDecision::Deny { .. } | ApprovalDecision::Cancelled => {
                json!({ "decision": "decline" })
            }
        },
    };
    json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "result": result,
    })
}

/// Whether a request's `availableDecisions` offers `decision` (a request without the list offers
/// every decision of its method).
fn offers(params: &Value, decision: &str) -> bool {
    params["availableDecisions"]
        .as_array()
        .is_none_or(|offered| offered.iter().any(|d| d.as_str() == Some(decision)))
}

/// The permissions a `item/permissions/requestApproval` asked for, granted as asked (its
/// `RequestPermissionProfile` without the absent parts).
fn granted_permissions(params: &Value) -> Value {
    let mut granted = serde_json::Map::new();
    if let Some(asked) = params["permissions"].as_object() {
        for (key, value) in asked {
            if !value.is_null() {
                granted.insert(key.clone(), value.clone());
            }
        }
    }
    Value::Object(granted)
}

/// The answer Full Access gives an MCP confirmation without a card: accept. It takes exactly what
/// Codex accepts by itself under `never` without a sandbox, which `on-request` sends here instead:
/// a form that asks for no input (Codex's own tool confirmation, or a server's). A form with
/// fields, a link and every command, file or permission approval is `None`.
fn full_access_mcp_accept(line: &str) -> Option<(Value, Value)> {
    let frame: Value = serde_json::from_str(line).ok()?;
    let params = &frame["params"];
    if frame["id"].is_null() || !fieldless_mcp_form(frame["method"].as_str()?, Some(params)) {
        return None;
    }
    let id = frame["id"].clone();
    let answer = app_server_approval_response_frame(
        id.clone(),
        CodexServerRequest::McpToolApproval,
        params,
        &ApprovalDecision::AllowOnce,
    );
    Some((id, answer))
}

// Only accept known, literal allow lines written by Codex. Rules are executable Starlark,
// so searching for the words "prompt" and "forbidden" cannot prove their absence.
fn clear_command_rules(config: Value) -> Option<()> {
    use super::codex_shared::PROXY_MARKER;
    let layers = config["layers"].as_array()?;
    let marker = |k: &String| k.eq_ignore_ascii_case(PROXY_MARKER);
    for source in std::iter::once(&config).chain(layers) {
        let policy = source["config"]
            .as_object()?
            .get("shell_environment_policy");
        if let Some(policy) = policy.filter(|v| !v.is_null())
            && let Some(set) = policy.as_object()?.get("set").filter(|v| !v.is_null())
            && set.as_object()?.keys().any(marker)
        {
            return None;
        }
    }
    let (mut user, mut system) = (false, false);
    for layer in layers {
        let name = &layer["name"];
        let folder = match name["type"].as_str()? {
            "sessionFlags" => continue,
            "system" | "user" => {
                if name["type"] == "system" && !layer["config"].as_object()?.is_empty() {
                    return None;
                }
                system |= name["type"] == "system";
                user |= name["type"] == "user";
                Path::new(name["file"].as_str()?).parent()?
            }
            "project" => Path::new(name["dotCodexFolder"].as_str()?),
            _ => return None,
        };
        let dir = folder.is_absolute().then(|| folder.join("rules"))?;
        let entries = match std::fs::read_dir(dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            other => other.ok()?,
        };
        for entry in entries {
            let entry = entry.ok()?;
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "rules") {
                continue;
            }
            entry.file_type().ok()?.is_file().then_some(())?;
            for line in std::fs::read_to_string(path).ok()?.lines().map(str::trim) {
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let pattern = line
                    .strip_prefix("prefix_rule(pattern=")?
                    .strip_suffix(r#", decision="allow")"#)?;
                serde_json::from_str::<Vec<String>>(pattern).ok()?;
            }
        }
    }
    (user && system).then_some(())
}

/// The immediate answer to a server request that is no approval: Momo has no surface for it, so
/// an MCP elicitation is declined and anything else is answered with a JSON-RPC error.
pub fn app_server_refusal_frame(
    request_id: Value,
    request: CodexServerRequest,
    method: &str,
) -> Value {
    if request == CodexServerRequest::McpElicitation {
        return json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "result": { "action": "decline", "content": null, "_meta": null },
        });
    }
    json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "error": { "code": -32601, "message": format!("Momo does not answer {method}") },
    })
}

/// Pumps JSONL lines from `reader` through [`CodexStreamParser`] into `tx`, returning the
/// observed [`ResumeHandle`] (if Codex emitted a `thread_id` / `threadId`).
pub async fn pump_codex_stream<R: AsyncBufRead + Unpin>(
    reader: R,
    parser: &mut CodexStreamParser,
    tx: &mpsc::Sender<AgentEvent>,
) -> Result<Option<ResumeHandle>, AgentError> {
    super::pump_cli_lines(reader, tx, |line| parser.parse_line(line)).await?;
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

pub(super) fn parse_jsonrpc_error(err: &Value) -> (String, String, bool) {
    if let Some(obj) = err.as_object() {
        let data = obj.get("data").filter(|data| data.is_object());
        let (code, message) =
            codex_error_fields(data.and_then(|data| data.get("error")).or(data), Some(obj));
        let message = message.unwrap_or_else(|| {
            code.unwrap_or("Codex app-server RPC request failed")
                .to_owned()
        });
        let code = match (code, obj.get("code")) {
            (Some(code), _) => code.to_owned(),
            (_, Some(Value::Number(n))) => format!("rpc_error_{n}"),
            _ => "codex_rpc_error".to_owned(),
        };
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
    /// Stop was pressed before the server named the turn: it is interrupted as soon as it is. The wish lives and dies
    /// with this turn, so it can never reach the next one.
    stopped: bool,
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
    stopped_turn: Option<String>,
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
            stopped: false,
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

    fn usage_generation(&self, turn_id: Option<&str>) -> Option<u64> {
        turn_id
            .and_then(|id| self.by_turn_id.get(id).copied())
            .unwrap_or_else(|| self.in_flight.flatten())
    }

    fn resolve_event(&mut self, raw_line: &str, event: &AgentEvent) -> Option<u64> {
        // A compaction belongs to the turn it runs in (the lane drops a replaced turn's late one); any other session
        // state is the session's.
        if let AgentEvent::SessionStateChanged { detail, .. } = event
            && !matches!(
                detail.as_deref(),
                Some(
                    crate::agent::turn_state::DETAIL_COMPACTING
                        | crate::agent::turn_state::DETAIL_COMPACTED
                )
            )
        {
            return None;
        }
        let line_turn_id = extract_turn_id_from_line(raw_line);
        match event {
            AgentEvent::TurnStarted { turn_id, .. } => {
                let effective_id = turn_id.clone().or(line_turn_id);
                let captured = if let Some(ref tid) = effective_id
                    && let Some(&known) = self.by_turn_id.get(tid)
                {
                    // Named by an earlier line of its own, so it still waits here.
                    let front = self.pending_turns.front();
                    if known.is_some() && front.is_some_and(|turn| turn.turn_gen == known) {
                        self.pending_turns.pop_front();
                    }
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
                // A finished turn's id stays known (the map keeps the last 64): a late event bearing it (a
                // `thread/compacted` after the next turn started) is that turn's, which the lane drops, never the
                // turn that runs now.
                if let Some(ref tid) = effective_id
                    && let Some(&known) = self.by_turn_id.get(tid)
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
            AgentEvent::Usage { .. } => self.usage_generation(line_turn_id.as_deref()),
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

    /// Stops every turn that was sent and has no id yet. An answer without one (`thread/compact/start`'s is empty)
    /// leaves the turn waiting for its `turn/started`.
    fn stop_unnamed(&mut self) {
        let waiting = self.pending_rpcs.values_mut();
        for turn in waiting.chain(&mut self.pending_turns) {
            turn.stopped = true;
        }
    }

    fn forget_stops(&mut self) {
        let waiting = self.pending_rpcs.values_mut();
        for turn in waiting.chain(&mut self.pending_turns) {
            turn.stopped = false;
        }
    }

    /// Whether the turn that request `rpc_id` started was stopped before it had an id.
    fn take_stop_of_request(&mut self, rpc_id: u64) -> bool {
        let waiting = self.pending_turns.iter_mut();
        let waiting = waiting.chain(self.pending_rpcs.get_mut(&rpc_id));
        let mut stopped = false;
        for turn in waiting.filter(|turn| turn.rpc_id == rpc_id) {
            stopped |= std::mem::take(&mut turn.stopped);
        }
        stopped
    }

    /// The same for the turn the server just started as `turn_id`: the one it is known by, else the oldest waiting.
    fn take_stop_of_turn(&mut self, turn_id: &str) -> bool {
        let known = self.by_turn_id.get(turn_id);
        let turn = self
            .pending_turns
            .iter()
            .find(|turn| known.is_none_or(|known| known.is_some() && turn.turn_gen == *known));
        turn.map(|turn| turn.rpc_id)
            .is_some_and(|rpc_id| self.take_stop_of_request(rpc_id))
    }

    fn exit_turn_gen(&self) -> Option<u64> {
        self.in_flight
            .flatten()
            .or_else(|| self.pending_turns.back().and_then(|item| item.turn_gen))
    }

    /// Drains any in-flight or queued `app-server` turns that did not emit `TurnFinished` before
    /// the server exited or was torn down, returning `(turn_gen, turn_id)` pairs in FIFO order
    /// and resetting all tracker state so a replacement `app-server` starts clean.
    fn drain_unfinished(
        &mut self,
        active_turn_id: Option<String>,
    ) -> Vec<(Option<u64>, Option<String>)> {
        let mut unfinished = Vec::new();
        if let Some(in_flight_gen) = self.in_flight.take() {
            let tid = active_turn_id
                .as_ref()
                .filter(|tid| self.by_turn_id.get(*tid).copied() == Some(in_flight_gen))
                .cloned()
                .or_else(|| {
                    self.by_turn_id
                        .iter()
                        .find(|(_, gen_id)| **gen_id == in_flight_gen)
                        .map(|(tid, _)| tid.clone())
                })
                .or(active_turn_id);
            if let Some(ref id) = tid {
                self.by_turn_id.remove(id);
            }
            unfinished.push((in_flight_gen, tid));
        } else if let Some(tid) = active_turn_id
            && let Some(turn_gen) = self.by_turn_id.remove(&tid)
        {
            unfinished.push((turn_gen, Some(tid)));
        }
        for item in self.pending_turns.drain(..) {
            unfinished.push((item.turn_gen, item.turn_id));
        }
        self.pending_rpcs.clear();
        self.by_turn_id.clear();
        unfinished
    }
}

enum CodexStreamEnd {
    Missing,
    Sent,
    /// A failed one-shot can put its only provider reason on stderr.
    /// Deliver its terminal event after the bounded stderr drain.
    ExecFailed(Box<AgentEvent>),
}

impl CodexStreamEnd {
    async fn forward(
        &mut self,
        runtime: &CodexSessionRuntime,
        event_gen: Option<u64>,
        event: AgentEvent,
    ) -> bool {
        let finished = matches!(event, AgentEvent::TurnFinished { .. });
        let tx = &runtime.event_tx;
        if let Err(error) = runtime.observe_event(&event, event_gen) {
            let _ = tx.send((event_gen, AgentEvent::failed(&error))).await;
        }
        let sent = tx.send((event_gen, event)).await.is_ok();
        if finished {
            *self = Self::Sent;
        }
        sent
    }
}

async fn pump_codex_stream_inner<R: AsyncBufRead + Unpin>(
    mut reader: R,
    parser: &mut CodexStreamParser,
    end: &mut CodexStreamEnd,
    mut on_raw_line: impl FnMut(&str) -> Vec<(Option<u64>, AgentEvent)>,
    mut turn_gen_for: impl FnMut(&str, &AgentEvent) -> Option<u64>,
    runtime: &CodexSessionRuntime,
    transport: CodexTransportMode,
) -> Result<(), AgentError> {
    let mut line = String::new();
    let tx = &runtime.event_tx;
    let mut synced_resume_id: Option<String> = None;
    let exec = transport == CodexTransportMode::ExecJson;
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
                    .or_else(|| runtime.journal.current_resume_handle())
                    .map(Box::new);
            }
            if !end.forward(runtime, event_gen, event).await {
                return Ok(());
            }
        }
        match parser.parse_line(&line) {
            Ok(events) => {
                if let Some(handle) = parser.resume_handle()
                    && synced_resume_id.as_deref() != Some(handle.native_id.as_str())
                {
                    synced_resume_id = Some(handle.native_id.clone());
                    if let Err(error) = runtime.set_resume_handle(handle) {
                        let _ = tx.send((None, AgentEvent::failed(&error))).await;
                    }
                }
                for event in events {
                    if exec
                        && matches!(
                            event,
                            AgentEvent::TurnFinished {
                                reason: TurnFinishReason::Error,
                                ..
                            }
                        )
                    {
                        *end = CodexStreamEnd::ExecFailed(Box::new(event));
                        continue;
                    }
                    let event_gen = turn_gen_for(&line, &event);
                    if !end.forward(runtime, event_gen, event).await {
                        return Ok(());
                    }
                }
            }
            Err(error) => {
                let err_event = AgentEvent::failed(&error);
                let event_gen = turn_gen_for(&line, &err_event);
                let _ = tx.send((event_gen, err_event)).await;
            }
        }
    }
    Ok(())
}

/// An approval request `codex app-server` holds until the person answers it.
struct PendingServerRequest {
    id: Value,
    request: CodexServerRequest,
    params: Value,
}

pub(super) const ACCOUNT_READ_ID: &str = "momo-account-read";

struct CodexSessionRuntime {
    spec: SessionSpec,
    binary: PathBuf,
    /// Keeps the managed version folder `binary` is in while this session can still run it (`cli_manager`).
    cli_hold: StdMutex<Option<crate::agent::cli_manager::ActiveUse>>,
    is_windows: bool,
    mode: StdMutex<CodexTransportMode>,
    approval_mode: StdMutex<ApprovalMode>,
    allow_session_grants: AtomicBool,
    /// Only for AutoApprove, after a second probe verified the session-local Windows override.
    unelevated_sandbox: AtomicBool,
    /// The installed CLI's version, read when the session started (`None` when unreadable).
    cli_version: Option<String>,
    event_tx: mpsc::Sender<(Option<u64>, AgentEvent)>,
    journal: CliJournal,
    active_cancel: TurnCancelSlot,
    app_server_gen: AtomicU64,
    verified_full_thread: StdMutex<Option<String>>,
    app_server_task: StdMutex<Option<tokio::task::JoinHandle<()>>>,
    exec_turn_task: StdMutex<Option<tokio::task::JoinHandle<()>>>,
    app_server_lease: StdMutex<Option<Arc<CodexServerLease>>>,
    /// The leased `codex app-server`'s pid, registered under this lane for as long as the lease is held, so the
    /// resources view counts the server under this tab even after a crash or a transport swap leased a new one
    /// (the lane's reported pid is only the first lease's).
    app_server_live: StdMutex<Option<crate::procs::live_cli::LiveCli>>,
    app_server_turns: StdMutex<AppServerTurnTracker>,
    /// The server's approval requests awaiting the person, by [`codex_request_key`].
    server_requests: StdMutex<HashMap<String, PendingServerRequest>>,
    /// The `app-server` thread turns go to. Kept apart from `resume_handle`: a thread that has no
    /// turn yet has no rollout, so it is no resume target (`thread/resume` answers "no rollout
    /// found"); it becomes one when its first turn starts.
    thread_id: StdMutex<Option<String>>,
    /// [`crate::agent::user_mcp::UserMcp::fingerprint`] of the person's servers the `app-server` thread was opened with
    /// (`inject_momo_mcp_thread_config`): a loaded thread keeps them, so a different one before a turn (a server
    /// added, signed in to or refreshed since) reopens it on a fresh server (#186).
    thread_user_mcp: StdMutex<Option<String>>,
    /// [`compact_limit`] of the config the open thread runs under, once Codex answered.
    compact_limit: StdMutex<Option<u64>>,
    /// Repair a lost local MCP transport at the next turn boundary. A failed
    /// invocation may have committed a mutation and must never be replayed here.
    reconnect_momo: AtomicBool,
    /// The `app-server` turn running now, which `turn/interrupt` and `turn/steer` must name.
    active_turn: StdMutex<Option<String>>,
    /// A steer sent before `turn/start` has answered waits for its id or failure.
    turn_changed: tokio::sync::Notify,
    /// R8 P1-6: Prior conversation history handed off when starting a fresh Codex thread on a new
    /// account profile after discarding a profile-private `threadId`. Consumed on the first turn.
    pending_handoff_history: StdMutex<Vec<crate::agent::types::HistoryMessage>>,
}

impl CodexSessionRuntime {
    fn new(
        spec: SessionSpec,
        binary: PathBuf,
        is_windows: bool,
        mode: CodexTransportMode,
        cli_version: Option<String>,
        event_tx: mpsc::Sender<(Option<u64>, AgentEvent)>,
        transcript: CliTranscriptJournal,
    ) -> Self {
        let resume = spec.resume.clone();
        let handoff_history = if resume.is_none() {
            spec.initial_history.clone()
        } else {
            Vec::new()
        };
        let initial_mode = spec.approval_mode;
        let initial_allow_session =
            spec.allow_session_grants && initial_mode != ApprovalMode::ReadOnly;
        Self {
            spec,
            binary,
            cli_hold: StdMutex::new(None),
            is_windows,
            mode: StdMutex::new(mode),
            approval_mode: StdMutex::new(initial_mode),
            allow_session_grants: AtomicBool::new(initial_allow_session),
            unelevated_sandbox: AtomicBool::new(false),
            cli_version,
            event_tx,
            thread_id: StdMutex::new(resume.as_ref().map(|handle| handle.native_id.clone())),
            thread_user_mcp: StdMutex::new(None),
            compact_limit: StdMutex::new(None),
            reconnect_momo: AtomicBool::new(false),
            journal: CliJournal::new(resume, transcript),
            active_cancel: TurnCancelSlot::new(),
            app_server_gen: AtomicU64::new(0),
            verified_full_thread: StdMutex::new(None),
            app_server_task: StdMutex::new(None),
            exec_turn_task: StdMutex::new(None),
            app_server_lease: StdMutex::new(None),
            app_server_live: StdMutex::new(None),
            app_server_turns: StdMutex::new(AppServerTurnTracker::default()),
            server_requests: StdMutex::new(HashMap::new()),
            active_turn: StdMutex::new(None),
            turn_changed: tokio::sync::Notify::new(),
            pending_handoff_history: StdMutex::new(handoff_history),
        }
    }

    fn current_transport_mode(&self) -> CodexTransportMode {
        *self.mode.relock()
    }

    fn current_approval_mode(&self) -> ApprovalMode {
        *self.approval_mode.relock()
    }

    fn allows_session_grants(&self) -> bool {
        !self.spec.bot_coordinator && self.allow_session_grants.load(Ordering::SeqCst)
    }

    fn set_policy_state(
        &self,
        approval_mode: ApprovalMode,
        transport_mode: CodexTransportMode,
        allow_session_grants: bool,
    ) {
        *self.approval_mode.relock() = approval_mode;
        *self.mode.relock() = transport_mode;
        self.allow_session_grants.store(
            allow_session_grants && approval_mode != ApprovalMode::ReadOnly,
            Ordering::SeqCst,
        );
    }

    /// The handed-off history a failed first turn did not deliver: staged again for the next one.
    fn restore_handoff(&self, handoff: Vec<crate::agent::types::HistoryMessage>) {
        if !handoff.is_empty() {
            *self.pending_handoff_history.relock() = handoff;
        }
    }

    fn thread_id(&self) -> Option<String> {
        self.thread_id.relock().clone()
    }

    /// A turn of this thread started (its `turn/start` answer or `turn/started`): it is the one
    /// a Stop interrupts, and one that came before its id is sent now.
    fn note_turn(&self, turn_id: &str, take_stop: impl FnOnce(&mut AppServerTurnTracker) -> bool) {
        // Under one lock with [`Self::interrupt_app_server_turn`], so a Stop finds the id or leaves its wish.
        let mut active = self.active_turn.relock();
        *active = Some(turn_id.to_owned());
        let stopped = take_stop(&mut self.app_server_turns.relock());
        drop(active);
        if stopped {
            self.send_interrupt(turn_id);
        }
    }

    /// An immediate second Enter may race the first turn's server-assigned id. Wait only
    /// for that start, never target a newer turn that happens to be running by then.
    async fn steer_target(&self, generation: Option<u64>) -> Option<String> {
        loop {
            let changed = self.turn_changed.notified();
            {
                let active = self.active_turn.relock();
                let turns = self.app_server_turns.relock();
                if let Some(id) = active.as_ref()
                    && turns
                        .by_turn_id
                        .get(id)
                        .is_some_and(|bound| generation.is_none() || *bound == generation)
                {
                    return Some(id.clone());
                }
                if !turns
                    .pending_rpcs
                    .values()
                    .chain(&turns.pending_turns)
                    .any(|turn| generation.is_none() || turn.turn_gen == generation)
                {
                    return None;
                }
            }
            changed.await;
        }
    }

    fn send_interrupt(&self, turn_id: &str) {
        self.app_server_turns.relock().stopped_turn = Some(turn_id.to_owned());
        if let Some(thread) = self.thread_id() {
            let frame = app_server_turn_interrupt_frame(self.next_id(), &thread, Some(turn_id));
            let _ = self.send_app_server_frame(&frame);
        }
    }

    /// Stop: cancel pending requests, then interrupt the running turn by its
    /// id (`turn/interrupt` without `turnId` is refused with -32600 by 0.172.0). A turn whose id
    /// has not arrived yet is interrupted when it does.
    fn interrupt_app_server_turn(&self) {
        self.decline_server_requests();
        let active = self.active_turn.relock();
        self.app_server_turns.relock().stop_unnamed();
        let turn = active.clone();
        drop(active);
        if let Some(turn) = turn {
            self.send_interrupt(&turn);
        }
    }

    /// Ends the resources view's count of the leased server under this lane.
    fn forget_app_server_pid(&self) {
        drop(self.app_server_live.relock().take());
    }

    fn current_lease(&self) -> Option<Arc<CodexServerLease>> {
        self.app_server_lease.relock().clone()
    }

    fn next_id(&self) -> u64 {
        self.current_lease().map_or(1, |lease| lease.next_id())
    }

    fn enqueue_app_server_turn(&self, rpc_id: u64, turn_gen: Option<u64>, turn_id: Option<String>) {
        if let Some(lease) = self.current_lease() {
            lease.register_turn_rpc(rpc_id);
        }
        self.app_server_turns
            .relock()
            .enqueue(rpc_id, turn_gen, turn_id);
    }

    fn cancel_app_server_turn(&self, rpc_id: u64) {
        if let Some(lease) = self.current_lease() {
            lease.cancel_turn_rpc(rpc_id);
        }
        self.app_server_turns.relock().cancel_rpc(rpc_id);
    }

    /// Everything a raw `app-server` line routed to this lease means besides the parser's events:
    /// an approval request held for the person, a server-resolved request, `turn/started` /
    /// `turn/completed`, or a `turn/start` answer.
    fn observe_app_server_line(&self, raw_line: &str) -> Vec<(Option<u64>, AgentEvent)> {
        let Ok(value) = serde_json::from_str::<Value>(raw_line.trim()) else {
            return Vec::new();
        };
        let Some(obj) = value.as_object() else {
            return Vec::new();
        };
        if let Some(method) = obj.get("method").and_then(Value::as_str) {
            match obj.get("id").filter(|id| id.is_string() || id.is_number()) {
                Some(id) => self.on_server_request(id, method, obj.get("params")),
                None if method == "mcpServer/startupStatus/updated"
                    && value["params"]["name"] == "momo" =>
                {
                    match value["params"]["status"].as_str() {
                        Some("failed") => self.reconnect_momo.store(true, Ordering::SeqCst),
                        Some("ready") => self.reconnect_momo.store(false, Ordering::SeqCst),
                        _ => {}
                    }
                }
                None if method == "item/completed" => {
                    let item = &value["params"]["item"];
                    if item["type"] == "mcpToolCall"
                        && item["server"] == "momo"
                        && item["error"]["message"]
                            .as_str()
                            .is_some_and(|error| error.ends_with("Transport closed"))
                    {
                        self.reconnect_momo.store(true, Ordering::SeqCst);
                    }
                }
                None if method == "turn/started" => {
                    if let Some(turn) = obj
                        .get("params")
                        .and_then(Value::as_object)
                        .and_then(extract_turn_id_from_map)
                    {
                        self.note_turn(&turn, |turns| turns.take_stop_of_turn(&turn));
                    }
                }
                None if method == "turn/completed" => {
                    let mut active = self.active_turn.relock();
                    let ended = obj
                        .get("params")
                        .and_then(Value::as_object)
                        .and_then(extract_turn_id_from_map);
                    if ended.is_none() || *active == ended {
                        *active = None;
                    }
                }
                None if method == "serverRequest/resolved" => {
                    if let Some(id) = obj.get("params").and_then(|p| p.get("requestId")) {
                        self.server_requests.relock().remove(&codex_request_key(id));
                    }
                }
                None => {}
            }
            return Vec::new();
        }
        if let Some(rpc_id) = obj.get("id").and_then(Value::as_u64)
            && let Some(turn) = obj
                .get("result")
                .and_then(Value::as_object)
                .and_then(extract_turn_id_from_map)
        {
            self.note_turn(&turn, |turns| turns.take_stop_of_request(rpc_id));
        }
        let events = self.app_server_turns.relock().observe_raw_line(raw_line);
        self.turn_changed.notify_waiters();
        events
    }

    fn on_server_request(&self, id: &Value, method: &str, params: Option<&Value>) {
        let request = CodexServerRequest::classify(method, params);
        if request.approval_kind().is_some() {
            let key = codex_request_key(id);
            self.server_requests.relock().insert(
                key.clone(),
                PendingServerRequest {
                    id: id.clone(),
                    request,
                    params: params.cloned().unwrap_or(Value::Null),
                },
            );
            // A session whose model may use no tool (`SessionSpec::disable_tools`) refuses at once: nobody answers.
            if self.spec.disable_tools {
                let _ = self.answer_server_request(&key, &request.refusal_decision());
            }
        } else {
            if let Some(lease) = self.current_lease() {
                lease.clear_server_req(&codex_request_key(id));
            }
            let _ =
                self.send_app_server_frame(&app_server_refusal_frame(id.clone(), request, method));
        }
    }

    /// Sends the person's decision for one held approval. An id no longer held is no error.
    fn answer_server_request(
        &self,
        key: &str,
        decision: &ApprovalDecision,
    ) -> Result<(), AgentError> {
        let pending = self.server_requests.relock().remove(key);
        let Some(pending) = pending else {
            return Ok(());
        };
        if let Some(lease) = self.current_lease() {
            lease.clear_server_req(key);
        }
        let effective_decision = match decision {
            ApprovalDecision::AllowSession
                if !self.allows_session_grants()
                    || self.current_approval_mode() == ApprovalMode::ReadOnly =>
            {
                pending.request.refusal_decision()
            }
            ApprovalDecision::AllowOnce
                if self.current_approval_mode() == ApprovalMode::ReadOnly =>
            {
                pending.request.refusal_decision()
            }
            other => other.clone(),
        };
        self.send_app_server_frame(&app_server_approval_response_frame(
            pending.id,
            pending.request,
            &pending.params,
            &effective_decision,
        ))
    }

    /// Cancel every held approval when the user stops the turn or closes the session.
    fn decline_server_requests(&self) {
        let keys: Vec<String> = self.server_requests.relock().keys().cloned().collect();
        for key in keys {
            let _ = self.answer_server_request(&key, &ApprovalDecision::Cancelled);
        }
    }

    /// The shared server ended: clear this session's held approvals, lease slot, and active turn
    /// state (generation-fenced so an exiting old delivery task can never wipe a newly attached
    /// lease (#5)). Returns any unfinished turns `(turn_gen, turn_id)` needing `TurnFinished`.
    fn on_app_server_exit(&self, server_gen: u64) -> Vec<(Option<u64>, Option<String>)> {
        if self.app_server_gen.load(Ordering::SeqCst) != server_gen {
            return Vec::new();
        }
        let _ = self.app_server_lease.relock().take();
        self.forget_app_server_pid();
        *self.thread_id.relock() = None;
        *self.thread_user_mcp.relock() = None;
        self.server_requests.relock().clear();
        let active_turn_id = self.active_turn.relock().take();
        let unfinished = self
            .app_server_turns
            .relock()
            .drain_unfinished(active_turn_id);
        self.turn_changed.notify_waiters();
        unfinished
    }

    /// Detaches this session from its shared `codex app-server` lease without terminating sibling
    /// sessions on the same server. When `drain_server` is true (e.g. policy downgrade revoking
    /// in-memory session approvals), marks the server draining and awaits its shutdown if this
    /// session held its last lease. When `abort_as_interrupted` is true, emits `Interrupted` for
    /// any in-flight turns of this session so the lane never stays stuck in "working".
    async fn detach_app_server_and_wait(&self, drain_server: bool, abort_as_interrupted: bool) {
        self.decline_server_requests();
        self.interrupt_app_server_turn();
        // Take the lease BEFORE `on_app_server_exit` clears the slot so we can explicitly drain
        // the server (when requested) and wait for its shutdown if this was the last lease.
        let lease = self.app_server_lease.relock().take();
        // A saved thread can be resumed immediately by a new adapter. Codex
        // 0.177.3 keeps its exclusive writer even after thread/unsubscribe.
        // Retire this session's server, preserving any other active leases.
        let exclusive = self.cli_version.as_deref().is_some_and(|version| {
            momo_base::tailscale::compare_versions(version, "0.177.0")
                .is_some_and(|order| order.is_ge())
        });
        let drain_server = drain_server
            || (exclusive
                && self.thread_id().is_some()
                && self.journal.current_resume_handle().is_some());
        self.forget_app_server_pid();
        let my_gen = self.app_server_gen.load(Ordering::SeqCst);
        let aborted_turns = if abort_as_interrupted {
            self.on_app_server_exit(my_gen)
        } else {
            self.server_requests.relock().clear();
            let _ = self.active_turn.relock().take();
            self.app_server_turns.relock().forget_stops();
            Vec::new()
        };
        // Advance generation so the exiting delivery task never races with a subsequent attach.
        self.app_server_gen.fetch_add(1, Ordering::SeqCst);
        *self.thread_id.relock() = None;
        *self.thread_user_mcp.relock() = None;
        if let Some(lease) = lease {
            if drain_server {
                lease.drain_server();
                lease.release_and_wait_if_shutting_down().await;
            } else {
                let _ = lease.release();
            }
        }
        let task = self.app_server_task.relock().take();
        if let Some(handle) = task {
            let _ = handle.await;
        }
        for (aborted_gen, aborted_turn_id) in aborted_turns {
            let ev = AgentEvent::TurnFinished {
                turn_id: aborted_turn_id,
                reason: TurnFinishReason::Interrupted,
                resume_handle: self.journal.current_resume_handle().map(Box::new),
            };
            if let Err(error) = self.observe_event(&ev, aborted_gen) {
                let _ = self
                    .event_tx
                    .send((aborted_gen, AgentEvent::failed(&error)))
                    .await;
            }
            let _ = self.event_tx.send((aborted_gen, ev)).await;
        }
    }

    async fn cancel_exec_turn_and_wait(&self) {
        let _ = self.cancel_active_process();
        let task = self.exec_turn_task.relock().take();
        if let Some(handle) = task {
            let _ = handle.await;
        }
    }

    /// Sends one of Momo's requests over the leased shared server and waits for its answer.
    async fn app_server_request(&self, frame: Value) -> Result<Value, AgentError> {
        let lease = self.current_lease().ok_or(AgentError::SessionNotReady {
            state: SessionLifecycleState::Stopped,
        })?;
        lease.request(frame).await
    }

    async fn windows_sandbox_readiness(&self) -> Option<String> {
        let lease = self.current_lease()?;
        let answer = lease
            .request(json!({
                "jsonrpc": "2.0",
                "id": lease.next_id(),
                "method": "windowsSandbox/readiness",
            }))
            .await
            .ok()?;
        answer["status"].as_str().map(str::to_owned)
    }

    fn scratch_root(&self, policy: CodexThreadPolicy) -> Option<String> {
        if self.spec.hosted
            && !self.spec.bot_coordinator
            && policy == codex_thread_policy(ApprovalMode::AutoApprove)
        {
            self.spec
                .worker_scratch
                .as_ref()
                .filter(|s| s.valid())
                .map(|s| s.path())
        } else {
            None
        }
    }

    async fn configure_thread(
        &self,
        frame: &mut Value,
        lease: &CodexServerLease,
    ) -> Result<String, AgentError> {
        // Ask opens its real thread directly, without AutoApprove's exec preflight.
        // A new CODEX_HOME may not have a Windows sandbox yet. Configure only this
        // thread, leaving an existing installation and the user's config intact.
        let mode = self.current_approval_mode();
        if self.use_unelevated_sandbox(mode)
            || (mode == ApprovalMode::Ask
                && self.is_windows
                && self.windows_sandbox_readiness().await.as_deref() == Some("notConfigured"))
        {
            set_unelevated_sandbox(frame);
        }
        if let Some(root) = self.scratch_root(codex_thread_policy(mode)) {
            frame["params"]["config"]["sandbox_workspace_write"]["writable_roots"] = json!([root]);
        }
        let fingerprint =
            inject_momo_mcp_thread_config(frame, &self.spec, mode, self.cli_version.as_deref());
        if self.spec.bot_coordinator {
            let limits = super::codex_bot::mcp_limits(lease, &self.spec.cwd).await?;
            for (name, tools) in limits {
                frame["params"]["config"]["mcp_servers"][name]["disabled_tools"] = json!(tools);
            }
        }
        Ok(fingerprint)
    }

    /// Check every thread that can run a turn, including replacements for changed instructions.
    /// Ask can still use a read-only sandbox with its verified human reviewer. A narrower
    /// sandbox is a diagnostic there, not a failed turn or a reason to relax approvals.
    fn verify_live_thread(
        &self,
        result: &Value,
        policy: CodexThreadPolicy,
    ) -> Result<String, AgentError> {
        let (id, fit) =
            verify_thread_with_root(result, policy, self.scratch_root(policy).as_deref())?;
        if let SandboxFit::Narrower(reported) = fit {
            let version = self.cli_version.as_deref().unwrap_or("(version unknown)");
            if policy != codex_thread_policy(ApprovalMode::Ask) {
                return Err(AgentError::Provider {
                    status: None,
                    message: format!(
                        "Codex CLI {version} runs this tab's sandbox narrower than its mode on this computer; Momo will not run it with a different sandbox."
                    ),
                    retryable: false,
                });
            }
            eprintln!(
                "[codex] CLI {version} opened an Ask thread with a narrower sandbox: {reported}"
            );
        }
        *self.verified_full_thread.relock() =
            (policy == codex_thread_policy(ApprovalMode::FullAccess)).then(|| id.clone());
        Ok(id)
    }

    // Codex 0.180.0 cc8ab2ea derives a nonempty reason for every matched prompt
    // (core/src/exec_policy.rs). Recheck current host settings before accepting once.
    async fn accept_command_once(&self, line: &str) -> Option<()> {
        let frame: Value = serde_json::from_str(line).ok()?;
        let id = frame.get("id")?;
        let p = &frame["params"];
        let turn = p["turnId"].as_str()?;
        let lease = self.current_lease()?;
        if frame["method"] != "item/commandExecution/requestApproval"
            || !self.spec.cwd.is_absolute()
            || p["kind"] != "command"
            || p["environmentId"] != "local"
            || p["command"].as_str()?.trim().is_empty()
            || !p["availableDecisions"].is_array()
            || !offers(p, "accept")
            || !p["reason"].is_null()
            || !p["approvalId"].is_null()
            || !p["additionalPermissions"].is_null()
            || !p["networkApprovalContext"].is_null()
            || !p["proposedNetworkPolicyAmendments"].is_null()
            || !lease.own_command(id, p)
        {
            return None;
        }
        let config = lease.request(json!({"id":lease.next_id(),"method":"config/read",
            "params":{"cwd":self.spec.cwd,"includeLayers":true,"excludeOrigins":true}}));
        let managed =
            lease.request(json!({"id":lease.next_id(),"method":"configRequirements/read"}));
        let (config, managed) = tokio::join!(config, managed);
        let unmanaged = managed.is_ok_and(|m| m.get("requirements") == Some(&Value::Null));
        let config = config.ok().filter(|_| unmanaged);
        let scan = tokio::task::spawn_blocking(move || clear_command_rules(config?));
        let result = tokio::time::timeout(STEER_TIMEOUT, scan).await;
        if !lease.own_command(id, p) {
            return Some(()); // Resolved during lookup. Do not reopen its card.
        }
        let active = self.active_turn.relock();
        let stopped = self.app_server_turns.relock().stopped_turn.as_deref() == Some(turn);
        let decision = if stopped || active.as_deref() != Some(turn) {
            ApprovalDecision::Cancelled
        } else if self.verified_full_thread.relock().as_deref()? != p["threadId"].as_str()?
            || self.current_approval_mode() != ApprovalMode::FullAccess
        {
            return None;
        } else {
            result.ok()?.ok()??;
            ApprovalDecision::AllowOnce
        };
        let kind = CodexServerRequest::CommandApproval;
        let answer = app_server_approval_response_frame(id.clone(), kind, p, &decision);
        lease.send_frame(&answer).ok()?;
        lease.clear_server_req(&codex_request_key(id));
        Some(())
    }

    /// A persisted digest alone cannot prove the provider still has this turn.
    fn last_uncompacted_turn(result: &Value) -> Option<&str> {
        let turn = result["thread"]["turns"].as_array()?.last()?;
        let items = turn["items"].as_array()?;
        if turn["status"] != "completed"
            || !items.iter().any(|item| item["type"] == "userMessage")
            || items
                .iter()
                .any(|item| item["type"].as_str().is_none_or(is_compaction_item))
        {
            return None;
        }
        turn["id"].as_str()
    }

    /// Opens (`thread/start`) or resumes (`thread/resume`) this session's thread on the leased
    /// shared `codex app-server` under the session's policy, checked against the server's reply.
    async fn open_app_server_thread(self: &Arc<Self>) -> Result<Option<ResumeHandle>, AgentError> {
        let lease = self.current_lease().ok_or(AgentError::SessionNotReady {
            state: SessionLifecycleState::Stopped,
        })?;
        let policy = codex_thread_policy(self.current_approval_mode());
        let instructions = self
            .spec
            .system_prompt
            .as_deref()
            .filter(|text| !text.is_empty());
        let existing_resume = self
            .journal
            .current_resume_handle()
            .or_else(|| self.spec.resume.clone());
        let thread = AppServerThread {
            cwd: &self.spec.cwd,
            model: self.spec.model.as_deref(),
            policy,
            developer_instructions: instructions,
            ephemeral: self.spec.ephemeral,
            service_tier: self.spec.speed.openai_service_tier(),
        };
        let mut frame = match existing_resume.as_ref() {
            Some(handle) => {
                // Pre-bind before `thread/resume` so early notifications route to this lease.
                lease.bind_thread(&handle.native_id);
                app_server_thread_resume_frame(lease.next_id(), &handle.native_id, &thread)
            }
            None => app_server_thread_start_frame(lease.next_id(), &thread),
        };
        let user_mcp = self.configure_thread(&mut frame, &lease).await?;
        let result = lease.request(frame).await?;
        let thread_id = self.verify_live_thread(&result, policy)?;
        if let Some(handle) = existing_resume.as_ref()
            && handle.native_id != thread_id
        {
            return Err(AgentError::Protocol {
                message: format!(
                    "codex app-server resumed thread {thread_id} instead of {}",
                    handle.native_id
                ),
            });
        }
        lease.bind_thread(&thread_id);
        *self.thread_id.relock() = Some(thread_id);
        *self.thread_user_mcp.relock() = Some(user_mcp);
        self.read_compact_limit(lease);
        // codex-cli 0.173.0 answers `thread/resume` without applying changed `developerInstructions`: only a new
        // thread is known to hold them, and a resumed one gets them with its next turn's message.
        self.journal
            .instructions
            .relock()
            .opened(instructions.filter(|_| existing_resume.is_none()));
        let handle = existing_resume;
        if let Some(handle) = &handle {
            self.set_resume_handle(handle.clone())?;
            if handle.is_worker()
                && handle.account_id() == self.spec.account_id.as_deref()
                && let Some(turn) = Self::last_uncompacted_turn(&result)
                && let Some(digest) = self.journal.transcript().codex_instructions(turn)
            {
                self.journal.instructions.relock().restore(digest);
            }
        }
        Ok(handle)
    }

    /// Learns when the thread will compact by itself. Nothing waits for it.
    fn read_compact_limit(self: &Arc<Self>, lease: Arc<CodexServerLease>) {
        let runtime = Arc::clone(self);
        tokio::spawn(async move {
            let answer = lease
                .request(json!({
                    "jsonrpc": "2.0",
                    "id": lease.next_id(),
                    "method": "config/read",
                    "params": {"cwd": runtime.spec.cwd},
                }))
                .await;
            *runtime.compact_limit.relock() = answer
                .ok()
                .and_then(|answer| compact_limit(&answer["config"]));
        });
    }

    /// Open an unused thread with the initial developer instructions. Return true
    /// for an existing rollout, where updates must travel in the turn instead.
    async fn instruct_app_server_thread(&self, text: &str) -> Result<bool, AgentError> {
        if self.journal.current_resume_handle().is_some() {
            return Ok(true);
        }
        if self.journal.instructions.relock().holds_rules(text) {
            return Ok(false);
        }
        let lease = self.current_lease().ok_or(AgentError::SessionNotReady {
            state: SessionLifecycleState::Stopped,
        })?;
        let policy = codex_thread_policy(self.current_approval_mode());
        let thread = AppServerThread {
            cwd: &self.spec.cwd,
            model: self.spec.model.as_deref(),
            policy,
            developer_instructions: Some(text),
            ephemeral: self.spec.ephemeral,
            service_tier: self.spec.speed.openai_service_tier(),
        };
        let mut frame = app_server_thread_start_frame(lease.next_id(), &thread);
        let user_mcp = self.configure_thread(&mut frame, &lease).await?;
        let result = lease.request(frame).await?;
        let thread_id = self.verify_live_thread(&result, policy)?;
        *self.thread_user_mcp.relock() = Some(user_mcp);
        let prev_thread = self.thread_id();
        if let Some(old) = prev_thread.as_deref()
            && old != thread_id
        {
            lease.unbind_thread(old);
        }
        lease.bind_thread(&thread_id);
        *self.thread_id.relock() = Some(thread_id);
        Ok(false)
    }

    /// Whether the person's MCP servers differ from the ones the open `app-server` thread holds. No open thread: no.
    fn thread_user_mcp_changed(&self) -> bool {
        let opened = self.thread_user_mcp.relock().clone();
        opened.is_some_and(|opened| opened != codex_user_mcp(&self.spec).fingerprint())
    }

    fn use_unelevated_sandbox(&self, mode: ApprovalMode) -> bool {
        mode == ApprovalMode::AutoApprove && self.unelevated_sandbox.load(Ordering::SeqCst)
    }

    fn exec_command(
        &self,
        input: &TurnInput,
        resume_id: Option<&str>,
        instructions: Option<&InstructionsProfile>,
    ) -> Result<CliCommandSpec, AgentError> {
        let mut spec = self.spec.clone();
        spec.approval_mode = self.current_approval_mode();
        let mut cmd = build_codex_exec_command(
            self.binary.clone(),
            &spec,
            input,
            resume_id,
            self.is_windows,
            instructions,
        )?;
        if input.permission_scope.is_none() && self.use_unelevated_sandbox(spec.approval_mode) {
            // Parent options must precede `resume`.
            cmd.args.splice(
                1..1,
                ["-c".to_owned(), "windows.sandbox=unelevated".to_owned()],
            );
        }
        Ok(cmd)
    }

    /// Probe an ephemeral thread (no model call or rollout). Only an unconfigured Windows
    /// sandbox gets a second attempt using Codex's restricted-token implementation. Require
    /// the same project-only write policy before carrying that setting into real turns.
    async fn probe_workspace_sandbox(&self) -> Result<bool, AgentError> {
        let policy = codex_thread_policy(ApprovalMode::AutoApprove);
        let thread = AppServerThread {
            cwd: &self.spec.cwd,
            model: self.spec.model.as_deref(),
            policy,
            developer_instructions: None,
            ephemeral: true,
            service_tier: None,
        };
        let probe = |unelevated: bool| async move {
            let mut frame = app_server_thread_start_frame(self.next_id(), &thread);
            if unelevated {
                set_unelevated_sandbox(&mut frame);
            }
            let result = self.app_server_request(frame).await?;
            verify_thread_policy(&result, policy).map(|(_, fit)| fit)
        };
        let SandboxFit::Narrower(reported) = probe(false).await? else {
            return Ok(false);
        };
        let readiness = self.windows_sandbox_readiness().await;
        let retry = self.is_windows && readiness.as_deref() == Some("notConfigured");
        if retry && probe(true).await? == SandboxFit::Exact {
            return Ok(true);
        }
        let sandbox = serde_json::from_str::<Value>(&reported)
            .ok()
            .and_then(|value| value["type"].as_str().map(str::to_owned))
            .unwrap_or(reported);
        let windows = readiness
            .map(|status| format!(" (Codex's Windows sandbox: {status})"))
            .unwrap_or_default();
        Err(AgentError::Provider {
            status: None,
            message: format!(
                "Auto-approve cannot run on this computer: Codex CLI {} runs the project-folder sandbox as {sandbox}{windows}. Codex could not enable project-folder writes.",
                self.cli_version.as_deref().unwrap_or("(version unknown)")
            ),
            retryable: false,
        })
    }

    fn resolve_app_server_turn_gen(&self, raw_line: &str, event: &AgentEvent) -> Option<u64> {
        let generation = self
            .app_server_turns
            .relock()
            .resolve_event(raw_line, event);
        if matches!(
            event,
            AgentEvent::TurnStarted { .. } | AgentEvent::TurnFinished { .. }
        ) {
            self.turn_changed.notify_waiters();
        }
        generation
    }

    fn exit_app_server_turn_gen(&self) -> Option<u64> {
        self.app_server_turns.relock().exit_turn_gen()
    }

    fn cancel_active_process(&self) -> bool {
        self.active_cancel.cancel()
    }

    fn send_app_server_frame(&self, frame: &Value) -> Result<(), AgentError> {
        let lease = self.current_lease().ok_or(AgentError::SessionNotReady {
            state: SessionLifecycleState::Stopped,
        })?;
        lease.send_frame(frame)
    }

    fn set_resume_handle(&self, handle: ResumeHandle) -> Result<(), AgentError> {
        self.journal.bind_resume_handle(&self.spec, handle)
    }

    /// Records one event of the turn of generation `turn_gen` (a replaced turn's records nothing).
    fn observe_event(&self, event: &AgentEvent, turn_gen: Option<u64>) -> Result<(), AgentError> {
        self.journal.observe_event(event, turn_gen)
    }

    /// The error event for a CLI that exited non-zero (see [`describe_codex_exit`]).
    fn exit_error(
        &self,
        cli_name: &str,
        status: std::process::ExitStatus,
        stderr_tail: &str,
    ) -> AgentEvent {
        let (code, message) =
            describe_codex_exit(cli_name, self.cli_version.as_deref(), status, stderr_tail);
        AgentEvent::Error {
            code: code.to_owned(),
            message,
            retryable: false,
        }
    }
}

/// Reads the installed CLI's version for the parser-rejection message.
async fn probe_codex_version(
    binary: &Path,
    is_windows: bool,
    env: &std::collections::BTreeMap<String, String>,
) -> Option<String> {
    let spec = CliCommandSpec::new(
        binary.to_path_buf(),
        vec!["--version".to_owned()],
        is_windows,
    );
    run_version_probe(&spec, env, VERSION_PROBE_TIMEOUT)
        .await
        .ok()
        .flatten()
        .as_deref()
        .and_then(parse_codex_version)
}

/// Concrete [`AgentAdapter`] driving Codex CLI: shared multiplexed `codex app-server` for Ask
/// (or when configured as `AppServer`), `exec --json` for the other modes.
pub struct CodexCliAdapter {
    mode: CodexTransportMode,
    binary: CliBinary,
    journal_store: Option<Arc<JournalStore>>,
    app_server_io: CodexAppServerIo,
    shared_pool: Arc<CodexSharedServerPool>,
    sessions: Sessions<CodexSessionRuntime>,
}

impl Default for CodexCliAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl CodexCliAdapter {
    pub fn new() -> Self {
        let idle_timeout = super::shared_server::DEFAULT_SHARED_SERVER_IDLE_TIMEOUT;
        let app_server_io = CodexAppServerIo::Spawn;
        let shared_pool = CodexSharedServerPool::new(app_server_io.clone(), idle_timeout);
        Self {
            mode: CodexTransportMode::ExecJson,
            binary: CliBinary::Host,
            journal_store: None,
            app_server_io,
            shared_pool,
            sessions: Sessions::default(),
        }
    }

    /// Configures the idle auto-shutdown timeout for shared `codex app-server` processes after
    /// their last lease is released (defaults to 60 s; injectable for deterministic tests).
    pub fn with_idle_timeout(mut self, timeout: Duration) -> Self {
        self.shared_pool = CodexSharedServerPool::new(self.app_server_io.clone(), timeout);
        self
    }

    /// Marks any active shared `codex app-server` bound to `account_id` as draining.
    pub fn drain_account(&self, account_id: &str) {
        self.shared_pool.drain_account(account_id);
    }

    /// Bumps the adapter's pool revision and drains all active shared `codex app-server`s.
    pub fn bump_revision(&self) -> u64 {
        self.shared_pool.bump_revision_and_drain_all()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn shared_pool_stats(&self) -> (usize, usize) {
        self.shared_pool.stats()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn session_server_id(&self, session: &AgentSession) -> Option<u64> {
        lookup_session(&self.sessions, session)
            .ok()
            .and_then(|rt| rt.current_lease())
            .map(|lease| lease.server_id())
    }

    /// Runs `app-server` sessions against an in-process server reached through `connect`.
    #[cfg(test)]
    fn with_loopback_app_server(
        mut self,
        connect: impl Fn() -> tokio::io::DuplexStream + Send + Sync + 'static,
    ) -> Self {
        self.app_server_io = CodexAppServerIo::Loopback(Arc::new(connect));
        self.shared_pool =
            CodexSharedServerPool::new(self.app_server_io.clone(), self.shared_pool.idle_timeout);
        self
    }

    pub fn with_mode(mut self, mode: CodexTransportMode) -> Self {
        self.mode = mode;
        self
    }

    pub fn with_binary(binary: impl Into<PathBuf>) -> Self {
        Self {
            binary: CliBinary::Path(binary.into()),
            ..Self::new()
        }
    }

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

    pub fn mode(&self) -> CodexTransportMode {
        self.mode
    }

    /// The transport a session in `approval` runs on: Ask always on `app-server`, the only
    /// transport that can put a request to the person.
    pub fn transport_for(&self, approval: ApprovalMode) -> CodexTransportMode {
        match approval {
            ApprovalMode::Ask => CodexTransportMode::AppServer,
            _ => self.mode,
        }
    }

    fn session_transport(&self, spec: &SessionSpec, approval: ApprovalMode) -> CodexTransportMode {
        // A tab needs an open input channel even when the approval policy never asks.
        // A bot's ordinary chat is interactive too. Its scoped wake-ups select
        // the per-invocation read-only sandbox in send_turn.
        if spec.hosted && !spec.ephemeral && !spec.disable_tools {
            CodexTransportMode::AppServer
        } else {
            self.transport_for(approval)
        }
    }

    fn capabilities_for(mode: CodexTransportMode) -> AgentCapabilities {
        let mut caps = AgentCapabilities::provider_cli(ProviderCliKind::Codex);
        if mode == CodexTransportMode::ExecJson {
            caps.mid_turn_steer = false;
        }
        caps
    }
}

/// Acquires a lease from `pool` for `runtime` and starts its isolated per-session delivery task.
async fn acquire_and_attach_app_server(
    runtime: &Arc<CodexSessionRuntime>,
    pool: &Arc<CodexSharedServerPool>,
) -> Result<Option<u32>, AgentError> {
    let key = CodexServerKey::from_spec(
        runtime.binary.clone(),
        runtime.is_windows,
        &runtime.spec,
        pool.pool_revision(),
    );
    let lease = pool.acquire(key, runtime.cli_version.clone()).await?;
    let pid = lease.pid();
    attach_app_server_lease(runtime, lease);
    Ok(pid)
}

/// Attaches a leased shared `codex app-server` channel to `runtime`, running its own
/// [`CodexStreamParser`] and journal updates on an isolated per-session delivery task so one slow
/// session never blocks sibling leases on the shared stdout reader.
fn attach_app_server_lease(runtime: &Arc<CodexSessionRuntime>, lease: Arc<CodexServerLease>) {
    let my_server_gen = runtime.app_server_gen.fetch_add(1, Ordering::SeqCst) + 1;
    *runtime.verified_full_thread.relock() = None;
    runtime.app_server_turns.relock().stopped_turn = None;
    let queue = lease.queue();
    *runtime.app_server_live.relock() = Some(crate::procs::live_cli::register(
        &runtime.spec.session_id,
        lease.pid(),
    ));
    runtime.reconnect_momo.store(false, Ordering::SeqCst);
    *runtime.app_server_lease.relock() = Some(lease);

    // A cancelled start or sandbox probe has no session to call stop on. The
    // delivery task must not keep its own lease alive while waiting for input.
    let owner = Arc::downgrade(runtime);
    let mut parser =
        CodexStreamParser::from_usage_baseline(runtime.journal.transcript().usage_baseline());
    let tx_bg = runtime.event_tx.clone();
    let task_handle = tokio::spawn(async move {
        let mut bot_approvals = super::codex_bot::BotApprovals::default();
        let mut synced_resume_id: Option<String> = None;

        while let Some(item) = queue.recv().await {
            let Some(runtime_bg) = owner.upgrade() else {
                break;
            };
            match item {
                CodexLeaseEvent::Line(line) => {
                    if queue.take_overflowed() {
                        let _ = tx_bg
                            .send((
                                runtime_bg.exit_app_server_turn_gen(),
                                AgentEvent::Error {
                                    code: "codex_stream_backpressure".to_owned(),
                                    message: "Codex stream consumer fell behind; some streaming deltas were skipped.".to_owned(),
                                    retryable: false,
                                },
                            ))
                            .await;
                    }
                    let settled = if runtime_bg.spec.bot_coordinator {
                        bot_approvals.refusal(&runtime_bg.spec.cwd, &line)
                    } else if runtime_bg.current_approval_mode() == ApprovalMode::FullAccess {
                        if line.contains("item/commandExecution/requestApproval")
                            && runtime_bg.accept_command_once(&line).await.is_some()
                        {
                            continue;
                        }
                        full_access_mcp_accept(&line)
                    } else {
                        None
                    };
                    if let Some((id, frame)) = settled {
                        if let Some(lease) = runtime_bg.current_lease() {
                            lease.clear_server_req(&codex_request_key(&id));
                        }
                        let _ = runtime_bg.send_app_server_frame(&frame);
                        continue;
                    }
                    for (event_gen, mut event) in runtime_bg.observe_app_server_line(&line) {
                        if let AgentEvent::TurnFinished {
                            resume_handle: handle @ None,
                            ..
                        } = &mut event
                        {
                            *handle = parser
                                .resume_handle()
                                .or_else(|| runtime_bg.journal.current_resume_handle())
                                .map(Box::new);
                        }
                        if let Err(error) = runtime_bg.observe_event(&event, event_gen) {
                            let _ = tx_bg.send((event_gen, AgentEvent::failed(&error))).await;
                        }
                        if tx_bg.send((event_gen, event)).await.is_err() {
                            return;
                        }
                    }
                    match parser.parse_line(&line) {
                        Ok(events) => {
                            if let Some(handle) = parser.resume_handle()
                                && synced_resume_id.as_deref() != Some(handle.native_id.as_str())
                            {
                                synced_resume_id = Some(handle.native_id.clone());
                                if let Err(error) = runtime_bg.set_resume_handle(handle) {
                                    let _ = tx_bg.send((None, AgentEvent::failed(&error))).await;
                                }
                            }
                            // A first total without a last call establishes a baseline but
                            // produces no billable event to flush it.
                            if events.is_empty()
                                && let Some((id, total)) = parser.changed_total()
                            {
                                let turn_id = extract_turn_id_from_line(&line);
                                let generation = runtime_bg
                                    .app_server_turns
                                    .relock()
                                    .usage_generation(turn_id.as_deref());
                                let result = {
                                    let mut journal = runtime_bg.journal.transcript();
                                    journal.set_usage_baseline(id, total.clone(), generation);
                                    journal.flush_to_disk()
                                };
                                if let Err(error) = result {
                                    let _ =
                                        tx_bg.send((generation, AgentEvent::failed(&error))).await;
                                }
                            }
                            for mut event in events {
                                if let AgentEvent::Usage { usage } = &mut event
                                    && let Some(window) = usage.context_window
                                {
                                    usage.compact_at = runtime_bg
                                        .compact_limit
                                        .relock()
                                        .map(|limit| compaction_point(window, limit));
                                }
                                let event_gen =
                                    runtime_bg.resolve_app_server_turn_gen(&line, &event);
                                if let Some((id, total)) = parser.changed_total() {
                                    runtime_bg.journal.transcript().set_usage_baseline(
                                        id,
                                        total.clone(),
                                        event_gen,
                                    );
                                }
                                if let Err(error) = runtime_bg.observe_event(&event, event_gen) {
                                    let _ =
                                        tx_bg.send((event_gen, AgentEvent::failed(&error))).await;
                                }
                                if tx_bg.send((event_gen, event)).await.is_err() {
                                    return;
                                }
                            }
                        }
                        Err(error) => {
                            let err_event = AgentEvent::failed(&error);
                            let event_gen =
                                runtime_bg.resolve_app_server_turn_gen(&line, &err_event);
                            let _ = tx_bg.send((event_gen, err_event)).await;
                        }
                    }
                }
                CodexLeaseEvent::ServerExited { exit_event } => {
                    let exit_gen = runtime_bg.exit_app_server_turn_gen();
                    let aborted_turns = runtime_bg.on_app_server_exit(my_server_gen);
                    if let Some(handle) = parser.resume_handle()
                        && let Err(error) = runtime_bg.set_resume_handle(handle)
                    {
                        let _ = tx_bg.send((exit_gen, AgentEvent::failed(&error))).await;
                    }
                    if aborted_turns.is_empty()
                        && let Some(event) = exit_event.as_ref()
                    {
                        let _ = tx_bg.send((exit_gen, event.clone())).await;
                    }
                    for (aborted_gen, aborted_turn_id) in aborted_turns {
                        let error = exit_event.clone().unwrap_or_else(|| AgentEvent::Error {
                            code: "codex_server_ended".to_owned(),
                            message: "Codex app-server ended before the turn finished.".to_owned(),
                            retryable: false,
                        });
                        let _ = tx_bg.send((aborted_gen, error)).await;
                        let ev = AgentEvent::TurnFinished {
                            turn_id: aborted_turn_id,
                            reason: TurnFinishReason::Error,
                            resume_handle: runtime_bg.journal.current_resume_handle().map(Box::new),
                        };
                        if let Err(error) = runtime_bg.observe_event(&ev, aborted_gen) {
                            let _ = tx_bg.send((aborted_gen, AgentEvent::failed(&error))).await;
                        }
                        let _ = tx_bg.send((aborted_gen, ev)).await;
                    }
                    break;
                }
            }
        }
    });
    *runtime.app_server_task.relock() = Some(task_handle);
}

/// The limit a Codex `config` sets for its own compaction, `u64::MAX` where it sets none. `None` where the limit is
/// charged against a part of the context only, which no occupancy can be compared with.
fn compact_limit(config: &Value) -> Option<u64> {
    let config = config.as_object()?;
    let scope = config.get("model_auto_compact_token_limit_scope");
    if !scope.is_none_or(|scope| scope.is_null() || scope == "total") {
        return None;
    }
    let limit = config.get("model_auto_compact_token_limit");
    Some(limit.and_then(Value::as_u64).unwrap_or(u64::MAX))
}

/// Where Codex compacts a thread by itself. It sends no such number: this is `ModelInfo::auto_compact_token_limit` of
/// codex-rs 0.180.0, the config's limit within 90% of the model's window, of which Codex reports 95%.
fn compaction_point(reported_window: u64, limit: u64) -> u64 {
    limit.min(reported_window.saturating_mul(90) / 95)
}

fn set_unelevated_sandbox(frame: &mut Value) {
    frame["params"]["config"]["windows"]["sandbox"] = json!("unelevated");
}

/// Verify the effective workspace policy at start, cold resume and when switching to AutoApprove.
async fn check_auto_approve_sandbox(
    runtime: &CodexSessionRuntime,
    shared_pool: &Arc<CodexSharedServerPool>,
) -> Result<(), AgentError> {
    let mut spec = runtime.spec.clone();
    spec.resume = None;
    let (tx, _rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
    let probe = Arc::new(CodexSessionRuntime::new(
        spec,
        runtime.binary.clone(),
        runtime.is_windows,
        CodexTransportMode::AppServer,
        runtime.cli_version.clone(),
        tx,
        CliTranscriptJournal::open(
            BackendId::ProviderCli(ProviderCliKind::Codex),
            runtime.spec.cwd.clone(),
            None,
            None,
            None,
        )?,
    ));
    acquire_and_attach_app_server(&probe, shared_pool).await?;
    let checked = probe.probe_workspace_sandbox().await;
    probe.detach_app_server_and_wait(false, false).await;
    runtime.unelevated_sandbox.store(checked?, Ordering::SeqCst);
    Ok(())
}

impl AgentAdapter for CodexCliAdapter {
    fn id(&self) -> BackendId {
        BackendId::ProviderCli(ProviderCliKind::Codex)
    }

    fn capabilities(&self) -> AgentCapabilities {
        Self::capabilities_for(self.mode)
    }

    fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
        let report = self.binary.installed(self.id());
        Box::pin(async move { report })
    }

    fn start(&self, mut spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
        spec.approval_mode = coordinator_mode(&spec, spec.approval_mode);
        let resolved = self.binary.resolve(self.id());
        let injected = !matches!(self.binary, CliBinary::Host);
        let backend = self.id();
        let mode = self.session_transport(&spec, spec.approval_mode);
        let caps = Self::capabilities_for(mode);
        let sessions = Arc::clone(&self.sessions);
        // An ephemeral session (`SessionSpec::ephemeral`) leaves no journal of Momo's behind.
        let journal_store = self.journal_store.clone().filter(|_| !spec.ephemeral);
        let shared_pool = Arc::clone(&self.shared_pool);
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
            // Fail closed on invalid isolated_env / unisolated account_id before spawning: every spawn of this session
            // (the version probe, the app-server, each exec turn) runs with the account's isolated env.
            spec.env = resolve_effective_cli_env(backend, &spec)?;
            let cli_version = probe_codex_version(&binary, is_windows, &spec.env).await;
            let (tx, rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
            // R7 P1-5: Never pass a profile-private Codex `threadId` from another account's
            // `CODEX_HOME` (which fails with `no rollout found`); start a fresh thread on the target profile.
            spec.resume = spec
                .resume
                .take()
                .filter(|h| h.compatible_with_account(spec.account_id.as_deref()));
            if spec.hosted && spec.resume.is_none() && journal_store.is_some() {
                let mut pending = crate::agent::journal::new_pending_handle(backend)?;
                if let Some(account) = &spec.account_id {
                    pending.set_account_id(account.clone());
                }
                spec.resume = Some(pending);
            }
            let session_id = spec.session_id.clone();
            let transcript =
                super::open_cli_transcript(backend, &mut spec, journal_store, None).await?;
            // The pending id belongs to Momo's journal until Codex starts its first thread.
            let pending = spec
                .resume
                .take_if(|h| crate::agent::journal::is_pending_native_id(&h.native_id));
            let runtime = Arc::new(CodexSessionRuntime::new(
                spec,
                binary,
                is_windows,
                mode,
                cli_version,
                tx.clone(),
                transcript,
            ));
            *runtime.cli_hold.relock() = cli_hold;

            if runtime.spec.approval_mode == ApprovalMode::AutoApprove {
                check_auto_approve_sandbox(&runtime, &shared_pool).await?;
            }

            let mut pid = None;
            let mut handle = runtime.spec.resume.clone();
            if mode == CodexTransportMode::AppServer {
                pid = acquire_and_attach_app_server(&runtime, &shared_pool).await?;
                match runtime.open_app_server_thread().await {
                    Ok(opened) => handle = opened,
                    Err(error) => {
                        runtime.detach_app_server_and_wait(false, false).await;
                        return Err(error);
                    }
                }
            }

            // No journal for a replacement rejected by the sandbox or thread handshake.
            // Persist before publishing the handle so a restart before the first send is safe.
            let seeded = runtime
                .journal
                .transcript()
                .seed_handoff(&runtime.spec.initial_history);
            if let Err(error) = seeded {
                runtime.detach_app_server_and_wait(true, false).await;
                return Err(error);
            }
            let mut session = AgentSession::new_tagged(session_id, backend, caps, rx);
            if let Some(child_pid) = pid {
                session = session.with_pid(child_pid);
            }
            if let Some(handle) = handle.or(pending) {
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
        let shared_pool = Arc::clone(&self.shared_pool);
        Box::pin(async move {
            crate::agent::attachments::validate(backend, &input.attachments)?;
            let runtime = runtime?;
            // Memory upkeep has a narrower policy and no user MCP servers. Detach the
            // writable thread before exec resumes its rollout. The next ordinary turn
            // reopens it through the same checked lease path as crash recovery.
            let transport_mode = if input.permission_scope.is_some()
                && runtime.spec.bot_coordinator
                && runtime.current_approval_mode() != ApprovalMode::Ask
            {
                if runtime.current_lease().is_some() {
                    runtime.detach_app_server_and_wait(true, false).await;
                }
                CodexTransportMode::ExecJson
            } else {
                runtime.current_transport_mode()
            };
            if input.compact.is_some() {
                // `codex exec` has no such command.
                if transport_mode != CodexTransportMode::AppServer {
                    return Err(AgentError::UnsupportedCapability {
                        backend,
                        capability: "compact".to_owned(),
                    });
                }
                // Codex would pay for a summary of an empty thread.
                if runtime.journal.current_resume_handle().is_none() {
                    super::finish_uncompacted(&runtime.event_tx, input.turn_gen, input.turn_id)
                        .await;
                    return Ok(());
                }
            }
            // Crash recovery: if the shared `codex app-server` exited between turns, transparently
            // lease a fresh server from the pool and re-open / resume this session's thread.
            // The same when the person's MCP servers changed since the thread was opened (one added, signed in to or
            // refreshed): a loaded thread keeps the servers it was opened with, so the server is drained and the
            // thread resumed on a fresh one with them (#186).
            let mcp_changed = transport_mode == CodexTransportMode::AppServer
                && (runtime.thread_user_mcp_changed()
                    || (crate::agent::lease::mcp_cli(&runtime.spec).is_some()
                        && runtime.reconnect_momo.load(Ordering::SeqCst)));
            if transport_mode == CodexTransportMode::AppServer
                && (mcp_changed
                    || runtime
                        .current_lease()
                        .is_none_or(|lease| !lease.is_alive()))
            {
                runtime.detach_app_server_and_wait(mcp_changed, false).await;
                acquire_and_attach_app_server(&runtime, &shared_pool).await?;
                if let Err(err) = runtime.open_app_server_thread().await {
                    runtime.detach_app_server_and_wait(false, false).await;
                    return Err(err);
                }
            }
            // A thread of `app-server` takes its instructions when it is opened, none per turn: a new thread is opened
            // with this turn's first, and a resumed one gets them ahead of this turn's message
            // (`instruct_app_server_thread`). Never run without them.
            let system = input
                .system_prompt
                .as_deref()
                .filter(|text| !text.is_empty());
            let resumed = match system {
                Some(text) if transport_mode == CodexTransportMode::AppServer => {
                    runtime.instruct_app_server_thread(text).await?
                }
                _ => false,
            };
            let my_gen = input.turn_gen;
            runtime.journal.record_user(&input)?;
            let launched = async {
                if input.compact.is_some() {
                    let thread_id = runtime.thread_id().ok_or(AgentError::SessionNotReady {
                        state: SessionLifecycleState::Starting,
                    })?;
                    let rpc_id = runtime.next_id();
                    let frame = app_server_compact_frame(rpc_id, &thread_id);
                    runtime.enqueue_app_server_turn(rpc_id, my_gen, input.turn_id.clone());
                    return runtime
                        .send_app_server_frame(&frame)
                        .inspect_err(|_| runtime.cancel_app_server_turn(rpc_id));
                }
                let handoff = std::mem::take(&mut *runtime.pending_handoff_history.relock());
                let effective_prompt = runtime.journal.handoff_prompt(&handoff, &input.prompt);
                if transport_mode == CodexTransportMode::AppServer {
                    // The thread keeps the policy it was opened with: a turn held to reading never runs on it.
                    if input.permission_scope.is_some() {
                        runtime.restore_handoff(handoff);
                        return Err(AgentError::UnsupportedCapability {
                            backend,
                            capability: "memory_upkeep".to_owned(),
                        });
                    }
                    let Some(thread_id) = runtime.thread_id() else {
                        runtime.restore_handoff(handoff);
                        return Err(AgentError::SessionNotReady {
                            state: SessionLifecycleState::Starting,
                        });
                    };
                    let rpc_id = runtime.next_id();
                    let mut message = runtime.journal.instructions.relock().message(
                        system,
                        resumed,
                        &input,
                        effective_prompt,
                    );
                    super::context_compiler::TurnReference::current().append(&mut message);
                    // Codex keeps turn overrides on the thread. Restore the session choices
                    // when the next request has no override, just like a fresh exec process.
                    let frame = app_server_turn_start_frame(
                        rpc_id,
                        &thread_id,
                        &message,
                        &input.attachments,
                        runtime
                            .spec
                            .effective_model(input.model_override.as_deref()),
                        Some(runtime.spec.effective_speed(Some(&input))),
                        input.effort.as_deref(),
                    );
                    runtime.enqueue_app_server_turn(rpc_id, my_gen, input.turn_id.clone());
                    if let Err(err) = runtime.send_app_server_frame(&frame) {
                        runtime.journal.instructions.relock().cancel();
                        runtime.cancel_app_server_turn(rpc_id);
                        runtime.restore_handoff(handoff);
                        return Err(err);
                    }
                    return Ok(());
                }

                let resume_id = runtime
                    .journal
                    .current_resume_handle()
                    .map(|handle| handle.native_id);
                let effective_env = resolve_effective_cli_env(backend, &runtime.spec)?;
                let instructions = match system.filter(|_| resume_id.is_none()) {
                    Some(text) => Some(
                        codex_home(&effective_env)
                            .ok_or_else(|| AgentError::SpawnFailed {
                                message: "no Codex home for the turn's instructions".to_owned(),
                            })
                            .and_then(|home| Ok(InstructionsProfile::write(&home, text)?))?,
                    ),
                    None => None,
                };
                let mut cmd_spec =
                    runtime.exec_command(&input, resume_id.as_deref(), instructions.as_ref())?;
                let mut effective_prompt = runtime.journal.instructions.relock().message(
                    system,
                    resume_id.is_some(),
                    &input,
                    effective_prompt,
                );
                let images = exec_images(&mut cmd_spec, &effective_prompt, &input.attachments)
                    .map_err(|err| AgentError::SpawnFailed {
                        message: format!("preparing Codex image files: {err}"),
                    })?;
                // The person's omp MCP servers: settings after `exec` (beside Momo's), their values in the process's
                // environment, never on the command line.
                let (mut user_mcp_args, user_mcp_env) = codex_exec_user_mcp(
                    &runtime.spec,
                    &input,
                    &effective_env,
                    runtime.cli_version.as_deref(),
                );
                if runtime.spec.bot_coordinator
                    && input.permission_scope.is_none()
                    && !runtime.spec.disable_tools
                {
                    let key = CodexServerKey::from_spec(
                        runtime.binary.clone(),
                        runtime.is_windows,
                        &runtime.spec,
                        shared_pool.pool_revision(),
                    );
                    let lease = shared_pool
                        .acquire(key, runtime.cli_version.clone())
                        .await?;
                    let limits = super::codex_bot::mcp_limits(&lease, &runtime.spec.cwd).await?;
                    super::codex_bot::apply_exec_limits(&mut user_mcp_args, limits);
                }
                let at = cmd_spec.args.len().min(1);
                cmd_spec.args.splice(at..at, user_mcp_args);
                let mut turn_env = effective_env.clone();
                turn_env.extend(user_mcp_env);
                let mut cmd =
                    build_tokio_command(&cmd_spec, Some(&runtime.spec.cwd), &turn_env, &[]);

                let (mut child, mut process_tree) = match spawn_cli_child(
                    &mut cmd,
                    "codex CLI",
                    ProviderCliKind::Codex,
                    &runtime.binary,
                ) {
                    Ok(pair) => pair,
                    Err(err) => {
                        runtime.restore_handoff(handoff);
                        return Err(err);
                    }
                };
                // Counted under this chat tab's row in the resources view until the child is reaped.
                let live_cli =
                    crate::procs::live_cli::register(&runtime.spec.session_id, child.id());
                let stderr_task = spawn_bounded_stderr(child.stderr.take());

                if let Some(mut stdin) = child.stdin.take() {
                    super::context_compiler::TurnReference::current().append(&mut effective_prompt);
                    stdin.write_all(effective_prompt.as_bytes()).await?;
                    if !effective_prompt.ends_with('\n') {
                        stdin.write_all(b"\n").await?;
                    }
                    stdin.shutdown().await?;
                }

                let stdout = child.stdout.take().ok_or_else(|| AgentError::SpawnFailed {
                    message: "codex CLI child stdout pipe unavailable".to_owned(),
                })?;

                let (turn_gen, mut cancel_rx) = runtime.active_cancel.begin();

                let runtime_bg = Arc::clone(&runtime);
                let turn_id = input.turn_id.clone();
                let exec_handle = tokio::spawn(async move {
                    // Held until the turn's process has ended, then removed.
                    let _instructions = instructions;
                    let _live_cli = live_cli;
                    let _images = images;
                    let mut parser = CodexStreamParser::new();
                    let reader = BufReader::new(stdout);
                    let tx = runtime_bg.event_tx.clone();
                    let mut stream_interrupted = false;
                    // A cancellation before EOF drops the pump, including its return value.
                    // Keep the terminal event it already sent across that cancellation.
                    let mut end = CodexStreamEnd::Missing;

                    tokio::select! {
                        result = pump_codex_stream_inner(
                            reader,
                            &mut parser,
                            &mut end,
                            |_| Vec::new(),
                            |_, _| my_gen,
                            &runtime_bg,
                            transport_mode,
                        ) => {
                            if let Err(error) = result {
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
                        let _ = tx.send((my_gen, AgentEvent::failed(&error))).await;
                    }
                    if !interrupted {
                        let error =
                            if let Some(status) = exit_status.filter(|status| !status.success()) {
                                Some(runtime_bg.exit_error("codex CLI", status, &stderr_tail))
                            } else if matches!(end, CodexStreamEnd::Missing)
                                || (matches!(end, CodexStreamEnd::ExecFailed(_))
                                    && !stderr_tail.trim().is_empty())
                            {
                                Some(AgentEvent::Error {
                                    code: "codex_stream_ended".to_owned(),
                                    message: if stderr_tail.trim().is_empty() {
                                        "Codex CLI ended before the turn finished.".to_owned()
                                    } else {
                                        stderr_tail
                                    },
                                    retryable: false,
                                })
                            } else {
                                None
                            };
                        if let Some(error) = error {
                            let _ = tx.send((my_gen, error)).await;
                        }
                    }
                    if !matches!(end, CodexStreamEnd::Sent) {
                        let ev = match end {
                            CodexStreamEnd::ExecFailed(event) if !interrupted => *event,
                            _ => AgentEvent::TurnFinished {
                                turn_id,
                                reason: if interrupted {
                                    TurnFinishReason::Interrupted
                                } else {
                                    TurnFinishReason::Error
                                },
                                resume_handle: runtime_bg
                                    .journal
                                    .current_resume_handle()
                                    .map(Box::new),
                            },
                        };
                        if let Err(error) = runtime_bg.observe_event(&ev, my_gen) {
                            let _ = tx.send((my_gen, AgentEvent::failed(&error))).await;
                        }
                        let _ = tx.send((my_gen, ev)).await;
                    }
                    runtime_bg.active_cancel.finish(turn_gen);
                });
                *runtime.exec_turn_task.relock() = Some(exec_handle);

                Ok(())
            }
            .await;
            if let Err(error) = &launched {
                // The turn ends here, as failed: a restart never revives it as one Momo was running. A failed
                // write of that end is the next open's to close (interrupted).
                let _ = runtime.journal.record_not_sent(
                    &format!("Codex could not start this turn: {error}"),
                    TurnCheckpointOutcome::Error,
                    my_gen,
                );
            }
            launched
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
            let runtime = runtime?;
            let unavailable = || AgentError::UnsupportedCapability {
                backend,
                capability: "mid_turn_steer".to_owned(),
            };
            // A mode change can have switched transports since this session opened. An exec
            // process closes stdin after its sole prompt and cannot take another message.
            if runtime.current_transport_mode() != CodexTransportMode::AppServer
                || runtime.current_lease().is_none()
                || input.permission_scope.is_some()
            {
                return Err(unavailable());
            }
            crate::agent::attachments::validate(backend, &input.attachments)?;
            let turn = tokio::time::timeout(STEER_TIMEOUT, runtime.steer_target(input.turn_gen))
                .await
                .map_err(|_| AgentError::Timeout {
                    operation: "waiting for Codex turn id".to_owned(),
                })?
                .ok_or_else(unavailable)?;
            let thread = runtime.thread_id().ok_or_else(unavailable)?;
            // turn/steer itself accepts only input. Publish effort for later steps
            // of this exact turn. An older server may reject the optional update,
            // which must never lose or duplicate the instruction.
            if let Some(level) = input.steer_effort()
                && let Ok(answer) = runtime
                    .app_server_request(json!({
                        "jsonrpc":"2.0", "id":runtime.next_id(), "method":"turn/settings/update",
                        "params":{"threadId":thread,"turnId":turn,"effort":level}
                    }))
                    .await
                && answer["status"] == "applied"
            {
                let change = AgentEvent::EffortChanged {
                    level: level.into(),
                };
                runtime.observe_event(&change, input.turn_gen)?;
                let _ = runtime.event_tx.send((input.turn_gen, change)).await;
            }
            let result = runtime
                .app_server_request(json!({
                    "jsonrpc": "2.0",
                    "id": runtime.next_id(),
                    "method": "turn/steer",
                    "params": {
                        "threadId": thread,
                        "expectedTurnId": turn,
                        "input": app_server_input(&input.prompt, &input.attachments),
                    },
                }))
                .await?;
            if result["turnId"].as_str() != Some(turn.as_str()) {
                return Err(AgentError::Protocol {
                    message: "Codex did not confirm the expected turn".to_owned(),
                });
            }
            // Codex already accepted the message. Report a failed local save separately
            // so the sender cannot accidentally submit it a second time.
            if let Err(error) = runtime.journal.record_steer(&input) {
                let _ = runtime
                    .event_tx
                    .try_send((input.turn_gen, AgentEvent::failed(&error)));
            }
            Ok(())
        })
    }

    fn interrupt<'a>(&'a self, session: &'a AgentSession) -> BoxFuture<'a, Result<(), AgentError>> {
        let runtime = lookup_session(&self.sessions, session);
        Box::pin(async move {
            let runtime = runtime?;
            if runtime.current_lease().is_some() {
                runtime.interrupt_app_server_turn();
                return Ok(());
            }
            let _ = runtime.cancel_active_process();
            Ok(())
        })
    }

    fn answers_approvals(&self) -> bool {
        true
    }

    fn offers_session_approval(&self, session_id: &str, request_id: &str) -> bool {
        // Sessions are keyed by instance (R9): the newest one of this session id is the live one.
        let Some(runtime) = self
            .sessions
            .relock()
            .iter()
            .filter(|(_, runtime)| runtime.spec.session_id == session_id)
            .max_by_key(|(instance, _)| **instance)
            .map(|(_, runtime)| Arc::clone(runtime))
        else {
            return false;
        };
        if !runtime.allows_session_grants()
            || runtime.current_approval_mode() == ApprovalMode::ReadOnly
        {
            return false;
        }
        let held = runtime.server_requests.relock();
        held.get(request_id)
            .is_some_and(|pending| match pending.request {
                CodexServerRequest::CommandApproval | CodexServerRequest::FileChangeApproval => {
                    offers(&pending.params, "acceptForSession")
                }
                // An elicitation is one concrete call. Never store a broader MCP policy.
                CodexServerRequest::McpToolApproval => false,
                _ => true,
            })
    }

    fn respond_approval<'a>(
        &'a self,
        session: &'a AgentSession,
        request_id: &'a str,
        decision: ApprovalDecision,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        // A session that is gone has no process left to run the action.
        let runtime = lookup_session(&self.sessions, session).ok();
        Box::pin(async move {
            match runtime {
                Some(runtime) => runtime.answer_server_request(request_id, &decision),
                None => Ok(()),
            }
        })
    }

    fn set_approval_mode<'a>(
        &'a self,
        session: &'a AgentSession,
        mode: ApprovalMode,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        self.set_approval_policy(session, mode, mode != ApprovalMode::ReadOnly)
    }

    fn set_approval_policy<'a>(
        &'a self,
        session: &'a AgentSession,
        mode: ApprovalMode,
        allow_session_grants: bool,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        let runtime = lookup_session(&self.sessions, session);

        let shared_pool = Arc::clone(&self.shared_pool);
        Box::pin(async move {
            let runtime = runtime?;
            let prev_mode = runtime.current_approval_mode();
            let mode = coordinator_mode(&runtime.spec, mode);
            let next_transport = self.session_transport(&runtime.spec, mode);
            let prev_transport = runtime.current_transport_mode();
            let prev_allow = runtime.allows_session_grants();
            let effective_allow = allow_session_grants && mode != ApprovalMode::ReadOnly;
            let downgrade =
                ApprovalMode::is_downgrade(prev_mode, prev_allow, mode, effective_allow);

            if mode == ApprovalMode::AutoApprove && prev_mode != ApprovalMode::AutoApprove {
                check_auto_approve_sandbox(&runtime, &shared_pool).await?;
            }

            if prev_transport == CodexTransportMode::AppServer
                || next_transport == CodexTransportMode::AppServer
            {
                let needs_rebind =
                    prev_transport != next_transport || prev_mode != mode || downgrade;
                if needs_rebind {
                    if prev_transport == CodexTransportMode::AppServer {
                        // Await this session's detached delivery task BEFORE re-attaching so an
                        // exiting task can never cancel/wipe the new lease's requests (#5).
                        // A loaded thread retains MCP policy in both directions. Retire
                        // it and finish any interrupted turn, including Ask -> Full.
                        runtime.detach_app_server_and_wait(true, true).await;
                    } else if downgrade {
                        runtime.cancel_exec_turn_and_wait().await;
                    }
                    runtime.set_policy_state(mode, next_transport, effective_allow);
                    if next_transport == CodexTransportMode::AppServer {
                        let open_err =
                            match acquire_and_attach_app_server(&runtime, &shared_pool).await {
                                Err(err) => Some(err),
                                Ok(_) => runtime.open_app_server_thread().await.err(),
                            };
                        if let Some(err) = open_err {
                            runtime.detach_app_server_and_wait(false, false).await;
                            runtime.set_policy_state(prev_mode, prev_transport, prev_allow);
                            // Restore the previous app-server lease + thread when recovering from
                            // a failed swap so the session does not stay dead (#5).
                            if prev_transport == CodexTransportMode::AppServer
                                && acquire_and_attach_app_server(&runtime, &shared_pool)
                                    .await
                                    .is_ok()
                                && runtime.open_app_server_thread().await.is_err()
                            {
                                runtime.detach_app_server_and_wait(false, false).await;
                            }
                            return Err(err);
                        }
                    }
                } else {
                    runtime.set_policy_state(mode, next_transport, effective_allow);
                }
            } else {
                runtime.set_policy_state(mode, next_transport, effective_allow);
                // When downgrading between exec modes mid-turn, terminate and await the active
                // broader-permission child before returning Ok(()) (#4).
                if downgrade {
                    runtime.cancel_exec_turn_and_wait().await;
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
                        message: "Codex session has no observed thread_id to hibernate with"
                            .to_owned(),
                    });
                };
                rt.journal.flush_checkpoint(&handle)?;
                rt.detach_app_server_and_wait(false, false).await;
                let _ = rt.cancel_active_process();
                sessions.relock().remove(&instance_id);
                let _ = rt
                    .event_tx
                    .try_send((None, AgentEvent::state(SessionLifecycleState::Hibernated)));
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
                rt.detach_app_server_and_wait(false, false).await;
                let _ = rt.cancel_active_process();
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
    use std::io::Cursor;

    use super::*;
    use crate::agent::backends::test_steps::{pool_reaches, send_text, start_session};

    use tokio::io::DuplexStream;

    #[cfg(unix)]
    use crate::agent::backends::test_steps::{downgrade_after_result, write_fake_cli};

    #[test]
    fn first_exec_turn_with_text_and_images_keeps_stdin_positional() {
        let mut spec = SessionSpec::new("tab", "/repo");
        spec.approval_mode = ApprovalMode::ReadOnly;
        let mut turn = TurnInput::text("describe both");
        turn.attachments = crate::agent::attachments::pictures();
        let mut cmd =
            build_codex_exec_command("codex".into(), &spec, &turn, None, false, None).unwrap();
        let _dir = exec_images(&mut cmd, &turn.prompt, &turn.attachments).unwrap();
        let args: Vec<_> = cmd.args.iter().map(String::as_str).collect();
        let (options, images_and_prompt) = args.split_at(9);
        assert_eq!(
            options,
            [
                "exec",
                "--sandbox",
                "read-only",
                "-c",
                r#"approval_policy="never""#,
                "--json",
                "--skip-git-repo-check",
                "-C",
                "/repo"
            ]
        );
        assert!(
            matches!(images_and_prompt, ["--image", _, "--image", _, "--", "-"]),
            "{args:?}"
        );
    }

    #[test]
    fn images_reach_app_server_and_exec_files_last_only_for_the_turn() {
        let images = crate::agent::attachments::pictures();
        for text in ["look", ""] {
            let frame = app_server_turn_start_frame(1, "s", text, &images, None, None, None);
            let blocks = frame["params"]["input"].as_array().unwrap();
            let offset = usize::from(!text.is_empty());
            assert_eq!(blocks.len(), offset + 2);
            if offset == 1 {
                assert_eq!(blocks[0]["text"], text);
            }
            assert_eq!(
                blocks[offset],
                json!({"type":"image","url":"data:image/png;base64,AQ=="})
            );
            assert_eq!(blocks[offset + 1]["url"], "data:image/png;base64,Ag==");
        }
        let mut cmd = CliCommandSpec::new("codex".into(), vec!["exec".into(), "-".into()], false);
        let dir = exec_images(&mut cmd, "", &images).unwrap().unwrap();
        assert_eq!(&cmd.args[5..], &["--", ""]);
        for (i, flag) in cmd.args[1..5].as_chunks::<2>().0.iter().enumerate() {
            assert_eq!(flag[0], "--image");
            assert_eq!(std::fs::read(&flag[1]).unwrap(), vec![i as u8 + 1]);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    std::fs::metadata(&flag[1]).unwrap().permissions().mode() & 0o077,
                    0
                );
            }
        }
        let path = dir.path().to_owned();
        drop(dir);
        assert!(!path.exists());
    }
    #[test]
    fn the_sweep_never_removes_a_profile_momo_did_not_write() {
        let home = crate::fs::disk::make_temp_dir("momo-codex-home-").unwrap();
        let two_hours_ago =
            std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 60 * 60);
        let age = |path: &Path| {
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(two_hours_ago)
                .unwrap();
        };
        // The owner's own named profile, untouched for hours (re-review W1-1), and one with Momo's name shape but
        // not its marker: both stay.
        let personal = home.join("momo-instructions-personal-review.config.toml");
        std::fs::write(&personal, "model = \"o3\"\n").unwrap();
        age(&personal);
        let lookalike = home.join("momo-instructions-AbC123.config.toml");
        std::fs::write(&lookalike, "developer_instructions = \"mine\"\n").unwrap();
        age(&lookalike);
        // A profile Momo wrote and a crash left behind goes.
        let left = InstructionsProfile::write(&home, "crashed turn").unwrap();
        let left = left.file.into_temp_path().keep().unwrap();
        age(&left);
        let _next = InstructionsProfile::write(&home, "next turn").unwrap();
        assert!(personal.exists(), "the owner's profile stays");
        assert!(lookalike.exists(), "a file without Momo's marker stays");
        assert!(!left.exists(), "Momo's own stale profile goes");
    }

    #[test]
    fn a_turns_instructions_go_in_codexs_developer_instructions_never_in_the_prompt() {
        let home = crate::fs::disk::make_temp_dir("momo-codex-home-").unwrap();
        let mut spec = SessionSpec::new("tab-codex", "/repo");
        spec.approval_mode = ApprovalMode::AutoApprove;
        let mut turn = TurnInput::text("/review hello");
        let rules = "<momo-bot>\n첫 줄 \"hi\" \\ 100% & | ^ (x) !y! %PATH%\ttab\u{7f}</momo-bot>"
            .to_owned();
        turn.system_prompt = Some(rules.clone());
        // A profile a crash left an hour ago goes; one of a turn under way stays.
        let stale = home.join("momo-instructions-crash1.config.toml");
        std::fs::write(
            &stale,
            format!("{EPHEMERAL_MARKER}\ndeveloper_instructions = \"old\"\n"),
        )
        .unwrap();
        let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 60 * 60);
        std::fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(hour_ago)
            .unwrap();
        let running = InstructionsProfile::write(&home, "other turn").unwrap();
        let profile = InstructionsProfile::write(&home, &rules).unwrap();
        assert!(!stale.exists());
        assert!(running.path().exists());
        let written = std::fs::read_to_string(profile.path()).unwrap();
        assert_eq!(
            written,
            format!(
                "{EPHEMERAL_MARKER}\ndeveloper_instructions = {}\n",
                toml_basic_string(&rules)
            )
        );
        assert!(
            profile.path().parent() == Some(home.as_path())
                && profile.name().starts_with("momo-instructions-")
        );
        for resume in [None, Some("thr-1")] {
            let cmd = build_codex_exec_command(
                PathBuf::from("codex.cmd"),
                &spec,
                &turn,
                resume,
                true,
                Some(&profile),
            )
            .unwrap();
            // `-p <name>` before `resume`, which takes it nowhere else.
            assert_eq!(cmd.args[..3], ["exec", "-p", profile.name()]);
            assert_eq!(cmd.args.iter().any(|arg| arg == "resume"), resume.is_some());
            // Nothing of the rules on the command line a `.cmd` shim hands to cmd.exe.
            assert!(
                !cmd.args
                    .iter()
                    .any(|arg| arg.contains("momo-bot") || arg.contains("/review"))
            );
            assert_eq!(
                cmd.args.last().unwrap(),
                "-",
                "the owner's words go on stdin as typed"
            );
        }
        let path = profile.path().to_path_buf();
        drop(profile);
        assert!(!path.exists(), "the profile goes with the turn");
        let plain = build_codex_exec_command(
            PathBuf::from("codex"),
            &spec,
            &TurnInput::text("hi"),
            None,
            false,
            None,
        )
        .unwrap();
        assert!(
            !plain
                .args
                .iter()
                .any(|arg| arg == "-p" || arg.starts_with("developer_instructions="))
        );
        assert_eq!(
            codex_home(&std::collections::BTreeMap::from([(
                "CODEX_HOME".to_owned(),
                "/acct/codex".to_owned()
            )])),
            Some(PathBuf::from("/acct/codex"))
        );
        drop(running);
        let _ = std::fs::remove_dir_all(home);
    }

    fn app_server_runtime(
        tab: &str,
        thread: Option<&str>,
        tx: mpsc::Sender<(Option<u64>, AgentEvent)>,
    ) -> Arc<CodexSessionRuntime> {
        let mut spec = SessionSpec::new(tab, "/repo");
        spec.resume =
            thread.map(|id| ResumeHandle::new(BackendId::ProviderCli(ProviderCliKind::Codex), id));
        Arc::new(CodexSessionRuntime::new(
            spec,
            PathBuf::from("/usr/local/bin/codex"),
            false,
            CodexTransportMode::AppServer,
            None,
            tx,
            CliTranscriptJournal::new(
                BackendId::ProviderCli(ProviderCliKind::Codex),
                PathBuf::from("/repo"),
                None,
                None,
                None,
            ),
        ))
    }

    #[test]
    fn tool_output_cannot_add_a_prompt_on_a_policy_change() {
        let mut spec = SessionSpec::new("code", "/repo");
        spec.hosted = true;
        spec.env.insert("MOMO_CLI_COMMAND".into(), "momo".into());
        spec.env
            .insert(crate::agent::lease::ENV.into(), "synthetic".into());
        for mode in [
            ApprovalMode::Ask,
            ApprovalMode::ReadOnly,
            ApprovalMode::AutoApprove,
            ApprovalMode::FullAccess,
        ] {
            spec.approval_mode = mode;
            let prompt = matches!(mode, ApprovalMode::Ask | ApprovalMode::ReadOnly);
            let mut frame = json!({"params":{}});
            inject_momo_mcp_thread_config(&mut frame, &spec, mode, None);
            let server = &frame["params"]["config"]["mcp_servers"]["momo"];
            assert_eq!(server["disabled_tools"] == json!(["momo_output"]), prompt);
            let mut args = Vec::new();
            add_momo_mcp(&mut args, &spec);
            assert_eq!(args[1].contains("momo_output"), prompt);
        }
    }

    fn exec_argv(mode: ApprovalMode, resume: Option<&str>) -> Result<Vec<String>, AgentError> {
        let mut spec = SessionSpec::new("tab-codex", "/repo/project");
        spec.model = Some("gpt-5.4".to_owned());
        spec.approval_mode = mode;
        build_codex_exec_command(
            PathBuf::from("/usr/local/bin/codex"),
            &spec,
            &TurnInput::text("hi"),
            resume,
            false,
            None,
        )
        .map(|built| built.args)
    }

    #[test]
    fn lazy_mcp_codex_reuses_catalogs_without_changing_the_momo_lease() {
        use crate::agent::user_mcp::tests::{hosted_spec, mobbin_dir};
        let dir = mobbin_dir();
        let spec = hosted_spec(dir.path());
        let turn = TurnInput::text("design");
        for (version, catalog) in [
            (None, false),
            (Some("0.171.0"), false),
            (Some("0.172.0"), true),
            (Some("0.180.0"), true),
        ] {
            let mut frame = json!({"params":{}});
            inject_momo_mcp_thread_config(&mut frame, &spec, spec.approval_mode, version);
            let servers = &frame["params"]["config"]["mcp_servers"];
            assert!(servers["momo"]["startup_readiness"].is_null());
            let (args, _) = codex_exec_user_mcp(&spec, &turn, &BTreeMap::new(), version);
            for name in ["files", "mobbin", "public"] {
                assert_eq!(
                    servers[name]["startup_readiness"].as_str(),
                    catalog.then_some("catalog")
                );
                let setting = args
                    .iter()
                    .find(|s| s.starts_with(&format!("mcp_servers.{name}=")))
                    .unwrap();
                assert_eq!(setting.contains(r#"startup_readiness="catalog""#), catalog);
            }
        }
    }

    /// A turn held to reading (a bot's memory upkeep) runs `codex exec` in the read-only sandbox with every MCP server the
    /// account's config.toml declares off, whatever the session's mode; the next turn runs in the session's own mode.
    /// #180: the person's omp servers reach Codex beside Momo's own: per thread over the app-server's stdin with their
    /// values (a signed-in Mobbin's `Authorization` header), and per `codex exec` turn as `-c` settings that name
    /// variables the turn's process gets, so no token is on a command line. Codex has no SSE transport; a turn held to
    /// reading gets none of them.
    #[test]
    fn the_person_s_omp_mcp_servers_reach_codex_without_a_token_on_the_command_line() {
        use crate::agent::user_mcp::tests::{MOBBIN, TOKEN, hosted_spec, mobbin_dir};
        let dir = mobbin_dir();
        let spec = hosted_spec(dir.path());

        let mut frame = json!({"method": "thread/start", "params": {"config": {"mcp_servers": {"mine": {"command": "x"}}}}});
        inject_momo_mcp_thread_config(&mut frame, &spec, spec.approval_mode, None);
        let servers = frame["params"]["config"]["mcp_servers"]
            .as_object()
            .unwrap();
        assert_eq!(
            servers.keys().map(String::as_str).collect::<Vec<_>>(),
            ["mine", "files", "mobbin", "public", "momo"]
        );
        assert_eq!(servers["momo"]["command"], "/momo tools/momo");
        assert_eq!(
            servers["momo"]["env"][crate::agent::lease::ENV],
            "fixture-lease"
        );
        assert_eq!(
            servers["files"]["args"],
            json!(["-y", "server-files", "/tmp"])
        );
        assert_eq!(servers["mobbin"]["url"], MOBBIN);
        assert_eq!(
            servers["mobbin"]["http_headers"]["Authorization"],
            format!("Bearer {TOKEN}")
        );

        let turn = TurnInput::text("design");
        let (args, vars) = codex_exec_user_mcp(&spec, &turn, &BTreeMap::new(), None);
        let settings: Vec<&String> = args
            .chunks(2)
            .map(|pair| {
                assert_eq!(pair[0], "-c");
                &pair[1]
            })
            .collect();
        assert_eq!(settings.len(), 3, "{settings:?}");
        assert_eq!(
            settings[0],
            r#"mcp_servers.files={command="npx",args=["-y","server-files","/tmp"],env_vars=["API_KEY"]}"#
        );
        assert_eq!(
            settings[1],
            &format!(
                r#"mcp_servers.mobbin={{url="{MOBBIN}",env_http_headers={{"Authorization"="MOMO_MCP_TOKEN_2_1"}}}}"#
            )
        );
        assert_eq!(
            settings[2],
            r#"mcp_servers.public={url="https://public.example/mcp"}"#
        );
        assert!(!args.iter().any(|a| a.contains(TOKEN)));
        assert_eq!(vars["MOMO_MCP_TOKEN_2_1"], format!("Bearer {TOKEN}"));
        assert_eq!(vars["API_KEY"], "FILES_KEY");

        // A variable the turn already sets to something else keeps that stdio server out.
        let taken = BTreeMap::from([("API_KEY".to_owned(), "other".to_owned())]);
        let (args, _) = codex_exec_user_mcp(&spec, &turn, &taken, None);
        assert!(!args.iter().any(|a| a.starts_with("mcp_servers.files=")));

        let mut scoped = turn.clone();
        scoped.permission_scope = Some(crate::agent::TurnPermissionScope::MemoryUpkeep);
        assert_eq!(
            codex_exec_user_mcp(&spec, &scoped, &BTreeMap::new(), None),
            (Vec::new(), BTreeMap::new())
        );
        assert!(!codex_server_name("beta.two") && codex_server_name("mobbin-2_x"));
    }

    #[test]
    fn a_hosted_bot_keeps_the_momo_server_for_plans_while_limiting_file_writers() {
        use crate::agent::user_mcp::tests::{hosted_spec, mobbin_dir};
        let dir = mobbin_dir();
        let mut spec = hosted_spec(dir.path());
        spec.bot_coordinator = true;
        spec.approval_mode = ApprovalMode::FullAccess;
        let mut frame = json!({"method":"thread/start","params":{}});
        inject_momo_mcp_thread_config(&mut frame, &spec, spec.approval_mode, None);
        let servers = &frame["params"]["config"]["mcp_servers"];
        assert_eq!(servers["momo"]["args"], json!(["mcp"]));
        assert_eq!(servers["momo"]["default_tools_approval_mode"], "approve");
        assert!(
            servers["files"]
                .get("default_tools_approval_mode")
                .is_none()
        );
        assert!(servers["momo"].get("disabled_tools").is_none());
        assert!(
            servers["files"]["disabled_tools"]
                .as_array()
                .unwrap()
                .contains(&json!("write_file"))
        );
        let args = build_codex_exec_command(
            "codex".into(),
            &spec,
            &TurnInput::text("work"),
            None,
            false,
            None,
        )
        .unwrap()
        .args;
        let server = args
            .iter()
            .find(|arg| arg.starts_with("mcp_servers.momo="))
            .unwrap();
        assert!(server.contains("MOMO_SESSION_LEASE") && !server.contains("disabled_tools"));
        assert!(server.contains(r#"default_tools_approval_mode="approve""#));
    }

    #[test]
    fn a_bot_never_runs_codex_exec_with_an_unrestricted_workspace() {
        let mut spec = SessionSpec::new("bot", "/bot");
        spec.bot_coordinator = true;
        spec.approval_mode = ApprovalMode::FullAccess;
        for resume in [None, Some("existing")] {
            let args = build_codex_exec_command(
                "codex".into(),
                &spec,
                &TurnInput::text("work"),
                resume,
                false,
                None,
            )
            .unwrap()
            .args;
            assert!(
                args.windows(2)
                    .any(|args| args == ["--sandbox", "workspace-write"])
            );
            assert!(
                args.iter()
                    .any(|a| a == "sandbox_workspace_write.writable_roots=[]")
            );
            assert!(!args.iter().any(|a| a.contains("bypass")));
        }
    }

    #[test]
    fn a_turn_held_to_reading_runs_read_only_without_the_account_s_mcp_servers() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.toml"),
            "[mcp_servers.alpha]\ncommand = \"node\"\n[mcp_servers.momo]\ncommand = \"momo\"\n",
        )
        .unwrap();
        let mut spec = SessionSpec::new("tab-codex", "/repo");
        spec.approval_mode = ApprovalMode::FullAccess;
        spec.env.insert(
            "CODEX_HOME".to_owned(),
            home.path().to_string_lossy().into_owned(),
        );
        let mut turn = TurnInput::text("look");
        turn.permission_scope = Some(crate::agent::TurnPermissionScope::MemoryUpkeep);
        let args =
            build_codex_exec_command(PathBuf::from("codex"), &spec, &turn, None, false, None)
                .unwrap()
                .args;
        assert!(
            args.windows(2).any(|p| p == ["--sandbox", "read-only"]),
            "{args:?}"
        );
        assert!(
            !args.iter().any(|arg| arg.contains("dangerously")),
            "{args:?}"
        );
        assert!(
            args.windows(2)
                .any(|p| p == ["-c", r#"mcp_servers={"alpha"={enabled=false}}"#]),
            "{args:?}"
        );
        let plain = build_codex_exec_command(
            PathBuf::from("codex"),
            &spec,
            &TurnInput::text("fix"),
            None,
            false,
            None,
        )
        .unwrap()
        .args;
        assert!(
            plain
                .iter()
                .any(|arg| arg == "--dangerously-bypass-approvals-and-sandbox")
        );
        assert!(!plain.iter().any(|arg| arg.starts_with("mcp_servers=")));
    }

    /// An automatic title's throwaway session runs in a scratch folder that is no Git repository: Codex skips its
    /// repository check, writes no rollout, keeps the user's config (its provider and endpoint) but turns off every
    /// MCP server that config declares, and offers no shell, web or image tool.
    #[test]
    fn a_throwaway_exec_skips_the_git_check_keeps_no_rollout_and_gets_no_tools() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            home.path().join("config.toml"),
            r#"model_provider = "myprov"
[model_providers.myprov]
name = "Mine"
base_url = "http://127.0.0.1:9/v1"
[mcp_servers.alpha]
command = "node"
[mcp_servers."beta.two"]
url = "http://127.0.0.1:9/mcp"
"#,
        )
        .unwrap();
        let mut spec = SessionSpec::new("momo-title-1", "/tmp/momo-title-x");
        spec.extra_args.push("--skip-git-repo-check".to_owned());
        spec.model = Some("gpt-5.4-mini".to_owned());
        spec.approval_mode = ApprovalMode::ReadOnly;
        spec.ephemeral = true;
        spec.disable_tools = true;
        spec.env.insert(
            "CODEX_HOME".to_owned(),
            home.path().to_string_lossy().into_owned(),
        );
        let args = build_codex_exec_command(
            PathBuf::from("codex"),
            &spec,
            &TurnInput::text("hi"),
            None,
            false,
            None,
        )
        .unwrap()
        .args;
        assert_eq!(
            args,
            [
                "exec",
                "--sandbox",
                "read-only",
                "-c",
                r#"approval_policy="never""#,
                "-c",
                r#"mcp_servers={"alpha"={enabled=false},"beta.two"={enabled=false}}"#,
                "-c",
                "web_search=\"disabled\"",
                "-c",
                "features.shell_tool=false",
                "-c",
                "features.unified_exec=false",
                "-c",
                "features.view_image=false",
                "-c",
                "features.image_generation=false",
                "-c",
                "features.sleep_tool=false",
                "-c",
                "features.apps=false",
                "-c",
                "features.plugins=false",
                "-c",
                "features.multi_agent=false",
                "-c",
                "features.browser_use=false",
                "-c",
                "features.browser_use_external=false",
                "-c",
                "features.computer_use=false",
                "-c",
                "features.in_app_browser=false",
                "-c",
                "features.tool_suggest=false",
                "-c",
                "features.skill_search=false",
                "-c",
                "features.hooks=false",
                "-c",
                "features.memories=false",
                "--json",
                "--ephemeral",
                "--skip-git-repo-check",
                "--model",
                "gpt-5.4-mini",
                "-C",
                "/tmp/momo-title-x",
                "-",
            ]
        );
        assert!(
            !args
                .iter()
                .any(|a| a == "--ignore-user-config" || a.starts_with("model_provider")),
            "the account's own config.toml (model_provider, base_url) stays in effect"
        );
        // A config without servers adds no override at all (a name it does not declare would break Codex's load).
        std::fs::write(home.path().join("config.toml"), r#"model = "m""#).unwrap();
        let bare = build_codex_exec_command(
            PathBuf::from("codex"),
            &spec,
            &TurnInput::text("hi"),
            None,
            false,
            None,
        )
        .unwrap()
        .args;
        assert!(
            !bare.iter().any(|a| a.starts_with("mcp_servers")),
            "{bare:?}"
        );
        // A config.toml this scan cannot follow fails the throwaway session: it never runs with servers left on.
        std::fs::write(
            home.path().join("config.toml"),
            "[mcp_servers.alpha\ncommand = \"node\"\n",
        )
        .unwrap();
        assert!(matches!(
            build_codex_exec_command(
                PathBuf::from("codex"),
                &spec,
                &TurnInput::text("hi"),
                None,
                false,
                None,
            ),
            Err(AgentError::InvalidSpec { .. })
        ));
        for mode in [ApprovalMode::ReadOnly, ApprovalMode::AutoApprove] {
            let plain = exec_argv(mode, None).unwrap();
            for flag in [
                "--ephemeral",
                "--ignore-user-config",
                "features.shell_tool=false",
            ] {
                assert!(!plain.iter().any(|a| a == flag), "{flag} in {plain:?}");
            }
            assert!(
                !plain.iter().any(|a| a.starts_with("mcp_servers")),
                "{plain:?}"
            );
        }
    }

    /// Fast and Ultrafast reach Codex as its own `service_tier` (`priority` / `ultrafast`): `-c` on the parent
    /// `exec` (before `resume`, which takes it nowhere else), `serviceTier` on the app-server requests. Standard sends
    /// nothing on `exec` and on a thread's start, and `default` on `turn/start` so a thread that ran fast goes back.
    /// Codex's `model/list` reports `xhigh`, `max` and `ultra` for one model (`gpt-6.2-sol`): each reaches Codex as
    /// itself, in an app-server turn's `effort` and in `exec`'s `model_reasoning_effort`, never mapped to another.
    #[test]
    fn xhigh_max_and_ultra_reach_codex_as_three_distinct_efforts() {
        for level in ["xhigh", "max", "ultra"] {
            let frame = app_server_turn_start_frame(
                1,
                "thr-1",
                "hi",
                &[],
                Some("gpt-6.2-sol"),
                None,
                Some(level),
            );
            assert_eq!(frame["params"]["effort"], level);
            let mut spec = SessionSpec::new("tab-codex", "/repo/project");
            spec.model = Some("gpt-6.2-sol".to_owned());
            spec.approval_mode = ApprovalMode::FullAccess;
            let mut turn = TurnInput::text("hi");
            turn.effort = Some(level.to_owned());
            let cmd =
                build_codex_exec_command(PathBuf::from("codex"), &spec, &turn, None, false, None)
                    .unwrap();
            let expected = format!("model_reasoning_effort={}", toml_basic_string(level));
            assert!(cmd.args.contains(&expected), "{level}: {:?}", cmd.args);
        }
        let unset = app_server_turn_start_frame(1, "thr-1", "hi", &[], None, None, None);
        assert!(unset["params"].get("effort").is_none());
    }

    #[test]
    fn speed_reaches_codex_as_its_service_tier() {
        use crate::agent::speed::SpeedMode;
        let exec = |speed: SpeedMode, resume: Option<&str>| {
            let mut spec = SessionSpec::new("tab-codex", "/repo/project");
            spec.model = Some("gpt-6.2-sol".to_owned());
            spec.approval_mode = ApprovalMode::FullAccess;
            let mut turn = TurnInput::text("hi");
            turn.speed = Some(speed);
            build_codex_exec_command(PathBuf::from("codex"), &spec, &turn, resume, false, None)
                .unwrap()
                .args
        };
        for resume in [None, Some("thr-1")] {
            let fast = exec(SpeedMode::Fast, resume);
            let at = fast
                .iter()
                .position(|arg| arg == "service_tier=\"priority\"")
                .unwrap();
            assert_eq!(fast[at - 1], "-c");
            if let Some(resume_at) = fast.iter().position(|arg| arg == "resume") {
                assert!(at < resume_at, "-c must precede `resume`: {fast:?}");
            }
            assert!(
                exec(SpeedMode::Ultrafast, resume)
                    .contains(&"service_tier=\"ultrafast\"".to_owned())
            );
            assert!(
                !exec(SpeedMode::Standard, resume)
                    .iter()
                    .any(|arg| arg.starts_with("service_tier"))
            );
        }

        let thread = AppServerThread {
            cwd: Path::new("/repo"),
            model: Some("gpt-6.3-astra"),
            policy: codex_thread_policy(ApprovalMode::Ask),
            developer_instructions: None,
            ephemeral: false,
            service_tier: SpeedMode::Fast.openai_service_tier(),
        };
        for frame in [
            app_server_thread_start_frame(2, &thread),
            app_server_thread_resume_frame(2, "thr-1", &thread),
        ] {
            assert_eq!(frame["params"]["model"], "gpt-6.3-astra");
            assert_eq!(frame["params"]["serviceTier"], "priority");
        }
        let standard = AppServerThread {
            service_tier: None,
            ..thread
        };
        assert!(
            app_server_thread_start_frame(2, &standard)["params"]
                .get("serviceTier")
                .is_none()
        );

        let turn = app_server_turn_start_frame(
            7,
            "thr-1",
            "hi",
            &[],
            Some("gpt-6.3-astra"),
            Some(SpeedMode::Ultrafast),
            Some("max"),
        );
        assert_eq!(turn["params"]["effort"], "max");
        assert_eq!(turn["params"]["serviceTier"], "ultrafast");
        assert_eq!(turn["params"]["model"], "gpt-6.3-astra");
        let back = app_server_turn_start_frame(
            8,
            "thr-1",
            "hi",
            &[],
            None,
            Some(SpeedMode::Standard),
            None,
        );
        assert_eq!(back["params"]["serviceTier"], "default");
        assert!(back["params"].get("model").is_none());
        let untouched = app_server_turn_start_frame(9, "thr-1", "hi", &[], None, None, None);
        assert!(untouched["params"].get("serviceTier").is_none());
    }

    /// Every mode on its first turn and on resume: the flag sits where Codex CLI 0.171/0.172
    /// accepts it (`--sandbox` only on the parent `exec`), and Ask never reaches `exec`.
    #[test]
    fn codex_argv_per_mode_on_first_turn_and_resume() {
        let rows: [(ApprovalMode, Option<&str>, &[&str]); 6] = [
            (
                ApprovalMode::AutoApprove,
                None,
                &[
                    "exec",
                    "--sandbox",
                    "workspace-write",
                    "-c",
                    r#"approval_policy="never""#,
                    "-c",
                    "sandbox_workspace_write.exclude_tmpdir_env_var=true",
                    "-c",
                    "sandbox_workspace_write.exclude_slash_tmp=true",
                    "-c",
                    "sandbox_workspace_write.network_access=false",
                    "--json",
                    "--skip-git-repo-check",
                    "--model",
                    "gpt-5.4",
                    "-C",
                    "/repo/project",
                    "-",
                ],
            ),
            (
                ApprovalMode::AutoApprove,
                Some("thr-1"),
                &[
                    "exec",
                    "--sandbox",
                    "workspace-write",
                    "-c",
                    r#"approval_policy="never""#,
                    "-c",
                    "sandbox_workspace_write.exclude_tmpdir_env_var=true",
                    "-c",
                    "sandbox_workspace_write.exclude_slash_tmp=true",
                    "-c",
                    "sandbox_workspace_write.network_access=false",
                    "resume",
                    "--json",
                    "--skip-git-repo-check",
                    "--model",
                    "gpt-5.4",
                    "thr-1",
                    "-",
                ],
            ),
            (
                ApprovalMode::ReadOnly,
                None,
                &[
                    "exec",
                    "--sandbox",
                    "read-only",
                    "-c",
                    r#"approval_policy="never""#,
                    "--json",
                    "--skip-git-repo-check",
                    "--model",
                    "gpt-5.4",
                    "-C",
                    "/repo/project",
                    "-",
                ],
            ),
            (
                ApprovalMode::ReadOnly,
                Some("thr-1"),
                &[
                    "exec",
                    "--sandbox",
                    "read-only",
                    "-c",
                    r#"approval_policy="never""#,
                    "resume",
                    "--json",
                    "--skip-git-repo-check",
                    "--model",
                    "gpt-5.4",
                    "thr-1",
                    "-",
                ],
            ),
            (
                ApprovalMode::FullAccess,
                None,
                &[
                    "exec",
                    "--json",
                    "--skip-git-repo-check",
                    "--model",
                    "gpt-5.4",
                    "--dangerously-bypass-approvals-and-sandbox",
                    "-C",
                    "/repo/project",
                    "-",
                ],
            ),
            (
                ApprovalMode::FullAccess,
                Some("thr-1"),
                &[
                    "exec",
                    "resume",
                    "--json",
                    "--skip-git-repo-check",
                    "--model",
                    "gpt-5.4",
                    "--dangerously-bypass-approvals-and-sandbox",
                    "thr-1",
                    "-",
                ],
            ),
        ];
        for (mode, resume, expected) in rows {
            assert_eq!(
                exec_argv(mode, resume).unwrap(),
                expected,
                "{mode:?} {resume:?}"
            );
        }

        // Ask: `exec` cannot ask, so the builder refuses it on both turns and the app-server
        // thread is opened and resumed with the person as reviewer under `untrusted` (every
        // command and patch asked), limited to the project folder.
        for resume in [None, Some("thr-1")] {
            assert_eq!(
                exec_argv(ApprovalMode::Ask, resume).unwrap_err().code(),
                "invalid_spec"
            );
        }
        let thread = AppServerThread {
            cwd: Path::new("/repo"),
            model: Some("gpt-5.4"),
            policy: codex_thread_policy(ApprovalMode::Ask),
            developer_instructions: None,
            ephemeral: false,
            service_tier: None,
        };
        let start = app_server_thread_start_frame(2, &thread);
        let resume = app_server_thread_resume_frame(2, "thr-1", &thread);
        assert!(start["params"].get("developerInstructions").is_none());
        let instructed = AppServerThread {
            developer_instructions: Some("Follow the bot rules."),
            ..thread
        };
        assert_eq!(
            app_server_thread_resume_frame(3, "thr-1", &instructed)["params"]["developerInstructions"],
            "Follow the bot rules."
        );
        for frame in [&start, &resume] {
            assert_eq!(frame["params"]["approvalPolicy"], "untrusted");
            assert_eq!(frame["params"]["approvalsReviewer"], "user");
            assert_eq!(frame["params"]["sandbox"], "workspace-write");
            assert_eq!(
                frame["params"]["config"],
                json!({ "sandbox_workspace_write": {
                    "exclude_tmpdir_env_var": true,
                    "exclude_slash_tmp": true,
                    "network_access": false,
                }})
            );
            assert_eq!(frame["params"]["cwd"], "/repo");
        }
        assert_eq!(start["method"], "thread/start");
        assert_eq!(resume["method"], "thread/resume");
        assert_eq!(resume["params"]["threadId"], "thr-1");
        assert_eq!(
            CodexCliAdapter::new().transport_for(ApprovalMode::Ask),
            CodexTransportMode::AppServer
        );
        assert_eq!(
            CodexCliAdapter::new().transport_for(ApprovalMode::ReadOnly),
            CodexTransportMode::ExecJson
        );
    }

    #[test]
    fn interactive_tabs_can_steer_in_every_mode_and_scoped_tasks_keep_their_limits() {
        let adapter = CodexCliAdapter::new();
        let mut tab = SessionSpec::new("tab", "/repo");
        tab.hosted = true;
        for mode in [
            ApprovalMode::Ask,
            ApprovalMode::AutoApprove,
            ApprovalMode::ReadOnly,
            ApprovalMode::FullAccess,
        ] {
            assert_eq!(
                adapter.session_transport(&tab, mode),
                CodexTransportMode::AppServer
            );
        }
        tab.bot_coordinator = true;
        assert_eq!(
            adapter.session_transport(&tab, ApprovalMode::AutoApprove),
            CodexTransportMode::AppServer
        );
        for (ephemeral, no_tools) in [(true, false), (false, true)] {
            tab.ephemeral = ephemeral;
            tab.disable_tools = no_tools;
            assert_eq!(
                adapter.session_transport(&tab, ApprovalMode::ReadOnly),
                CodexTransportMode::ExecJson
            );
        }
    }

    #[test]
    fn worker_scratch_keep_on_resume_only_writes_to_its_own_root() {
        use crate::agent::worker_scratch::{ENV, Scratch};
        for location in ["work/KEEP.txt", "KEEP.txt"] {
            let temp = tempfile::tempdir().unwrap();
            let open = || Scratch::test_session(temp.path(), "thread").unwrap();
            let first = open();
            let path = first.path();
            let work = Path::new(&path);
            let keep = work.parent().unwrap().join(location);
            std::fs::write(&keep, "retain").unwrap();
            let copy = work.join("copy");
            std::fs::create_dir(&copy).unwrap();
            std::fs::write(copy.join("draft"), "protected").unwrap();
            drop(first);
            let resumed = Arc::new(open());
            assert_eq!(resumed.path(), path);
            assert!(
                resumed
                    .target(r#"rm -rf "$MOMO_SCRATCH_DIR/copy""#)
                    .is_none()
            );
            assert!(resumed.remove_copy(&copy).is_err());
            assert_eq!(
                std::fs::read_to_string(copy.join("draft")).unwrap(),
                "protected"
            );
            let other = Scratch::test_session(temp.path(), "another").unwrap();
            let mut runtime = app_server_runtime("worker", Some("thread"), mpsc::channel(1).0);
            let rt = Arc::get_mut(&mut runtime).unwrap();
            rt.spec.hosted = true;
            rt.spec.env.insert(ENV.into(), other.path());
            let policy = codex_thread_policy(ApprovalMode::AutoApprove);
            assert_eq!(rt.scratch_root(policy), None);
            rt.spec.worker_scratch = Some(resumed);
            assert_eq!(rt.scratch_root(policy), Some(path));
            rt.spec.bot_coordinator = true;
            assert_eq!(rt.scratch_root(policy), None);
            assert_eq!(std::fs::read_to_string(keep).unwrap(), "retain");
        }
    }

    #[test]
    fn worker_scratch_never_accepts_another_writable_root() {
        let mut result = json!({"sandbox":{"type":"workspaceWrite","writableRoots":["/issued"],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true}});
        let fit =
            |result: &Value| sandbox_fit_with_root(result, "workspace-write", Some("/issued"));
        assert_eq!(fit(&result), SandboxFit::Exact);
        assert!(matches!(
            sandbox_fit(&result, "workspace-write"),
            SandboxFit::Wider(_)
        ));
        for roots in [json!(["/issued", "/tmp"]), json!(["/other"]), json!([])] {
            result["sandbox"]["writableRoots"] = roots;
            assert!(matches!(fit(&result), SandboxFit::Wider(_)));
        }
    }

    #[test]
    fn thread_policy_check_reads_the_whole_policy_back() {
        let ask = codex_thread_policy(ApprovalMode::Ask);
        let workspace = |roots: Value, network: bool, tmpdir: bool, slash: bool| {
            json!({ "type": "workspaceWrite", "writableRoots": roots, "networkAccess": network,
                    "excludeTmpdirEnvVar": tmpdir, "excludeSlashTmp": slash })
        };
        let answered = |policy: &str, reviewer: &str, sandbox: Value| {
            json!({
                "thread": { "id": "thr-1" },
                "approvalPolicy": policy,
                "approvalsReviewer": reviewer,
                "sandbox": sandbox,
            })
        };
        let exact = workspace(json!([]), false, true, true);
        assert_eq!(
            verify_thread_policy(&answered("untrusted", "user", exact.clone()), ask).unwrap(),
            ("thr-1".to_owned(), SandboxFit::Exact)
        );
        // Narrower is no widening (Windows without its sandbox); the caller decides per mode.
        assert!(matches!(
            verify_thread_policy(
                &answered(
                    "untrusted",
                    "user",
                    json!({"type": "readOnly", "networkAccess": false})
                ),
                ask
            ),
            Ok((_, SandboxFit::Narrower(_)))
        ));
        for (policy, reviewer, sandbox) in [
            // `on-request` runs workspace writes without a card.
            ("on-request", "user", exact.clone()),
            ("never", "user", exact.clone()),
            ("untrusted", "auto_review", exact.clone()),
            // Codex's defaults: both temp folders writable.
            (
                "untrusted",
                "user",
                workspace(json!([]), false, false, false),
            ),
            (
                "untrusted",
                "user",
                workspace(json!([]), false, true, false),
            ),
            ("untrusted", "user", workspace(json!([]), true, true, true)),
            (
                "untrusted",
                "user",
                workspace(json!(["/tmp"]), false, true, true),
            ),
            ("untrusted", "user", json!({"type": "dangerFullAccess"})),
        ] {
            let error = verify_thread_policy(&answered(policy, reviewer, sandbox.clone()), ask)
                .unwrap_err();
            assert_eq!(error.code(), "protocol", "{policy} {reviewer} {sandbox}");
        }
        assert_eq!(
            sandbox_fit(
                &json!({"sandbox": {"type": "readOnly", "networkAccess": true}}),
                "read-only"
            ),
            SandboxFit::Wider(json!({"type": "readOnly", "networkAccess": true}).to_string())
        );
    }

    #[cfg(unix)]
    fn exit_status(code: i32) -> std::process::ExitStatus {
        use std::os::unix::process::ExitStatusExt as _;
        std::process::ExitStatus::from_raw(code << 8)
    }

    #[cfg(windows)]
    fn exit_status(code: i32) -> std::process::ExitStatus {
        use std::os::windows::process::ExitStatusExt as _;
        std::process::ExitStatus::from_raw(code as u32)
    }

    /// The prompt suggestion's one-off `codex exec` (`SessionSpec::ephemeral`, `disable_tools`): no rollout, allowed in
    /// a folder that is no Git repository (Codex refuses one without `--skip-git-repo-check`), and no tool; an ordinary
    /// session keeps its rollout and usual tools.
    #[test]
    fn an_ephemeral_exec_keeps_no_rollout_runs_outside_git_and_has_no_tools() {
        let home = tempfile::tempdir().unwrap();
        let mut spec = SessionSpec::new("momo-suggest-1", "/tmp/momo-suggest-x");
        spec.approval_mode = ApprovalMode::ReadOnly;
        spec.env.insert(
            "CODEX_HOME".to_owned(),
            home.path().to_string_lossy().into_owned(),
        );
        let args = |spec: &SessionSpec| {
            build_codex_exec_command(
                PathBuf::from("codex"),
                spec,
                &TurnInput::text("suggest"),
                None,
                false,
                None,
            )
            .unwrap()
            .args
        };
        let normal = args(&spec);
        for flag in [
            "--ephemeral",
            "features.shell_tool=false",
            "web_search=\"disabled\"",
        ] {
            assert!(!normal.iter().any(|arg| arg == flag), "{flag}: {normal:?}");
        }
        assert_eq!(
            normal[..6],
            [
                "exec",
                "--sandbox",
                "read-only",
                "-c",
                r#"approval_policy="never""#,
                "--json"
            ]
            .map(str::to_owned)
        );
        spec.ephemeral = true;
        spec.disable_tools = true;
        let suggest = args(&spec);
        let json = suggest.iter().position(|arg| arg == "--json").unwrap();
        let before_json = &suggest[..json];
        for flag in ["--ephemeral", "--skip-git-repo-check"] {
            assert_eq!(
                suggest.iter().filter(|arg| *arg == flag).count(),
                1,
                "{flag}: {suggest:?}"
            );
        }
        let configured: Vec<&str> = before_json
            .windows(2)
            .filter(|pair| pair[0] == "-c")
            .map(|pair| pair[1].as_str())
            .collect();
        for feature in ["shell_tool", "unified_exec", "view_image", "apps"] {
            let off = format!("features.{feature}=false");
            assert!(configured.contains(&off.as_str()), "{feature}: {suggest:?}");
        }
        // Never `--disable`: a Codex that does not know a name refuses to start.
        assert!(!suggest.iter().any(|arg| arg == "--disable"), "{suggest:?}");
        // An account whose config.toml declares no MCP server gets no override (a name it does not declare would
        // break Codex's load); declared servers are turned off by name (`a_throwaway_exec_skips_the_git_check_keeps_no_rollout_and_gets_no_tools`).
        assert!(!suggest.iter().any(|arg| arg.starts_with("mcp_servers")));
        assert!(
            before_json
                .iter()
                .any(|arg| arg == "web_search=\"disabled\"")
        );
        assert_eq!(suggest.last().map(String::as_str), Some("-"));
        // Interactive (Ask) sessions run on the app-server and never build an exec command.
        spec.approval_mode = ApprovalMode::Ask;
        assert!(
            build_codex_exec_command(
                PathBuf::from("codex"),
                &spec,
                &TurnInput::text("x"),
                None,
                false,
                None
            )
            .is_err()
        );
    }

    /// An ephemeral Codex session leaves no journal of Momo's behind.
    #[tokio::test]
    async fn an_ephemeral_codex_session_writes_no_journal() {
        let dir = tempfile::tempdir().unwrap();
        let journal_dir = dir.path().join("journals");
        let store = Arc::new(JournalStore::new(&journal_dir));
        let out = dir.path().join("codex-turn.jsonl");
        std::fs::write(
            &out,
            concat!(
                "{\"type\":\"thread.started\",\"thread_id\":\"thr-eph-1\"}\n",
                "{\"type\":\"item.completed\",\"item\":{\"id\":\"m1\",\"type\":\"agent_message\",\"text\":\"show the log\"}}\n",
                "{\"type\":\"turn.completed\"}\n"
            ),
        )
        .unwrap();
        #[cfg(windows)]
        let bin = {
            let path = dir.path().join("codex.cmd");
            std::fs::write(
                &path,
                format!(
                    "@echo off\r\nif \"%~1\"==\"--version\" (\r\necho codex-cli 0.172.0\r\nexit /b 0\r\n)\r\ntype \"{}\"\r\n",
                    out.display()
                ),
            )
            .unwrap();
            path
        };
        #[cfg(unix)]
        let bin = write_fake_cli(
            dir.path(),
            "codex",
            &format!(
                "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"codex-cli 0.172.0\"; exit 0; fi\ncat >/dev/null\ncat '{}'\n",
                out.display()
            ),
        );
        let adapter = CodexCliAdapter::with_binary(bin).with_journal_store(Arc::clone(&store));
        let mut spec = SessionSpec::new("momo-suggest-codex", dir.path());
        spec.approval_mode = ApprovalMode::ReadOnly;
        spec.ephemeral = true;
        spec.disable_tools = true;
        let (mut session, mut events) = start_session(&adapter, spec).await;
        send_text(&adapter, &session, "suggest").await;
        let mut text = String::new();
        while let Some(ev) = tokio::time::timeout(std::time::Duration::from_secs(15), events.recv())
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
    fn a_parser_rejection_names_the_installed_and_the_supported_versions() {
        assert_eq!(
            parse_codex_version("codex-cli 0.172.0").as_deref(),
            Some("0.172.0")
        );
        assert_eq!(
            parse_codex_version("codex-cli 0.171.0-alpha.13.2").as_deref(),
            Some("0.171.0-alpha.13.2")
        );
        let stderr = "error: unexpected argument '--full-auto' found\n\nUsage: codex exec [OPTIONS] [PROMPT]";
        let (code, message) =
            describe_codex_exit("codex CLI", Some("0.172.0"), exit_status(2), stderr);
        assert_eq!(code, "cli_version_unsupported");
        assert!(message.contains("Codex CLI 0.172.0 rejected"), "{message}");
        assert!(
            message.contains("unexpected argument '--full-auto'"),
            "{message}"
        );
        assert!(message.contains(CODEX_VERIFIED_VERSIONS), "{message}");
        assert!(!message.contains("exited with status 2"), "{message}");

        let (code, message) =
            describe_codex_exit("codex CLI", Some("0.172.0"), exit_status(1), "boom");
        assert_eq!(code, "cli_exit_error");
        assert_eq!(message, "codex CLI exited with status 1: boom");
    }

    #[test]
    fn command_stop_uses_cancel_only_when_explicitly_offered() {
        let command = CodexServerRequest::CommandApproval;
        for (params, expected) in [
            (json!({"availableDecisions":["accept","cancel"]}), "cancel"),
            (
                json!({"availableDecisions":["accept","decline","cancel"]}),
                "cancel",
            ),
            (
                json!({"availableDecisions":["accept","decline"]}),
                "decline",
            ),
            (json!({}), "decline"),
        ] {
            let answer = |decision| {
                app_server_approval_response_frame(json!(7), command, &params, &decision)
            };
            assert_eq!(
                answer(ApprovalDecision::Cancelled)["result"],
                json!({"decision":expected})
            );
            assert_eq!(
                answer(ApprovalDecision::Deny { reason: None })["result"],
                json!({"decision":"decline"})
            );
        }
    }

    #[test]
    fn approval_answers_take_the_shape_of_their_request() {
        let deny = ApprovalDecision::Deny { reason: None };
        let frame = |request, params: Value, decision: &ApprovalDecision| {
            app_server_approval_response_frame(json!(7), request, &params, decision)
        };
        let command = frame(CodexServerRequest::CommandApproval, json!({}), &deny);
        assert_eq!(command["id"], 7);
        assert_eq!(command["result"], json!({ "decision": "decline" }));
        assert_eq!(
            frame(
                CodexServerRequest::FileChangeApproval,
                json!({}),
                &ApprovalDecision::AllowSession
            )["result"],
            json!({ "decision": "acceptForSession" })
        );
        // Windows 0.172.0 offers no session approval and lists no decline.
        let windows_offer = json!({ "availableDecisions": ["accept", {"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["pwd"]}}, "cancel"] });
        assert_eq!(
            frame(
                CodexServerRequest::CommandApproval,
                windows_offer.clone(),
                &ApprovalDecision::AllowSession
            )["result"],
            json!({ "decision": "accept" })
        );
        assert_eq!(
            frame(CodexServerRequest::CommandApproval, windows_offer, &deny)["result"],
            json!({ "decision": "decline" })
        );
        let asked =
            json!({ "permissions": { "network": { "enabled": true }, "fileSystem": null } });
        assert_eq!(
            frame(
                CodexServerRequest::PermissionsApproval,
                asked.clone(),
                &ApprovalDecision::AllowOnce
            )["result"],
            json!({ "permissions": { "network": { "enabled": true } }, "scope": "turn" })
        );
        assert_eq!(
            frame(CodexServerRequest::PermissionsApproval, asked, &deny)["result"],
            json!({ "permissions": {}, "scope": "turn" })
        );
        assert_eq!(
            frame(
                CodexServerRequest::LegacyExecApproval,
                json!({}),
                &ApprovalDecision::AllowOnce
            )["result"],
            json!({ "decision": "approved" })
        );
        assert_eq!(
            frame(CodexServerRequest::LegacyPatchApproval, json!({}), &deny)["result"]["decision"]
                ["denied"]["rejection"],
            "Declined in Momo"
        );
        let refused = app_server_refusal_frame(
            json!("q1"),
            CodexServerRequest::UserInput,
            "item/tool/requestUserInput",
        );
        assert_eq!(refused["error"]["code"], -32601);
        let elicitation = app_server_refusal_frame(
            json!(3),
            CodexServerRequest::McpElicitation,
            "mcpServer/elicitation/request",
        );
        assert_eq!(elicitation["result"]["action"], "decline");
    }

    /// What the loopback `app-server` saw and did.
    #[derive(Default)]
    struct FakeCodex {
        // Release the config reply with true to resolve the command before that reply.
        config_release: Option<tokio::sync::oneshot::Receiver<bool>>,
        user_agent: Option<String>,
        approval_config: Option<Value>,
        management: Option<Value>,
        command_fields: Option<Value>,
        approval_method: Option<&'static str>,
        turns: u64,
        hold_open: bool,
        /// Approval request id → the turn it holds.
        held: HashMap<String, String>,
        /// Commands Codex ran because the person approved them.
        ran: u32,
        /// Runs `workspace-write` as `readOnly`, as 0.172.0 does on Windows without its sandbox.
        narrow_workspace: bool,
        accepts_unelevated: bool,
        windows_readiness: Option<&'static str>,
        /// The next steer is refused by the server with this JSON-RPC error.
        steer_error: Option<Value>,
        skip_command: bool,
        mcp_approval: bool,
        /// The MCP request is the server's own plain yes/no, without Codex's `_meta`.
        plain_form: bool,
        /// The thread that asks instead of the session's, and what `thread/read` names as parents.
        asker: Option<&'static str>,
        parents: HashMap<&'static str, &'static str>,
        resumed_turns: Vec<Value>,
        token_updates: Vec<Value>,
    }

    /// A stand-in for `codex app-server` 0.172.0: every turn asks to run one command outside
    /// the sandbox and runs it only on `accept`; the first turn also sends a request that is no
    /// approval. Every frame Momo sends is copied to `seen`.
    async fn fake_codex_app_server(
        stream: DuplexStream,
        state: Arc<StdMutex<FakeCodex>>,
        seen: mpsc::UnboundedSender<Value>,
    ) {
        let (reader, mut writer) = tokio::io::split(stream);
        let mut lines = BufReader::new(reader).lines();
        let mut out = Vec::new();
        let mut wait_for_cancel = false;
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let _ = seen.send(msg.clone());
            let id = msg["id"].clone();
            let params = &msg["params"];
            match msg["method"].as_str() {
                Some("initialize") => {
                    let server = state.lock().unwrap();
                    out.push(json!({ "id": id, "result": { "userAgent": server.user_agent.as_deref().unwrap_or("fake") } }))
                }
                Some("config/read") if params["includeLayers"] == true => {
                    let release = state.lock().unwrap().config_release.take();
                    if let Some(release) = release {
                        if release.await.unwrap() {
                            let turn = state.lock().unwrap().held.remove("101").unwrap();
                            out.push(json!({"method":"serverRequest/resolved","params":{"threadId":"thr-ask","requestId":101}}));
                            out.push(json!({"method":"turn/completed","params":{"threadId":"thr-ask","turn":{"id":turn,"status":"completed"}}}));
                        } else {
                            // The interrupt alone won't settle this server request.
                            wait_for_cancel = true;
                        }
                    }
                    let server = state.lock().unwrap();
                    out.push(match &server.approval_config {
                        Some(config) => json!({"id":id,"result":config}),
                        None => json!({"id":id,"error":{"code":-32603,"message":"config unavailable"}}),
                    });
                }
                Some("configRequirements/read") => {
                    let server = state.lock().unwrap();
                    out.push(match &server.management {
                        Some(config) => json!({"id":id,"result":config}),
                        None => json!({"id":id,"error":{"code":-32603,"message":"requirements unavailable"}}),
                    });
                }
                Some("config/read") => out.push(json!({"id":id,"result":{"config":{"mcp_servers":{"files":{"disabled_tools":["mine"]}}}}})),
                Some("thread/start" | "thread/resume") => {
                    if state.lock().unwrap().hold_open {
                        continue;
                    }
                    let thread = params["threadId"].as_str().unwrap_or("thr-ask");
                    let narrow = {
                        let state = state.lock().unwrap();
                        state.narrow_workspace && !(state.accepts_unelevated
                            && params["config"]["windows"]["sandbox"] == "unelevated")
                    };
                    // As 0.172.0: the workspace limits it reports are the ones it was given, and
                    // Codex's own defaults (both temp folders writable) where none were.
                    let limits = &params["config"]["sandbox_workspace_write"];
                    let sandbox = match params["sandbox"].as_str() {
                        Some("read-only") => json!({ "type": "readOnly", "networkAccess": false }),
                        Some("workspace-write") if narrow => {
                            json!({ "type": "readOnly", "networkAccess": false })
                        }
                        Some("workspace-write") => json!({
                            "type": "workspaceWrite",
                            "writableRoots": [],
                            "networkAccess": limits["network_access"].as_bool().unwrap_or(false),
                            "excludeTmpdirEnvVar": limits["exclude_tmpdir_env_var"].as_bool().unwrap_or(false),
                            "excludeSlashTmp": limits["exclude_slash_tmp"].as_bool().unwrap_or(false),
                        }),
                        _ => json!({ "type": "dangerFullAccess" }),
                    };
                    out.push(json!({ "id": id, "result": {
                        "thread": { "id": thread, "turns": state.lock().unwrap().resumed_turns },
                        "approvalPolicy": params["approvalPolicy"],
                        "approvalsReviewer": params["approvalsReviewer"],
                        "sandbox": sandbox,
                    }}));
                }
                Some("thread/read") => {
                    let thread = params["threadId"].as_str().unwrap_or_default();
                    let parent = state.lock().unwrap().parents.get(thread).copied();
                    out.push(json!({ "id": id, "result": { "thread": { "id": thread, "parentThreadId": parent } } }));
                }
                Some("turn/settings/update") => {
                    out.push(json!({"id":id,"result":{"status":"applied"}}));
                }
                Some("turn/steer") => {
                    let mut state = state.lock().unwrap();
                    let expected = &params["expectedTurnId"];
                    if let Some(error) = state.steer_error.take() {
                        out.push(json!({ "id": id, "error": error }));
                    } else if state.held.values().any(|turn| expected == turn) {
                        out.push(json!({ "id": id, "result": { "turnId": expected } }));
                    } else {
                        out.push(json!({ "id": id, "error": { "code": -32600, "message": "no active turn to steer" } }));
                    }
                }
                Some("turn/interrupt") if wait_for_cancel => {
                    wait_for_cancel = false;
                    out.push(json!({"id":id,"result":{}}));
                }
                Some("turn/interrupt") => {
                    // 0.172.0 refuses an interrupt that does not name its turn.
                    let Some(turn) = params["turnId"].as_str() else {
                        out.push(json!({ "id": id, "error": { "code": -32600, "message": "Invalid request: missing field `turnId`" } }));
                        continue_write(&mut writer, &mut out).await;
                        continue;
                    };
                    out.push(json!({ "id": id, "result": {} }));
                    let held: Vec<String> = {
                        let mut state = state.lock().unwrap();
                        let ids: Vec<String> = state
                            .held
                            .iter()
                            .filter(|(_, t)| t.as_str() == turn)
                            .map(|(k, _)| k.clone())
                            .collect();
                        for key in &ids {
                            state.held.remove(key);
                        }
                        ids
                    };
                    if !held.is_empty() {
                        out.push(json!({ "method": "turn/completed", "params": { "threadId": "thr-ask", "turn": { "id": turn, "status": "interrupted" } } }));
                    }
                }
                // As 0.180.0: an empty answer, and the turn's id only with its `turn/started`.
                Some("thread/compact/start") => out.push(json!({ "id": id, "result": {} })),
                Some("windowsSandbox/readiness") => {
                    let status = state.lock().unwrap().windows_readiness.unwrap_or("notConfigured");
                    out.push(json!({ "id": id, "result": { "status": status } }));
                }
                Some("turn/start") => {
                    let thread = params["threadId"].as_str().unwrap_or_default().to_owned();
                    let (turn, request) = {
                        let mut state = state.lock().unwrap();
                        state.turns += 1;
                        let turn = format!("t{}", state.turns);
                        let request = 100 + state.turns;
                        state.held.insert(request.to_string(), turn.clone());
                        (turn, request)
                    };
                    out.push(json!({ "id": id, "result": { "turn": { "id": turn } } }));
                    out.push(json!({ "method": "turn/started", "params": { "threadId": thread, "turn": { "id": turn } } }));
                    for update in state.lock().unwrap().token_updates.drain(..) {
                        out.push(json!({"method":"thread/tokenUsage/updated","params":{
                            "threadId":thread, "turnId":turn, "tokenUsage":update
                        }}));
                    }
                    if turn == "t1" {
                        out.push(json!({ "id": "uin-1", "method": "item/tool/requestUserInput", "params": { "threadId": thread, "turnId": turn, "itemId": "q", "questions": [], "isBlocking": true, "autoResolutionMs": null } }));
                    }
                    // The first turn offers no session approval, as 0.172.0's command requests do.
                    let offered = if turn == "t1" {
                        json!(["accept", "cancel"])
                    } else {
                        json!(["accept", "acceptForSession", "decline", "cancel"])
                    };
                    let (thread, turn) = match state.lock().unwrap().asker {
                        Some(asker) => (asker.to_owned(), "t-subagent".to_owned()),
                        None => (thread, turn),
                    };
                    if state.lock().unwrap().plain_form {
                        out.push(json!({"id":request,"method":"mcpServer/elicitation/request","params":{
                            "threadId":thread,"turnId":turn,"serverName":"mine","mode":"form",
                            "message":"Go on?","requestedSchema":{"type":"object","properties":{}}
                        }}));
                    } else if state.lock().unwrap().mcp_approval {
                        out.push(json!({"id":request,"method":"mcpServer/elicitation/request","params":{
                            "threadId":thread,"turnId":turn,"serverName":"momo","mode":"form",
                            "message":"Allow the momo MCP server to run tool \"momo_item\"?",
                            "requestedSchema":{"type":"object","properties":{}},
                            "_meta":{"codex_approval_kind":"mcp_tool_call","tool_name":"momo_item","tool_params":{"action":"list"}}
                        }}));
                    } else if !state.lock().unwrap().skip_command {
                        let mut approval = json!({
                            "threadId": thread, "turnId": turn, "itemId": "cmd", "startedAtMs": 1,
                            "environmentId": null, "command": "touch outside", "cwd": "/repo",
                            "reason": "needs to write outside the workspace",
                            "availableDecisions": offered,
                        });
                        if let Some(fields) = &state.lock().unwrap().command_fields {
                            let params = approval.as_object_mut().unwrap();
                            params.remove("reason");
                            params.extend(fields.as_object().unwrap().clone());
                        }
                        let method = state.lock().unwrap().approval_method.unwrap_or("item/commandExecution/requestApproval");
                        out.push(json!({ "id": request, "method": method, "params":approval }));
                    }
                }
                None if msg.get("result").is_some() || msg.get("error").is_some() => {
                    let key = crate::agent::parsers::codex_stream::codex_request_key(&id);
                    let turn = state.lock().unwrap().held.remove(&key);
                    if let Some(turn) = turn {
                        if msg["result"]["decision"] == "accept" {
                            state.lock().unwrap().ran += 1;
                        }
                        out.push(json!({ "method": "serverRequest/resolved", "params": { "threadId": "thr-ask", "requestId": id } }));
                        out.push(json!({ "method": "turn/completed", "params": { "threadId": "thr-ask", "turn": { "id": turn, "status": "completed" } } }));
                    }
                }
                _ => {}
            }
            if !continue_write(&mut writer, &mut out).await {
                return;
            }
        }
    }

    async fn continue_write(
        writer: &mut tokio::io::WriteHalf<DuplexStream>,
        out: &mut Vec<Value>,
    ) -> bool {
        for frame in out.drain(..) {
            let mut line = frame.to_string();
            line.push('\n');
            if writer.write_all(line.as_bytes()).await.is_err() {
                return false;
            }
        }
        true
    }

    fn loopback_codex(
        state: &Arc<StdMutex<FakeCodex>>,
        seen: &mpsc::UnboundedSender<Value>,
    ) -> CodexCliAdapter {
        let state = Arc::clone(state);
        let seen = seen.clone();
        CodexCliAdapter::with_binary("/nonexistent/momo-test/codex").with_loopback_app_server(
            move || {
                let (client, server) = tokio::io::duplex(64 * 1024);
                tokio::spawn(fake_codex_app_server(
                    server,
                    Arc::clone(&state),
                    seen.clone(),
                ));
                client
            },
        )
    }

    async fn next_event(
        events: &mut crate::agent::adapter::AgentEventStream,
        wanted: impl Fn(&AgentEvent) -> bool,
    ) -> AgentEvent {
        // A guard against a hang, not a wait: every event below is already on its way.
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let event = events.recv().await.expect("event stream ended");
                if wanted(&event) {
                    return event;
                }
            }
        })
        .await
        .expect("event never came")
    }

    async fn next_seen(
        seen: &mut mpsc::UnboundedReceiver<Value>,
        wanted: impl Fn(&Value) -> bool,
    ) -> Value {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let frame = seen.recv().await.expect("server gone");
                if wanted(&frame) {
                    return frame;
                }
            }
        })
        .await
        .expect("frame never came")
    }

    #[tokio::test]
    async fn cancelling_a_codex_open_releases_only_its_server() {
        let state = Arc::new(StdMutex::new(FakeCodex::default()));
        let (seen, mut frames) = mpsc::unbounded_channel();
        let adapter = loopback_codex(&state, &seen).with_idle_timeout(Duration::ZERO);
        let mut live = adapter
            .start(SessionSpec::new("live", "/repo"))
            .await
            .unwrap();
        next_seen(&mut frames, |f| f["method"] == "thread/start").await;
        let live_server = adapter.session_server_id(&live).unwrap();
        state.lock().unwrap().hold_open = true;

        for (name, mode, method) in [
            ("new", ApprovalMode::Ask, "thread/start"),
            ("resume", ApprovalMode::Ask, "thread/resume"),
            ("probe", ApprovalMode::AutoApprove, "thread/start"),
        ] {
            let mut spec = SessionSpec::new(name, "/repo");
            spec.approval_mode = mode;
            if method == "thread/resume" {
                spec.resume = Some(ResumeHandle::new(adapter.id(), "existing"));
            }
            // Cancel only after the server has the request, before it answers.
            let mut opening = adapter.start(spec);
            tokio::select! {
                result = &mut opening => panic!("unexpected open: {result:?}"),
                _ = next_seen(&mut frames, |f| f["method"] == method) => {}
            }
            assert_eq!(adapter.shared_pool_stats(), (2, 0));
            drop(opening);
            assert_eq!(adapter.shared_pool_stats(), (1, 0), "{name}");
            assert_eq!(adapter.session_server_id(&live), Some(live_server));
        }
        adapter.stop(&mut live).await.unwrap();
        assert_eq!(adapter.shared_pool_stats(), (0, 0));
    }

    #[tokio::test]
    async fn codex_turn_overrides_do_not_replace_session_model_or_speed() {
        use crate::agent::speed::SpeedMode;
        for resume in [false, true] {
            let state = Arc::new(StdMutex::new(FakeCodex {
                plain_form: true,
                ..Default::default()
            }));
            let (tx, mut seen) = mpsc::unbounded_channel();
            let adapter = loopback_codex(&state, &tx);
            let mut spec = SessionSpec::new("options", "/repo");
            spec.hosted = true;
            spec.approval_mode = ApprovalMode::FullAccess;
            spec.model = Some("gpt-6.3-astra".into());
            spec.speed = SpeedMode::Fast;
            if resume {
                spec.resume = Some(ResumeHandle::new(adapter.id(), "thr-ask"));
            }
            let (mut session, mut events) = start_session(&adapter, spec).await;
            let method = if resume {
                "thread/resume"
            } else {
                "thread/start"
            };
            let open = next_seen(&mut seen, |f| f["method"] == method).await;
            assert_eq!(open["params"]["serviceTier"], "priority");
            assert_eq!(open["params"]["model"], "gpt-6.3-astra");
            for (speed, model, level, tier) in [
                (
                    Some(SpeedMode::Ultrafast),
                    Some("gpt-6.2-sol"),
                    "ultra",
                    "ultrafast",
                ),
                (Some(SpeedMode::Standard), None, "low", "default"),
                (None, None, "high", "priority"),
            ] {
                let mut input = TurnInput::text("next");
                input.model_override = model.map(str::to_owned);
                input.speed = speed;
                input.effort = Some(level.into());
                adapter.send_turn(&session, input).await.unwrap();
                let frame = next_seen(&mut seen, |f| f["method"] == "turn/start").await;
                let params = &frame["params"];
                assert_eq!(params["effort"], level);
                assert_eq!(params["serviceTier"], tier);
                assert_eq!(params["model"], model.unwrap_or("gpt-6.3-astra"));
                next_event(&mut events, |e| {
                    matches!(e, AgentEvent::TurnFinished { .. })
                })
                .await;
            }
            adapter.stop(&mut session).await.unwrap();
        }
    }

    #[tokio::test]
    async fn codex_app_server_home_reference_reaches_only_the_current_turn() {
        let state = Arc::new(StdMutex::new(FakeCodex {
            plain_form: true,
            ..Default::default()
        }));
        let (tx, mut seen) = mpsc::unbounded_channel();
        let adapter = loopback_codex(&state, &tx);
        let mut spec = SessionSpec::new("home-codex", "/repo");
        spec.hosted = true;
        let expected = super::super::test_steps::home_reference_turns(&adapter, spec).await;
        for text in expected {
            let turn = next_seen(&mut seen, |frame| frame["method"] == "turn/start").await;
            assert_eq!(
                turn["params"]["input"],
                json!([{"type":"text","text":text}])
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_exec_home_reference_reaches_only_the_current_stdin() {
        let dir = tempfile::tempdir().unwrap();
        let bin = write_fake_cli(
            dir.path(),
            "codex",
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.172.0"; exit 0; fi
cat >> inputs
echo '{"type":"thread.started","thread_id":"thr-home"}'
echo '{"type":"turn.completed"}'
"#,
        );
        let adapter = CodexCliAdapter::with_binary(bin);
        let spec = SessionSpec::new("home-codex-exec", dir.path());
        let [first, second] = super::super::test_steps::home_reference_turns(&adapter, spec).await;
        let sent = std::fs::read_to_string(dir.path().join("inputs")).unwrap();
        assert_eq!(sent, format!("{first}\n{second}\n"));
    }

    #[tokio::test]
    async fn hosted_bot_steers_in_order_with_workspace_limits_and_no_session_grants() {
        let state = Arc::new(StdMutex::new(FakeCodex {
            skip_command: true,
            ..Default::default()
        }));
        let (tx, mut seen) = mpsc::unbounded_channel();
        let adapter = loopback_codex(&state, &tx);
        let mut spec = SessionSpec::new("bot-steer", "/bot");
        spec.hosted = true;
        spec.bot_coordinator = true;
        spec.approval_mode = ApprovalMode::FullAccess;
        let mut session = adapter.start(spec).await.unwrap();
        assert!(session.capabilities().mid_turn_steer);
        let runtime = lookup_session(&adapter.sessions, &session).unwrap();
        assert_eq!(runtime.current_approval_mode(), ApprovalMode::AutoApprove);
        assert!(!runtime.allows_session_grants());
        let opened = next_seen(&mut seen, |f| f["method"] == "thread/start").await;
        assert_eq!(opened["params"]["sandbox"], "workspace-write");
        assert_eq!(opened["params"]["approvalPolicy"], "never");
        let mut first = TurnInput::text("start");
        first.turn_gen = Some(7);
        adapter.send_turn(&session, first).await.unwrap();
        for text in ["one", "two"] {
            let mut input = TurnInput::text(text);
            input.turn_gen = Some(7);
            input.auto_levels = vec!["low".into(), "high".into()];
            input.effort = Some("high".into());
            adapter.steer(&session, input).await.unwrap();
            let update = next_seen(&mut seen, |f| f["method"] == "turn/settings/update").await;
            assert_eq!(update["params"]["effort"], "high");
            let frame = next_seen(&mut seen, |f| f["method"] == "turn/steer").await;
            assert_eq!(
                update["params"]["turnId"],
                frame["params"]["expectedTurnId"]
            );
            assert_eq!(frame["params"]["input"][0]["text"], text);
        }
        adapter.stop(&mut session).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn hosted_bot_scoped_turn_is_read_only_then_steering_is_restored() {
        let dir = tempfile::tempdir().unwrap();
        let bin = write_fake_cli(
            dir.path(),
            "codex",
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.172.0"; exit 0; fi
cat >/dev/null
printf '%s\n' "$@" > arguments
echo '{"type":"thread.started","thread_id":"thr-ask"}'
echo '{"type":"turn.started","turn_id":"scoped"}'
echo '{"type":"turn.completed"}'
"#,
        );
        let state = Arc::new(StdMutex::new(FakeCodex {
            skip_command: true,
            ..Default::default()
        }));
        let (tx, mut seen) = mpsc::unbounded_channel();
        let mut adapter = loopback_codex(&state, &tx);
        adapter.binary = CliBinary::Path(bin);
        let mut spec = SessionSpec::new("bot-scoped", dir.path());
        spec.env.insert(
            "CODEX_HOME".into(),
            dir.path().to_string_lossy().into_owned(),
        );
        spec.hosted = true;
        spec.bot_coordinator = true;
        spec.approval_mode = ApprovalMode::FullAccess;
        let (mut session, mut events) = start_session(&adapter, spec).await;
        let mut scoped = TurnInput::text("memory upkeep");
        scoped.turn_gen = Some(1);
        scoped.permission_scope = Some(crate::agent::TurnPermissionScope::MemoryUpkeep);
        adapter.send_turn(&session, scoped).await.unwrap();
        let end = next_event(&mut events, |e| {
            matches!(e, AgentEvent::TurnFinished { .. })
        })
        .await;
        assert!(
            matches!(
                end,
                AgentEvent::TurnFinished {
                    reason: TurnFinishReason::Completed,
                    ..
                }
            ),
            "{end:?}"
        );
        let args = std::fs::read_to_string(dir.path().join("arguments")).unwrap();
        assert!(args.contains("--sandbox\nread-only\n"), "{args}");
        assert!(!args.contains("workspace-write") && !args.contains("bypass"));
        let mut next = TurnInput::text("continue");
        next.turn_gen = Some(2);
        adapter.send_turn(&session, next).await.unwrap();
        let resumed = next_seen(&mut seen, |f| f["method"] == "thread/resume").await;
        assert_eq!(resumed["params"]["sandbox"], "workspace-write");
        let mut input = TurnInput::text("redirect");
        input.turn_gen = Some(2);
        adapter.steer(&session, input).await.unwrap();
        next_seen(&mut seen, |f| f["method"] == "turn/steer").await;
        adapter.stop(&mut session).await.unwrap();
    }

    #[tokio::test]
    async fn codex_steers_the_just_started_turn_without_replacing_it_or_answering_its_approval() {
        let state = Arc::new(StdMutex::new(FakeCodex::default()));
        let (seen_tx, mut seen) = mpsc::unbounded_channel();
        let adapter = loopback_codex(&state, &seen_tx);
        let (mut session, mut events) =
            start_session(&adapter, SessionSpec::new("steer", "/repo")).await;
        let mut first = TurnInput::text("one");
        first.turn_gen = Some(7);
        adapter.send_turn(&session, first).await.unwrap();

        // No intervening yield to the server: its turn id is still on the way.
        let mut extra = TurnInput::text("also check these");
        extra.turn_gen = Some(7);
        extra.attachments = crate::agent::attachments::pictures();
        extra.model_override = Some("next-turn-model".into());
        adapter.steer(&session, extra).await.unwrap();
        let frame = next_seen(&mut seen, |f| f["method"] == "turn/steer").await;
        assert_eq!(
            frame["params"],
            json!({
                "threadId": "thr-ask",
                "expectedTurnId": "t1",
                "input": [
                    {"type":"text","text":"also check these"},
                    {"type":"image","url":"data:image/png;base64,AQ=="},
                    {"type":"image","url":"data:image/png;base64,Ag=="},
                ]
            })
        );
        next_event(&mut events, |e| {
            matches!(e, AgentEvent::ApprovalRequested { .. })
        })
        .await;
        let mut stale = TurnInput::text("for the previous turn");
        stale.turn_gen = Some(6);
        assert!(matches!(
            adapter.steer(&session, stale).await,
            Err(AgentError::UnsupportedCapability { .. })
        ));
        for (code, message, fallback) in [
            (-32601, "Method not found", true),
            (-32600, "no active turn to steer", true),
            (-32600, "invalid input", false),
        ] {
            state.lock().unwrap().steer_error = Some(json!({"code": code, "message": message}));
            let error = adapter
                .steer(&session, TurnInput::text("rejected"))
                .await
                .unwrap_err();
            assert_eq!(
                matches!(error, AgentError::UnsupportedCapability { .. }),
                fallback
            );
        }
        assert_eq!(state.lock().unwrap().held["101"], "t1");
        adapter
            .respond_approval(&session, "101", ApprovalDecision::AllowOnce)
            .await
            .unwrap();
        let finished = next_event(&mut events, |e| {
            matches!(e, AgentEvent::TurnFinished { .. })
        })
        .await;
        assert!(matches!(
            finished,
            AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed,
                ..
            }
        ));
        assert_eq!(state.lock().unwrap().turns, 1);
        assert_eq!(state.lock().unwrap().ran, 1);
        let transcript = adapter.session_messages(&session).await;
        assert_eq!(transcript.len(), 2, "{transcript:?}");
        assert_eq!(transcript[1]["content"][0]["text"], "also check these");
        assert!(matches!(
            adapter.steer(&session, TurnInput::text("late")).await,
            Err(AgentError::UnsupportedCapability { .. })
        ));
        adapter.stop(&mut session).await.unwrap();
    }

    fn command_host(root: &Path) -> FakeCodex {
        FakeCodex {
            user_agent: Some("momo/0.180.0 (fixture)".into()),
            approval_config: Some(json!({
                "config":{},
                "layers":[
                    {"name":{"type":"system","file":root.join("system/config.toml")},"config":{}},
                    {"name":{"type":"user","file":root.join("user/config.toml")},"config":{}},
                    {"name":{"type":"project","dotCodexFolder":root.join(".codex")},"config":{}},
                    {"name":{"type":"sessionFlags"},"config":{}}
                ]
            })),
            management: Some(json!({"requirements":null})),
            command_fields: Some(json!({
                "kind":"command", "environmentId":"local", "command":"rm -rf fixture-db",
                "cwd":root, "proposedExecpolicyAmendment":["rm","-rf","fixture-db"]
            })),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn full_access_worker_accepts_scratch_db_commands_once_on_start_and_resume() {
        use crate::agent::worker_scratch::{ENV, Scratch};
        for (version, resume) in [("0.180.0", false), ("0.181.1", true)] {
            let root = tempfile::tempdir().unwrap();
            let scratch = Arc::new(Scratch::new().unwrap());
            let mut host = command_host(root.path());
            host.user_agent = Some(format!("momo/{version} (fixture)"));
            let state = Arc::new(StdMutex::new(host));
            let (tx, mut seen) = mpsc::unbounded_channel();
            let adapter = loopback_codex(&state, &tx);
            let mut spec = SessionSpec::new("db-worker", root.path());
            spec.hosted = true;
            spec.env.insert(ENV.into(), scratch.path());
            spec.worker_scratch = Some(scratch);
            spec.approval_mode = ApprovalMode::FullAccess;
            if resume {
                let rules = root.path().join("user/rules");
                std::fs::create_dir_all(&rules).unwrap();
                std::fs::write(
                    rules.join("default.rules"),
                    r#"prefix_rule(pattern=["ls"], decision="allow")"#,
                )
                .unwrap();
                spec.resume = Some(ResumeHandle::new(adapter.id(), "thr-ask"));
            }
            let (mut session, mut events) = start_session(&adapter, spec).await;
            let method = if resume {
                "thread/resume"
            } else {
                "thread/start"
            };
            let opened = next_seen(&mut seen, |f| f["method"] == method).await;
            assert_eq!(opened["params"]["sandbox"], "danger-full-access");
            for cmd in [
                r#"/bin/zsh -lc 'initdb -D "$MOMO_SCRATCH_DIR/db"'"#,
                r#"/bin/zsh -lc 'rm -rf "$MOMO_SCRATCH_DIR/db"'"#,
                r#"pwsh.exe -Command "initdb -D $env:MOMO_SCRATCH_DIR\db""#,
                r#"pwsh.exe -Command "Remove-Item -LiteralPath $env:MOMO_SCRATCH_DIR\db -Recurse -Force""#,
            ] {
                state.lock().unwrap().command_fields.as_mut().unwrap()["command"] = json!(cmd);
                let (asked, events_seen) =
                    ask_turn(&adapter, &session, &mut events, cmd, None).await;
                assert_eq!(asked, 0, "{cmd}: {events_seen:?}");
                let read = next_seen(&mut seen, |f| {
                    f["method"] == "config/read" && f["params"]["includeLayers"] == true
                })
                .await;
                assert_eq!(read["params"]["cwd"], json!(root.path()));
                let answer = next_seen(&mut seen, |f| f["result"]["decision"].is_string()).await;
                assert_eq!(answer["result"], json!({"decision":"accept"}));
            }
            assert_eq!(state.lock().unwrap().ran, 4);
            adapter.stop(&mut session).await.unwrap();
        }
    }

    async fn finish_during_command_lookup(stop: bool, config_error: bool) {
        let root = tempfile::tempdir().unwrap();
        let (release, gate) = tokio::sync::oneshot::channel();
        let mut host = command_host(root.path());
        host.config_release = Some(gate);
        let valid = host.approval_config.clone();
        if config_error {
            host.approval_config = None;
        }
        let state = Arc::new(StdMutex::new(host));
        let (tx, mut seen) = mpsc::unbounded_channel();
        let adapter = loopback_codex(&state, &tx);
        let mut spec = SessionSpec::new("db-stop", root.path());
        spec.hosted = true;
        spec.approval_mode = ApprovalMode::FullAccess;
        let (mut session, mut events) = start_session(&adapter, spec).await;
        send_text(&adapter, &session, "delete").await;
        next_seen(&mut seen, |f| {
            f["method"] == "config/read" && f["params"]["includeLayers"] == true
        })
        .await;
        if stop {
            adapter.interrupt(&session).await.unwrap();
        }
        release.send(!stop).unwrap();
        next_event(&mut events, |event| {
            assert!(
                !matches!(event, AgentEvent::ApprovalRequested { .. }),
                "{event:?}"
            );
            matches!(event, AgentEvent::TurnFinished { .. })
        })
        .await;
        assert!(state.lock().unwrap().held.is_empty());
        assert_eq!(state.lock().unwrap().ran, 0);
        if stop {
            let reply = next_seen(&mut seen, |f| f["id"] == 101).await;
            assert_eq!(reply["result"]["decision"], "cancel");
        }
        // The next turn must still run. Its reply fences any extra answer to the first.
        state.lock().unwrap().approval_config = valid;
        let (asked, _) = ask_turn(&adapter, &session, &mut events, "next", None).await;
        assert_eq!(asked, 0);
        let reply = next_seen(&mut seen, |f| {
            assert_ne!(f["id"], 101, "answered a resolved request");
            f["id"] == 102
        })
        .await;
        assert_eq!(reply["result"]["decision"], "accept");
        adapter.stop(&mut session).await.unwrap();
    }

    #[tokio::test]
    async fn full_access_stop_during_lookup_cancels_the_pending_command() {
        for error in [false, true] {
            finish_during_command_lookup(true, error).await;
        }
    }

    #[tokio::test]
    async fn full_access_resolution_during_lookup_never_reopens_the_card() {
        for error in [false, true] {
            finish_during_command_lookup(false, error).await;
        }
    }

    #[tokio::test]
    async fn full_access_worker_keeps_uncertain_or_protected_requests_interactive() {
        use super::super::codex_shared::PROXY_MARKER;
        for case in [
            "reason",
            "file",
            "permission request",
            "permissions",
            "network",
            "network amendment",
            "stdin",
            "human",
            "retry",
            "remote environment",
            "subagent",
            "missing accept",
            "missing kind",
            "managed",
            "managed layer",
            "system policy",
            "missing requirements",
            "config error",
            "requirements error",
            "unknown layer",
            "missing layers",
            "prompt",
            "forbidden",
            "unreadable",
            "unknown rule",
            "old",
            "unknown",
            "invalid",
            "prerelease",
            "proxy env",
            "proxy config",
            "proxy layer",
            "invalid policy",
            "bot full access",
            "ask",
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut host = command_host(root.path());
            let fields = host.command_fields.as_mut().unwrap();
            let config = host.approval_config.as_mut().unwrap();
            let mut spec = SessionSpec::new("protected", root.path());
            spec.hosted = true;
            spec.approval_mode = ApprovalMode::FullAccess;
            match case {
                "reason" => fields["reason"] = json!("requires approval by policy"),
                "file" => host.approval_method = Some("item/fileChange/requestApproval"),
                "permission request" => {
                    host.approval_method = Some("item/permissions/requestApproval")
                }
                "permissions" => fields["additionalPermissions"] = json!({}),
                "network" => fields["networkApprovalContext"] = json!({"host":"example.test"}),
                "network amendment" => fields["proposedNetworkPolicyAmendments"] = json!([]),
                "stdin" => fields["kind"] = json!("writeStdin"),
                "human" => fields["kind"] = json!("humanCommand"),
                "retry" => fields["approvalId"] = json!("retry"),
                "remote environment" => fields["environmentId"] = json!("foreign"),
                "subagent" => {
                    host.asker = Some("child");
                    host.parents.insert("child", "thr-ask");
                }
                "missing accept" => fields["availableDecisions"] = json!(["cancel"]),
                "missing kind" => fields["kind"] = Value::Null,
                "managed" => host.management = Some(json!({"requirements":{}})),
                "managed layer" => config["layers"][3]["name"]["type"] = json!("enterpriseManaged"),
                "system policy" => config["layers"][0]["config"] = json!({"model":"managed"}),
                "missing requirements" => host.management = Some(json!({})),
                "config error" => host.approval_config = None,
                "requirements error" => host.management = None,
                "unknown layer" => config["layers"][3]["name"]["type"] = json!("other"),
                "missing layers" => config["layers"] = Value::Null,
                "prompt" | "forbidden" | "unreadable" | "unknown rule" => {
                    let layer = match case {
                        "prompt" => "user",
                        "forbidden" => ".codex",
                        _ => "system",
                    };
                    let rules = root.path().join(layer).join("rules");
                    std::fs::create_dir_all(&rules).unwrap();
                    let file = rules.join("test.rules");
                    match case {
                        "unreadable" => std::fs::write(file, [0xff]).unwrap(),
                        "unknown rule" => std::fs::write(file, "unknown()").unwrap(),
                        _ => std::fs::write(
                            file,
                            format!(r#"prefix_rule(pattern=["rm"], decision="{case}")"#),
                        )
                        .unwrap(),
                    }
                }
                "old" => host.user_agent = Some("momo/0.179.9".into()),
                "prerelease" => host.user_agent = Some("momo/0.180.0-alpha.1".into()),
                "unknown" => host.user_agent = None,
                "invalid" => host.user_agent = Some("momo/1.x".into()),
                "proxy env" => {
                    spec.env.insert(PROXY_MARKER.into(), "1".into());
                }
                "proxy config" => {
                    config["config"]["shell_environment_policy"]["set"][PROXY_MARKER] = json!("0")
                }
                "proxy layer" => {
                    config["layers"][3]["config"]["shell_environment_policy"]["set"][PROXY_MARKER] =
                        json!("1")
                }
                "invalid policy" => config["config"]["shell_environment_policy"] = json!("?"),
                "bot full access" => spec.bot_coordinator = true,
                "ask" => spec.approval_mode = ApprovalMode::Ask,
                _ => unreachable!(),
            }
            let state = Arc::new(StdMutex::new(host));
            let (tx, mut seen) = mpsc::unbounded_channel();
            let adapter = loopback_codex(&state, &tx);
            let (mut session, mut events) = start_session(&adapter, spec).await;
            let (asked, _) = ask_turn(&adapter, &session, &mut events, case, None).await;
            assert_eq!(asked, u32::from(case != "bot full access"), "{case}");
            let reply = next_seen(&mut seen, |f| f["id"] == 101 && f.get("result").is_some()).await;
            if case == "permission request" {
                assert_eq!(reply["result"]["permissions"], json!({}));
            } else {
                assert_eq!(reply["result"]["decision"], "decline", "{case}");
            }
            assert_eq!(state.lock().unwrap().ran, 0, "{case}");
            adapter.stop(&mut session).await.unwrap();
        }
    }

    /// #982: Codex refused `Remove-Item -Force` in a Full Access worker ("blocked by policy")
    /// because the thread said `never`. It asks now, and the card's answer decides.
    #[tokio::test]
    async fn a_full_access_tab_keeps_reasoned_approvals_on_unknown_servers() {
        assert_eq!(
            codex_exec_policy_args(ApprovalMode::FullAccess)
                .unwrap()
                .child,
            ["--dangerously-bypass-approvals-and-sandbox"],
            "one-off exec has nobody to ask"
        );
        for (decision, wire, ran) in [
            (ApprovalDecision::Deny { reason: None }, "decline", 0),
            (ApprovalDecision::AllowOnce, "accept", 1),
        ] {
            let state = Arc::new(StdMutex::new(FakeCodex::default()));
            let (tx, mut seen) = mpsc::unbounded_channel();
            let adapter = loopback_codex(&state, &tx);
            let mut spec = SessionSpec::new("tab-full", "/repo");
            spec.hosted = true;
            spec.approval_mode = ApprovalMode::FullAccess;
            let (mut session, mut events) = start_session(&adapter, spec).await;
            let opened = next_seen(&mut seen, |f| f["method"] == "thread/start").await;
            assert_eq!(opened["params"]["approvalPolicy"], "on-request");
            assert_eq!(opened["params"]["approvalsReviewer"], "user");
            assert_eq!(opened["params"]["sandbox"], "danger-full-access");
            send_text(&adapter, &session, "clean up").await;
            let AgentEvent::ApprovalRequested { request_id, .. } = next_event(&mut events, |e| {
                matches!(e, AgentEvent::ApprovalRequested { .. })
            })
            .await
            else {
                unreachable!()
            };
            assert_eq!(
                state.lock().unwrap().ran,
                0,
                "nothing runs before the answer"
            );
            adapter
                .respond_approval(&session, &request_id, decision)
                .await
                .unwrap();
            let answer = next_seen(&mut seen, |f| f["result"]["decision"].is_string()).await;
            assert_eq!(answer["result"]["decision"], wire);
            next_event(&mut events, |e| {
                matches!(e, AgentEvent::TurnFinished { .. })
            })
            .await;
            assert_eq!(state.lock().unwrap().ran, ran);
            adapter.stop(&mut session).await.unwrap();
        }
    }

    /// `on-request` asks about MCP calls `never` let through. Full Access keeps them card-free.
    #[tokio::test]
    async fn a_full_access_tab_raises_no_card_for_an_mcp_call() {
        let state = Arc::new(StdMutex::new(FakeCodex {
            mcp_approval: true,
            ..Default::default()
        }));
        let (tx, mut seen) = mpsc::unbounded_channel();
        let adapter = loopback_codex(&state, &tx);
        let mut spec = SessionSpec::new("tab-full-mcp", "/repo");
        spec.hosted = true;
        spec.approval_mode = ApprovalMode::FullAccess;
        let (mut session, mut events) = start_session(&adapter, spec).await;
        send_text(&adapter, &session, "list").await;
        next_event(&mut events, |e| {
            assert!(!matches!(e, AgentEvent::ApprovalRequested { .. }), "{e:?}");
            matches!(e, AgentEvent::TurnFinished { .. })
        })
        .await;
        let answer = next_seen(&mut seen, |f| f["result"]["action"].is_string()).await;
        assert_eq!(answer["result"]["action"], "accept");
        adapter.stop(&mut session).await.unwrap();
    }

    /// Runs one Full Access or Ask turn, answers its card (if any) with `AllowOnce`, and returns
    /// how many cards there were, the answer Codex got, and the turn's resume thread.
    async fn one_asking_turn(state: FakeCodex, mode: ApprovalMode) -> (u32, Value, Option<String>) {
        let state = Arc::new(StdMutex::new(state));
        let (tx, mut seen) = mpsc::unbounded_channel();
        let adapter = loopback_codex(&state, &tx);
        let mut spec = SessionSpec::new("tab-asks", "/repo");
        spec.hosted = true;
        spec.approval_mode = mode;
        let (mut session, mut events) = start_session(&adapter, spec).await;
        let (cards, events) = ask_turn(
            &adapter,
            &session,
            &mut events,
            "go",
            Some(ApprovalDecision::AllowOnce),
        )
        .await;
        let resume = events.iter().rev().find_map(|e| match e {
            AgentEvent::TurnFinished {
                resume_handle: Some(h),
                ..
            } => Some(h.native_id.clone()),
            _ => None,
        });
        let answer = next_seen(&mut seen, |f| f["id"] == 101 && f.get("result").is_some()).await;
        adapter.stop(&mut session).await.unwrap();
        (cards, answer["result"].clone(), resume)
    }

    /// A server's own yes/no carries no Codex `_meta`. `never` accepted it, so Full Access does.
    #[tokio::test]
    async fn a_servers_plain_yes_no_reaches_its_session_and_only_full_access_accepts_it() {
        for (mode, action) in [
            (ApprovalMode::FullAccess, "accept"),
            (ApprovalMode::Ask, "decline"),
        ] {
            let fake = FakeCodex {
                plain_form: true,
                ..Default::default()
            };
            let (cards, answer, _) = one_asking_turn(fake, mode).await;
            assert_eq!((cards, answer["action"].as_str()), (0, Some(action)));
        }
    }

    /// A subagent asks from a thread of its own. The session its parents lead to answers, however
    /// deep it is, and keeps its own thread. A thread that leads to no session is cancelled.
    #[tokio::test]
    async fn a_subagents_request_goes_to_the_session_it_descends_from() {
        let family = || HashMap::from([("thr-grandkid", "thr-kid"), ("thr-kid", "thr-ask")]);
        for asker in ["thr-kid", "thr-grandkid"] {
            let mcp = FakeCodex {
                mcp_approval: true,
                asker: Some(asker),
                parents: family(),
                ..Default::default()
            };
            let (cards, answer, resume) = one_asking_turn(mcp, ApprovalMode::FullAccess).await;
            assert_eq!((cards, answer["action"].as_str()), (0, Some("accept")));
            assert_eq!(resume.as_deref(), Some("thr-ask"));

            let delete = FakeCodex {
                asker: Some(asker),
                parents: family(),
                ..Default::default()
            };
            let (cards, answer, resume) = one_asking_turn(delete, ApprovalMode::FullAccess).await;
            assert_eq!((cards, answer["decision"].as_str()), (1, Some("accept")));
            assert_eq!(resume.as_deref(), Some("thr-ask"));
        }
        for parents in [
            HashMap::new(),
            HashMap::from([("thr-kid", "thr-elsewhere")]),
        ] {
            let stranger = FakeCodex {
                asker: Some("thr-kid"),
                parents,
                ..Default::default()
            };
            let (cards, answer, _) = one_asking_turn(stranger, ApprovalMode::FullAccess).await;
            assert_eq!((cards, answer["decision"].as_str()), (0, Some("decline")));
        }
    }

    #[test]
    fn full_access_settles_only_an_mcp_form_without_fields() {
        let accepts = |frame: Value| full_access_mcp_accept(&frame.to_string()).is_some();
        let form = |properties: Value| {
            json!({"id": 1, "method": "mcpServer/elicitation/request", "params": {
                "mode": "form", "requestedSchema": {"type": "object", "properties": properties}}})
        };
        assert!(accepts(form(json!({}))));
        assert!(!accepts(form(json!({"token": {"type": "string"}}))));
        assert!(!accepts(
            json!({"id": 1, "method": "mcpServer/elicitation/request",
            "params": {"mode": "url", "url": "https://example.com"}})
        ));
        for method in [
            "item/commandExecution/requestApproval",
            "item/fileChange/requestApproval",
            "item/permissions/requestApproval",
            "execCommandApproval",
            "applyPatchApproval",
        ] {
            let mut frame = form(json!({}));
            frame["method"] = json!(method);
            assert!(!accepts(frame), "{method}");
        }
    }

    /// Ask on `app-server`: the request waits for the person; a decline runs nothing and the turn
    /// ends normally, an approval runs the action once, a decision that cannot be delivered (the
    /// session stops) is a decline, and a cold resume asks for `on-request` again.
    #[tokio::test]
    async fn ask_holds_each_codex_approval_until_the_person_answers() {
        let state = Arc::new(StdMutex::new(FakeCodex::default()));
        let (seen_tx, mut seen) = mpsc::unbounded_channel();
        let adapter = loopback_codex(&state, &seen_tx);

        let mut session = adapter
            .start(SessionSpec::new("tab-ask", "/repo"))
            .await
            .unwrap();
        let start = next_seen(&mut seen, |f| f["method"] == "thread/start").await;
        assert_eq!(start["params"]["approvalPolicy"], "untrusted");
        assert_eq!(start["params"]["approvalsReviewer"], "user");
        assert_eq!(start["params"]["sandbox"], "workspace-write");
        assert_eq!(
            start["params"]["config"]["sandbox_workspace_write"]["exclude_slash_tmp"],
            true
        );
        // A thread without a turn has no rollout yet: no resume target until its first turn.
        assert!(session.resume_handle().is_none());
        assert!(adapter.answers_approvals());
        let mut events = session.take_events().unwrap();

        // Turn 1: declined.
        send_text(&adapter, &session, "one").await;
        let refused = next_seen(&mut seen, |f| f["id"] == "uin-1").await;
        assert_eq!(
            refused["error"]["code"], -32601,
            "a request that is no approval is refused"
        );
        let AgentEvent::ApprovalRequested {
            request_id,
            kind,
            summary,
            tool_name,
            ..
        } = next_event(&mut events, |e| {
            matches!(e, AgentEvent::ApprovalRequested { .. })
        })
        .await
        else {
            unreachable!()
        };
        assert_eq!(request_id, "101");
        // Its availableDecisions offer no session approval, so the card must not offer one.
        assert!(!adapter.offers_session_approval(session.id(), &request_id));
        assert_eq!(kind, crate::agent::types::ApprovalKind::CommandExecution);
        assert_eq!(tool_name.as_deref(), Some("command"));
        assert!(summary.starts_with("touch outside"), "{summary}");
        assert_eq!(state.lock().unwrap().ran, 0, "held until answered");
        adapter
            .respond_approval(
                &session,
                &request_id,
                ApprovalDecision::Deny { reason: None },
            )
            .await
            .unwrap();
        let answer = next_seen(&mut seen, |f| f["id"] == 101).await;
        assert_eq!(answer["result"]["decision"], "decline");
        let finished = next_event(&mut events, |e| {
            matches!(e, AgentEvent::TurnFinished { .. })
        })
        .await;
        let AgentEvent::TurnFinished {
            reason: TurnFinishReason::Completed,
            resume_handle: Some(handle),
            ..
        } = finished
        else {
            panic!("turn 1 ends normally and makes the thread resumable: {finished:?}");
        };
        let handle = *handle;
        assert_eq!(handle.native_id, "thr-ask");
        assert_eq!(state.lock().unwrap().ran, 0);

        // Turn 2: approved once.
        send_text(&adapter, &session, "two").await;
        let AgentEvent::ApprovalRequested { request_id, .. } = next_event(&mut events, |e| {
            matches!(e, AgentEvent::ApprovalRequested { .. })
        })
        .await
        else {
            unreachable!()
        };
        assert!(adapter.offers_session_approval(session.id(), &request_id));
        adapter
            .respond_approval(&session, &request_id, ApprovalDecision::AllowOnce)
            .await
            .unwrap();
        next_event(&mut events, |e| {
            matches!(e, AgentEvent::TurnFinished { .. })
        })
        .await;
        assert_eq!(state.lock().unwrap().ran, 1);
        // A second answer to the same request sends nothing.
        adapter
            .respond_approval(&session, &request_id, ApprovalDecision::AllowOnce)
            .await
            .unwrap();
        assert_eq!(state.lock().unwrap().ran, 1);

        // Turn 3: the session stops while the request waits, so it is cancelled.
        send_text(&adapter, &session, "three").await;
        next_event(&mut events, |e| {
            matches!(e, AgentEvent::ApprovalRequested { .. })
        })
        .await;
        adapter.stop(&mut session).await.unwrap();
        let answer = next_seen(&mut seen, |f| f["id"] == 103).await;
        assert_eq!(answer["result"]["decision"], "cancel");
        assert_eq!(state.lock().unwrap().ran, 1);

        // Cold resume (a new adapter, as after an app restart) states the Ask policy again.
        let adapter = loopback_codex(&state, &seen_tx);
        let mut spec = SessionSpec::new("tab-ask", "/repo");
        spec.resume = Some(handle.clone());
        let resumed = adapter.resume(handle, spec).await.unwrap();
        let resume = next_seen(&mut seen, |f| f["method"] == "thread/resume").await;
        assert_eq!(resume["params"]["threadId"], "thr-ask");
        assert_eq!(resume["params"]["approvalPolicy"], "untrusted");
        assert_eq!(resume["params"]["approvalsReviewer"], "user");
        assert_eq!(resume["params"]["sandbox"], "workspace-write");
        assert_eq!(
            resume["params"]["config"]["sandbox_workspace_write"]["exclude_tmpdir_env_var"],
            true
        );
        assert_eq!(
            resumed.resume_handle().map(|h| h.native_id.as_str()),
            Some("thr-ask")
        );
    }

    #[tokio::test]
    async fn bot_mcp_transport_failure_reopens_on_the_next_turn_without_replaying() {
        let state = Arc::new(StdMutex::new(FakeCodex::default()));
        let (tx, mut seen) = mpsc::unbounded_channel();
        let adapter = loopback_codex(&state, &tx);
        let dir = tempfile::tempdir().unwrap();
        let mut spec = crate::agent::user_mcp::tests::hosted_spec(dir.path());
        spec.bot_coordinator = true;
        let mut session = adapter.start(spec).await.unwrap();
        let runtime = lookup_session(&adapter.sessions, &session).unwrap();
        let mut events = session.take_events().unwrap();
        for (server, message, reconnect) in [
            ("momo", "user rejected MCP tool call", false),
            ("other", "Transport closed", false),
            ("momo", "tool call failed: Transport closed", true),
        ] {
            let line = json!({"method":"item/completed","params":{"threadId":"thr-ask","item":{
                "type":"mcpToolCall","id":"i","server":server,"tool":"momo_item",
                "status":"failed","result":null,"error":{"message":message}
            }}})
            .to_string();
            let original = adapter.session_server_id(&session);
            runtime.observe_app_server_line(&line);
            let parsed = CodexStreamParser::new().parse_line(&line).unwrap();
            assert!(parsed.iter().any(|ev| matches!(ev, AgentEvent::ToolCallFinished { output: Some(text), is_error:true, .. } if text == message)));
            send_text(&adapter, &session, "continue").await;
            next_event(&mut events, |e| {
                matches!(e, AgentEvent::TurnFinished { .. })
            })
            .await;
            assert_eq!(adapter.session_server_id(&session) != original, reconnect);
        }
        assert_eq!(state.lock().unwrap().turns, 3);
        let resume = next_seen(&mut seen, |f| f["method"] == "thread/resume").await;
        assert_eq!(resume["params"]["threadId"], "thr-ask");
        adapter.stop(&mut session).await.unwrap();
    }

    #[tokio::test]
    async fn bot_mcp_approval_reaches_the_person_and_follows_live_policy_on_resume() {
        let state = Arc::new(StdMutex::new(FakeCodex {
            mcp_approval: true,
            ..Default::default()
        }));
        let (tx, mut seen) = mpsc::unbounded_channel();
        let adapter = loopback_codex(&state, &tx);
        let dir = tempfile::tempdir().unwrap();
        let mut spec = crate::agent::user_mcp::tests::hosted_spec(dir.path());
        spec.bot_coordinator = true;
        spec.approval_mode = ApprovalMode::Ask;
        let mut session = adapter.start(spec).await.unwrap();
        let mut events = session.take_events().unwrap();
        let start = next_seen(&mut seen, |f| f["method"] == "thread/start").await;
        for (decision, action) in [
            (ApprovalDecision::AllowOnce, "accept"),
            (ApprovalDecision::Deny { reason: None }, "decline"),
            (ApprovalDecision::Cancelled, "cancel"),
        ] {
            send_text(&adapter, &session, "list items").await;
            let event = next_event(&mut events, |e| {
                matches!(
                    e,
                    AgentEvent::ApprovalRequested { .. } | AgentEvent::TurnFinished { .. }
                )
            })
            .await;
            let AgentEvent::ApprovalRequested {
                request_id,
                summary,
                tool_name,
                ..
            } = event
            else {
                panic!("MCP call resolved without asking the user: {event:?}");
            };
            assert_eq!(tool_name.as_deref(), Some("momo_item"));
            assert!(summary.contains("momo") && summary.contains("list"));
            assert!(!adapter.offers_session_approval(session.id(), &request_id));
            assert_eq!(state.lock().unwrap().held.len(), 1);
            adapter
                .respond_approval(&session, &request_id, decision)
                .await
                .unwrap();
            let reply = next_seen(&mut seen, |f| codex_request_key(&f["id"]) == request_id).await;
            assert_eq!(reply["result"]["action"], action);
            assert!(reply["result"]["_meta"].get("persist").is_none());
            next_event(&mut events, |e| {
                matches!(e, AgentEvent::TurnFinished { .. })
            })
            .await;
        }
        assert_eq!(
            start["params"]["config"]["mcp_servers"]["momo"]["default_tools_approval_mode"],
            "prompt"
        );
        // A policy swap while the next card is pending is not a user denial.
        send_text(&adapter, &session, "another item").await;
        next_event(&mut events, |e| {
            matches!(e, AgentEvent::ApprovalRequested { .. })
        })
        .await;
        let original = adapter.session_server_id(&session);
        adapter
            .set_approval_mode(&session, ApprovalMode::FullAccess)
            .await
            .unwrap();
        let cancelled = next_seen(&mut seen, |f| f["id"] == 104 && f.get("result").is_some()).await;
        assert_eq!(cancelled["result"]["action"], "cancel");
        next_event(&mut events, |e| {
            matches!(e, AgentEvent::TurnFinished { .. })
        })
        .await;
        let resume = next_seen(&mut seen, |f| f["method"] == "thread/resume").await;
        assert_ne!(adapter.session_server_id(&session), original);
        assert_eq!(resume["params"]["sandbox"], "workspace-write");
        assert_eq!(resume["params"]["approvalPolicy"], "never");
        assert_eq!(
            resume["params"]["config"]["mcp_servers"]["momo"]["default_tools_approval_mode"],
            "approve"
        );
        adapter.stop(&mut session).await.unwrap();
    }

    #[tokio::test]
    async fn a_bot_in_ask_declines_a_project_command_before_any_approval_card() {
        let state = Arc::new(StdMutex::new(FakeCodex::default()));
        let (tx, mut seen) = mpsc::unbounded_channel();
        let adapter = loopback_codex(&state, &tx);
        let mut spec = SessionSpec::new("bot", "/bot");
        spec.bot_coordinator = true;
        let mut session = adapter.start(spec).await.unwrap();
        let opened = next_seen(&mut seen, |f| f["method"] == "thread/start").await;
        let disabled = opened["params"]["config"]["mcp_servers"]["files"]["disabled_tools"]
            .as_array()
            .unwrap();
        assert!(disabled.iter().any(|n| n == "write_file"));
        assert!(disabled.iter().any(|n| n == "mine"));
        let mut events = session.take_events().unwrap();
        send_text(&adapter, &session, "work").await;
        let reply = next_seen(&mut seen, |f| f["id"] == 101).await;
        assert_eq!(reply["result"]["decision"], "decline");
        next_event(&mut events, |e| {
            assert!(!matches!(e, AgentEvent::ApprovalRequested { .. }));
            matches!(e, AgentEvent::TurnFinished { .. })
        })
        .await;
        assert_eq!(state.lock().unwrap().ran, 0);
        adapter.stop(&mut session).await.unwrap();
    }

    #[test]
    fn worker_resume_requires_the_last_intact_completed_turn() {
        let last = |turns: Value| {
            CodexSessionRuntime::last_uncompacted_turn(&json!({"thread":{"turns":turns}}))
                .map(str::to_owned)
        };
        let good = json!({"id":"t1","status":"completed","items":[{"type":"userMessage"}]});
        assert_eq!(last(json!([good])).as_deref(), Some("t1"));
        for tail in [
            json!({"id":"t2","status":"completed","items":[]}),
            json!({"id":"t2","status":"interrupted","items":[{"type":"userMessage"}]}),
            json!({"id":"t2","status":"completed","items":[{"type":"userMessage"},{"type":"contextCompaction"}]}),
        ] {
            assert_eq!(last(json!([good, tail])), None);
        }
        assert_eq!(last(json!([])), None);
    }

    #[tokio::test]
    async fn codex_cold_resume_bills_only_calls_after_the_journaled_total() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(StdMutex::new(FakeCodex::default()));
        let (seen_tx, _seen) = mpsc::unbounded_channel();
        let update = |total| json!({"total":{"inputTokens":total},"last":{"inputTokens":500}});
        let spec = SessionSpec::new("usage", "/repo");
        let mut handle = None;
        for (updates, expected) in [
            (vec![json!({"total":{"inputTokens":1000}})], 0),
            (vec![update(1000), update(1500)], 500),
            (vec![update(1500), update(2000)], 500),
        ] {
            state.lock().unwrap().token_updates = updates;
            let adapter = loopback_codex(&state, &seen_tx)
                .with_journal_store(Arc::new(JournalStore::new(dir.path())));
            let mut session = match handle {
                None => adapter.start(spec.clone()).await,
                Some(previous) => adapter.resume(previous, spec.clone()).await,
            }
            .unwrap();
            let mut events = session.take_events().unwrap();
            send_text(&adapter, &session, "go").await;
            let mut tokens = 0;
            loop {
                match next_event(&mut events, |_| true).await {
                    AgentEvent::Usage { usage } => tokens += usage.input_tokens,
                    AgentEvent::ApprovalRequested { request_id, .. } => adapter
                        .respond_approval(
                            &session,
                            &request_id,
                            ApprovalDecision::Deny { reason: None },
                        )
                        .await
                        .unwrap(),
                    AgentEvent::TurnFinished { .. } => break,
                    _ => {}
                }
            }
            handle = Some(adapter.hibernate(&mut session).await.unwrap());
            assert_eq!(tokens, expected);
        }
    }

    #[tokio::test]
    async fn a_threads_config_and_window_say_where_codex_compacts() {
        // codex-cli 0.180.0 reports 258,400 for a 272,000 window and compacts at 244,800.
        let at =
            |config: Value| compact_limit(&config).map(|limit| compaction_point(258_400, limit));
        assert_eq!(at(json!({})), Some(244_800));
        assert_eq!(
            at(json!({"model_auto_compact_token_limit": null})),
            Some(244_800)
        );
        assert_eq!(
            at(json!({"model_auto_compact_token_limit": 100_000})),
            Some(100_000)
        );
        assert_eq!(
            at(json!({"model_auto_compact_token_limit": 900_000})),
            Some(244_800)
        );
        assert_eq!(
            at(json!({"model_auto_compact_token_limit_scope": "body_after_prefix"})),
            None
        );
        assert_eq!(at(Value::Null), None);

        let state = Arc::new(StdMutex::new(FakeCodex::default()));
        state.lock().unwrap().token_updates = vec![json!({
            "total": {"inputTokens": 500}, "last": {"inputTokens": 500},
            "modelContextWindow": 258_400,
        })];
        let (seen_tx, mut seen) = mpsc::unbounded_channel();
        let adapter = loopback_codex(&state, &seen_tx);
        let spec = SessionSpec::new("compaction-point", "/repo");
        let mut session = adapter.start(spec).await.unwrap();
        let mut events = session.take_events().unwrap();
        next_seen(&mut seen, |f| f["method"] == "config/read").await;
        send_text(&adapter, &session, "go").await;
        let usage = next_event(&mut events, |e| matches!(e, AgentEvent::Usage { .. })).await;
        let AgentEvent::Usage { usage } = usage else {
            unreachable!()
        };
        assert_eq!(usage.compact_at, Some(244_800));
        adapter.stop(&mut session).await.unwrap();
    }

    #[tokio::test]
    async fn cold_worker_resume_skips_only_the_confirmed_contract() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(StdMutex::new(FakeCodex::default()));
        let (seen_tx, mut seen) = mpsc::unbounded_channel();
        let adapter = || {
            loopback_codex(&state, &seen_tx)
                .with_journal_store(Arc::new(JournalStore::new(dir.path())))
        };
        let mut spec = SessionSpec::new("worker", "/repo");
        spec.hosted = true;
        let rules = "r".repeat(15_234);
        let mut task = TurnInput::text("task");
        task.system_prompt = Some(rules.clone());
        task.tool_role = crate::agent::effort::Role::Worker;
        let first = adapter();
        let mut session = first.start(spec.clone()).await.unwrap();
        let mut events = session.take_events().unwrap();
        first.send_turn(&session, task.clone()).await.unwrap();
        let opened = next_seen(&mut seen, |f| {
            f["method"] == "thread/start" && f["params"]["developerInstructions"].is_string()
        })
        .await;
        assert_eq!(
            opened["params"]["developerInstructions"]
                .as_str()
                .unwrap()
                .len(),
            rules.len()
        );
        next_seen(&mut seen, |f| f["method"] == "turn/start").await;
        let AgentEvent::ApprovalRequested { request_id, .. } = next_event(&mut events, |e| {
            matches!(e, AgentEvent::ApprovalRequested { .. })
        })
        .await
        else {
            unreachable!()
        };
        first
            .respond_approval(
                &session,
                &request_id,
                ApprovalDecision::Deny { reason: None },
            )
            .await
            .unwrap();
        next_event(&mut events, |e| {
            matches!(e, AgentEvent::TurnFinished { .. })
        })
        .await;
        let mut handle = first.hibernate(&mut session).await.unwrap();
        handle
            .metadata
            .insert(ResumeHandle::WORKER_KEY.into(), "1".into());
        state.lock().unwrap().resumed_turns =
            vec![json!({"id":"t1","status":"completed","items":[{"type":"userMessage"}]})];
        let second = adapter();
        let mut resumed = second.resume(handle, spec).await.unwrap();
        next_seen(&mut seen, |f| f["method"] == "thread/resume").await;
        second.send_turn(&resumed, task).await.unwrap();
        let sent = next_seen(&mut seen, |f| f["method"] == "turn/start").await;
        let text = sent["params"]["input"][0]["text"].as_str().unwrap();
        second.stop(&mut resumed).await.unwrap();
        assert_eq!(text.len(), "task".len());
        assert_eq!(text, "task");
    }

    /// A worker's contract on an Ask (`app-server`) session: turn 1 runs (never refused for its instructions), on a
    /// thread opened with them as `developerInstructions`, since `turn/start` takes none. A later turn with the same
    /// instructions goes straight to `turn/start`. A session resumed with them (after a restart) carries them ahead of
    /// its turn's message until a turn with them is delivered, since `thread/resume` does not apply them.
    #[tokio::test]
    async fn an_ask_workers_contract_reaches_codex_app_server_on_its_thread() {
        let state = Arc::new(StdMutex::new(FakeCodex::default()));
        let (seen_tx, mut seen) = mpsc::unbounded_channel();
        let adapter = loopback_codex(&state, &seen_tx);
        let contract = "<momo-worker>stay in scope. Result: ok</momo-worker>";

        let mut session = adapter
            .start(SessionSpec::new("tab-worker", "/repo"))
            .await
            .unwrap();
        let opened = next_seen(&mut seen, |f| f["method"] == "thread/start").await;
        assert!(opened["params"].get("developerInstructions").is_none());
        let mut events = session.take_events().unwrap();

        let mut turn = TurnInput::text("the task");
        turn.system_prompt = Some(contract.to_owned());
        adapter
            .send_turn(&session, turn)
            .await
            .expect("turn 1 runs with its instructions");
        let instructed = next_seen(&mut seen, |f| {
            f["method"] == "thread/start" || f["method"] == "turn/start"
        })
        .await;
        assert_eq!(instructed["method"], "thread/start", "{instructed}");
        assert_eq!(instructed["params"]["developerInstructions"], contract);
        assert_eq!(instructed["params"]["approvalPolicy"], "untrusted");
        let started = next_seen(&mut seen, |f| f["method"] == "turn/start").await;
        assert_eq!(started["params"]["threadId"], "thr-ask");
        assert_eq!(started["params"]["input"][0]["text"], "the task");
        let AgentEvent::ApprovalRequested { request_id, .. } = next_event(&mut events, |e| {
            matches!(e, AgentEvent::ApprovalRequested { .. })
        })
        .await
        else {
            unreachable!()
        };
        adapter
            .respond_approval(
                &session,
                &request_id,
                ApprovalDecision::Deny { reason: None },
            )
            .await
            .unwrap();
        let finished = next_event(&mut events, |e| {
            matches!(e, AgentEvent::TurnFinished { .. })
        })
        .await;
        let AgentEvent::TurnFinished {
            resume_handle: Some(handle),
            ..
        } = finished
        else {
            panic!("the thread ran a turn: {finished:?}");
        };
        let handle = *handle;
        assert_eq!(handle.native_id, "thr-ask");

        // The same instructions again: no thread is opened for them.
        let mut turn = TurnInput::text("more");
        turn.system_prompt = Some(contract.to_owned());
        adapter.send_turn(&session, turn).await.unwrap();
        let next = next_seen(&mut seen, |f| {
            f["method"] == "thread/start"
                || f["method"] == "thread/resume"
                || f["method"] == "turn/start"
        })
        .await;
        assert_eq!(next["method"], "turn/start", "{next}");
        adapter.stop(&mut session).await.unwrap();

        // A restart: `thread/resume` does not apply the contract (codex-cli 0.173.0), so the resumed thread gets it
        // ahead of a turn's message, and holds it only once such a turn is delivered.
        let adapter = loopback_codex(&state, &seen_tx);
        let mut spec = SessionSpec::new("tab-worker", "/repo");
        spec.resume = Some(handle.clone());
        spec.system_prompt = Some(contract.to_owned());
        let mut resumed = adapter.resume(handle, spec).await.unwrap();
        next_seen(&mut seen, |f| f["method"] == "thread/resume").await;
        let mut events = resumed.take_events().unwrap();
        let carried = format!(
            "{contract}

after restart"
        );
        let mut send = async |text: &str| {
            let mut turn = TurnInput::text(text);
            turn.system_prompt = Some(contract.to_owned());
            adapter.send_turn(&resumed, turn).await.unwrap();
            next_seen(&mut seen, |f| {
                f["method"] == "thread/start"
                    || f["method"] == "thread/resume"
                    || f["method"] == "turn/start"
            })
            .await
        };
        let first = send("after restart").await;
        assert_eq!(first["method"], "turn/start", "{first}");
        assert_eq!(first["params"]["input"][0]["text"], carried.as_str());
        let AgentEvent::ApprovalRequested { request_id, .. } = next_event(&mut events, |e| {
            matches!(e, AgentEvent::ApprovalRequested { .. })
        })
        .await
        else {
            unreachable!()
        };
        adapter
            .respond_approval(
                &resumed,
                &request_id,
                ApprovalDecision::Deny { reason: None },
            )
            .await
            .unwrap();
        next_event(&mut events, |e| {
            matches!(e, AgentEvent::TurnFinished { .. })
        })
        .await;
        // Delivered: the thread holds the contract, and the next turn is only its own message.
        let plain = send("then").await;
        assert_eq!(plain["method"], "turn/start", "{plain}");
        assert_eq!(plain["params"]["input"][0]["text"], "then");
    }

    /// Instructions a resumed thread's turn carried are the thread's only once that turn is delivered: one stopped or
    /// failed before leaves them for the next turn to carry again.
    #[test]
    fn a_resumed_threads_carried_instructions_count_only_once_delivered() {
        let (tx, _rx) = mpsc::channel(8);
        let runtime = app_server_runtime("tab-codex-carry", Some("thr-1"), tx);
        let send = || {
            runtime.journal.instructions.relock().message(
                Some("contract"),
                true,
                &TurnInput::text("go"),
                "go".into(),
            )
        };
        let finished = |reason| AgentEvent::TurnFinished {
            turn_id: None,
            reason,
            resume_handle: None,
        };
        for reason in [TurnFinishReason::Interrupted, TurnFinishReason::Error] {
            assert_eq!(send(), "contract\n\ngo");
            runtime.observe_event(&finished(reason), None).unwrap();
        }
        assert_eq!(send(), "contract\n\ngo");
        runtime
            .observe_event(&finished(TurnFinishReason::Completed), None)
            .unwrap();
        assert_eq!(send(), "go");
        // A later turn that carried nothing leaves them as they are.
        runtime
            .observe_event(&finished(TurnFinishReason::Completed), None)
            .unwrap();
        assert_eq!(send(), "go");
    }

    #[test]
    fn a_different_account_or_thread_never_inherits_instruction_delivery() {
        let (tx, _rx) = mpsc::channel(8);
        let runtime = app_server_runtime("tab-switch", Some("first"), tx);
        let mut handle = runtime.journal.current_resume_handle().unwrap();
        let turn = TurnInput::text("go");
        let send = || {
            runtime
                .journal
                .instructions
                .relock()
                .message(Some("rules"), true, &turn, "go".into())
        };
        let finish = AgentEvent::TurnFinished {
            turn_id: None,
            reason: TurnFinishReason::Completed,
            resume_handle: None,
        };
        for (id, account) in [("first", "a"), ("first", "b"), ("second", "b")] {
            handle.native_id = id.to_owned();
            handle.set_account_id(account);
            runtime.set_resume_handle(handle.clone()).unwrap();
            assert_eq!(send(), "rules\n\ngo");
            runtime.observe_event(&finish, None).unwrap();
            runtime.set_resume_handle(handle.clone()).unwrap();
            assert_eq!(send(), "go");
            runtime.observe_event(&finish, None).unwrap();
        }
    }

    #[test]
    fn home_evidence_distinguishes_native_tools_from_mcp_lookalikes() {
        for (kind, expected) in [
            ("command_execution", "shell"),
            ("fileChange", "apply_patch"),
            ("mcp_tool_call", "mcp__server__shell"),
            ("mcpToolCall", "mcp__server__exec_command"),
            ("mcpToolCall", "mcp__server__apply_patch"),
        ] {
            let mut item = json!({"id":"run","type":kind});
            if kind.starts_with("mcp") {
                item["tool"] = json!(expected.rsplit("__").next().unwrap());
                item["server"] = json!("server");
            }
            let frame = if kind.contains('_') {
                json!({"type":"item.completed","item":item})
            } else {
                json!({"method":"item/completed","params":{"item":item}})
            };
            let events = CodexStreamParser::new()
                .parse_line(&frame.to_string())
                .unwrap();
            assert!(
                matches!(events.as_slice(),
                    [AgentEvent::ToolCallStarted { name, .. }, AgentEvent::ToolCallFinished { name: Some(ended), .. }]
                        if name == expected && ended == expected
                ),
                "{events:?}"
            );
        }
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
        spec.approval_mode = ApprovalMode::ReadOnly;
        spec.resume = Some(handle.clone());
        let mut session = adapter.start(spec).await.unwrap();
        let hibernated = adapter.hibernate(&mut session).await.unwrap();
        assert_eq!(hibernated, handle);
        assert_eq!(session.state(), SessionLifecycleState::Hibernated);

        let mut read_only = SessionSpec::new("tab-codex-1", "/tmp");
        read_only.approval_mode = ApprovalMode::ReadOnly;
        let resumed = adapter.resume(hibernated.clone(), read_only).await.unwrap();
        assert_eq!(resumed.resume_handle(), Some(&hibernated));
    }

    #[tokio::test]
    async fn a_compaction_is_a_turn_of_its_own_though_its_answer_names_none() {
        assert_eq!(
            app_server_compact_frame(5, "thr-1"),
            json!({"jsonrpc":"2.0","id":5,"method":"thread/compact/start","params":{"threadId":"thr-1"}})
        );
        let (tx, mut rx) = mpsc::channel(32);
        let runtime = app_server_runtime("tab-codex-compact", None, tx.clone());
        runtime.enqueue_app_server_turn(5, Some(7), Some("turn-7".to_owned()));
        pump_codex_stream_inner(
            BufReader::new(Cursor::new(include_str!(
                "fixtures/codex/manual_compaction.ndjson"
            ))),
            &mut CodexStreamParser::new(),
            &mut CodexStreamEnd::Missing,
            |raw| runtime.observe_app_server_line(raw),
            |raw, ev| runtime.resolve_app_server_turn_gen(raw, ev),
            &runtime,
            CodexTransportMode::AppServer,
        )
        .await
        .unwrap();
        drop(tx);
        drop(runtime);
        let mut ended = false;
        while let Some((turn_gen, event)) = rx.recv().await {
            // The thread's own status (active, idle) is no turn's.
            let status = matches!(&event, AgentEvent::SessionStateChanged { detail, .. }
                if !detail.as_deref().is_some_and(|d| d.starts_with("compact")));
            assert_eq!(turn_gen, (!status).then_some(7), "{event:?}");
            ended |= matches!(event, AgentEvent::TurnFinished { .. });
        }
        assert!(ended);
    }

    #[tokio::test]
    async fn app_server_stamps_delayed_turn_n_events_with_dispatch_captured_turn_gen() {
        let (tx, mut rx) = mpsc::channel(32);
        let runtime = app_server_runtime("tab-codex-app", None, tx.clone());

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
        let mut end = CodexStreamEnd::Missing;
        pump_codex_stream_inner(
            BufReader::new(Cursor::new(wire)),
            &mut parser,
            &mut end,
            |raw| runtime.observe_app_server_line(raw),
            |raw, ev| runtime.resolve_app_server_turn_gen(raw, ev),
            &runtime,
            CodexTransportMode::AppServer,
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

    #[test]
    fn codex_turn_start_rpc_keeps_provider_error_in_data() {
        let mut tracker = AppServerTurnTracker::default();
        tracker.enqueue(10, Some(3), None);
        let events = tracker.observe_raw_line(
            r#"{"id":10,"error":{"code":-32603,"message":"Request failed","data":{"error":{"code":"insufficient_quota","message":"Your workspace is out of credits. Add credits to continue."}}}}"#,
        );
        assert!(matches!(
            events.as_slice(),
            [(Some(3), AgentEvent::Error {code, message, ..}),
             (Some(3), AgentEvent::TurnFinished {reason: TurnFinishReason::Error, ..})]
            if code == "insufficient_quota" && message == "Your workspace is out of credits. Add credits to continue."
        ));
    }

    #[tokio::test]
    async fn app_server_surfaces_turn_start_rpc_error_and_terminates_streaming() {
        let (tx, mut rx) = mpsc::channel(32);
        let runtime = app_server_runtime("tab-codex-rpc-err", Some("thr-99"), tx.clone());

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
        let mut end = CodexStreamEnd::Missing;
        pump_codex_stream_inner(
            BufReader::new(Cursor::new(wire)),
            &mut parser,
            &mut end,
            |raw| runtime.observe_app_server_line(raw),
            |raw, ev| runtime.resolve_app_server_turn_gen(raw, ev),
            &runtime,
            CodexTransportMode::AppServer,
        )
        .await
        .unwrap();
        assert!(matches!(end, CodexStreamEnd::Sent));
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
        let runtime = app_server_runtime("tab-codex-usage-race", Some("thr-usage-1"), tx.clone());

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
        let mut end = CodexStreamEnd::Missing;
        pump_codex_stream_inner(
            BufReader::new(Cursor::new(wire)),
            &mut parser,
            &mut end,
            |raw| runtime.observe_app_server_line(raw),
            |raw, ev| runtime.resolve_app_server_turn_gen(raw, ev),
            &runtime,
            CodexTransportMode::AppServer,
        )
        .await
        .unwrap();
        assert!(matches!(end, CodexStreamEnd::Sent));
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
        let runtime = app_server_runtime("tab-codex-evict-64", Some("thr-evict-1"), tx.clone());

        // Enqueue 65 turns without responses: rpc_id=1 must be evicted from BOTH pending_rpcs
        // and pending_turns so neither grows unbounded and FIFO order stays aligned with rpc_id=2..=65.
        for i in 1..=65u64 {
            runtime.enqueue_app_server_turn(i, Some(i), Some(format!("turn-{i}")));
        }
        {
            let guard = runtime.app_server_turns.relock();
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
        let mut end = CodexStreamEnd::Missing;
        pump_codex_stream_inner(
            BufReader::new(Cursor::new(wire)),
            &mut parser,
            &mut end,
            |raw| runtime.observe_app_server_line(raw),
            |raw, ev| runtime.resolve_app_server_turn_gen(raw, ev),
            &runtime,
            CodexTransportMode::AppServer,
        )
        .await
        .unwrap();
        assert!(matches!(end, CodexStreamEnd::Sent));
        {
            let guard = runtime.app_server_turns.relock();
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

    /// Stop while a card is open: the held request is cancelled and the turn is interrupted by
    /// its id (0.172.0 refuses `turn/interrupt` without `turnId` with -32600), the turn ends and
    /// the tab takes the next message.
    #[tokio::test]
    async fn stop_with_an_open_card_interrupts_the_turn_by_its_id() {
        let state = Arc::new(StdMutex::new(FakeCodex::default()));
        let (seen_tx, mut seen) = mpsc::unbounded_channel();
        let adapter = loopback_codex(&state, &seen_tx);
        let (mut session, mut events) =
            start_session(&adapter, SessionSpec::new("tab-stop", "/repo")).await;
        send_text(&adapter, &session, "one").await;
        next_event(&mut events, |e| {
            matches!(e, AgentEvent::ApprovalRequested { .. })
        })
        .await;
        adapter.interrupt(&session).await.unwrap();
        let cancelled = next_seen(&mut seen, |f| f["id"] == 101).await;
        assert_eq!(cancelled["result"]["decision"], "cancel");
        let finished = next_event(&mut events, |e| {
            matches!(
                e,
                AgentEvent::TurnFinished { .. } | AgentEvent::Error { .. }
            )
        })
        .await;
        assert!(
            matches!(finished, AgentEvent::TurnFinished { .. }),
            "the turn ends: {finished:?}"
        );
        let interrupt = next_seen(&mut seen, |f| f["method"] == "turn/interrupt").await;
        assert_eq!(interrupt["params"]["turnId"], "t1");
        assert_eq!(state.lock().unwrap().ran, 0);

        send_text(&adapter, &session, "two").await;
        let next = next_event(&mut events, |e| {
            matches!(
                e,
                AgentEvent::ApprovalRequested { .. } | AgentEvent::Error { .. }
            )
        })
        .await;
        assert!(
            matches!(next, AgentEvent::ApprovalRequested { ref request_id, .. } if request_id == "102"),
            "the next message runs: {next:?}"
        );
        adapter.stop(&mut session).await.unwrap();
    }

    #[tokio::test]
    async fn a_stop_between_an_empty_answer_and_the_turns_start_interrupts_that_turn_alone() {
        let state = Arc::new(StdMutex::new(FakeCodex::default()));
        let (seen_tx, mut seen) = mpsc::unbounded_channel();
        let adapter = loopback_codex(&state, &seen_tx);
        let mut session = adapter
            .start(SessionSpec::new("tab-compact-stop", "/repo"))
            .await
            .unwrap();
        let mut events = session.take_events().unwrap();
        send_text(&adapter, &session, "one").await;
        next_event(&mut events, |e| {
            matches!(e, AgentEvent::ApprovalRequested { .. })
        })
        .await;
        adapter.interrupt(&session).await.unwrap();
        next_event(&mut events, |e| {
            matches!(e, AgentEvent::TurnFinished { .. })
        })
        .await;
        next_seen(&mut seen, |f| f["method"] == "turn/interrupt").await;

        let runtime = lookup_session(&adapter.sessions, &session).unwrap();
        let mut answered = std::pin::pin!(runtime.turn_changed.notified());
        answered.as_mut().enable();
        let mut compact = TurnInput::text("");
        compact.compact = Some(String::new());
        compact.turn_gen = Some(7);
        adapter.send_turn(&session, compact).await.unwrap();
        answered.await;
        {
            let turns = runtime.app_server_turns.relock();
            assert!(turns.pending_rpcs.is_empty() && turns.pending_turns.len() == 1);
        }
        adapter.interrupt(&session).await.unwrap();
        assert!(
            seen.try_recv()
                .is_ok_and(|f| f["method"] == "thread/compact/start")
        );
        assert!(seen.try_recv().is_err(), "nothing names the turn yet");
        let started = |turn: &str| {
            let line =
                json!({"method":"turn/started","params":{"threadId":"thr-ask","turn":{"id":turn}}});
            let line = line.to_string();
            runtime.observe_app_server_line(&line);
            let event = AgentEvent::TurnStarted {
                turn_id: Some(turn.into()),
                model: None,
                resume_handle: None,
            };
            runtime.resolve_app_server_turn_gen(&line, &event)
        };
        assert_eq!(started("compact-1"), Some(7));
        let interrupt = next_seen(&mut seen, |f| f["method"] == "turn/interrupt").await;
        assert_eq!(interrupt["params"]["turnId"], "compact-1");
        runtime.observe_app_server_line(
            r#"{"method":"turn/completed","params":{"threadId":"thr-ask","turn":{"id":"compact-1","status":"interrupted"}}}"#,
        );
        // The next turn never pays for that Stop.
        runtime.enqueue_app_server_turn(900, Some(8), None);
        assert_eq!(started("t-next"), Some(8));
        assert!(seen.try_recv().is_err());
        adapter.stop(&mut session).await.unwrap();
    }

    #[test]
    fn a_stop_before_a_turns_id_ends_with_that_turn() {
        let mut turns = AppServerTurnTracker::default();
        // The turn it was meant for is refused.
        turns.enqueue(1, Some(1), None);
        turns.stop_unnamed();
        turns.observe_raw_line(r#"{"id":1,"error":{"code":-32603,"message":"no"}}"#);
        turns.enqueue(2, Some(2), None);
        assert!(!turns.take_stop_of_turn("t2") && !turns.take_stop_of_request(2));
        // One sent after the Stop is not stopped with the one before it, whichever line names each.
        turns.stop_unnamed();
        turns.enqueue(3, Some(3), None);
        assert!(!turns.take_stop_of_request(3));
        assert!(turns.take_stop_of_turn("t2"));
        assert!(!turns.take_stop_of_request(2), "sent once");
    }

    /// Restart before the first message: the new thread is no resume target (it has no rollout),
    /// so the restarted tab opens a new thread instead of failing to resume it.
    #[tokio::test]
    async fn a_thread_without_a_turn_is_no_resume_target() {
        let state = Arc::new(StdMutex::new(FakeCodex::default()));
        let (seen_tx, mut seen) = mpsc::unbounded_channel();
        let adapter = loopback_codex(&state, &seen_tx);
        let mut session = adapter
            .start(SessionSpec::new("tab-restart", "/repo"))
            .await
            .unwrap();
        assert!(session.resume_handle().is_none());
        let hibernated = adapter.hibernate(&mut session).await;
        assert!(hibernated.is_err(), "nothing to resume: {hibernated:?}");
        adapter.stop(&mut session).await.unwrap();
        let again = adapter
            .start(SessionSpec::new("tab-restart", "/repo"))
            .await
            .unwrap();
        assert!(again.resume_handle().is_none());
        next_seen(&mut seen, |f| f["method"] == "thread/start").await;
        next_seen(&mut seen, |f| f["method"] == "thread/start").await;
    }

    #[tokio::test]
    async fn unconfigured_windows_recovers_workspace_writes_for_bot_workers_and_project_resumes() {
        let state = Arc::new(StdMutex::new(FakeCodex {
            narrow_workspace: true,
            accepts_unelevated: true,
            ..FakeCodex::default()
        }));
        let (seen_tx, mut seen) = mpsc::unbounded_channel();
        let bin = tempfile::tempdir().unwrap();
        std::fs::write(bin.path().join("codex.exe"), []).unwrap();
        let mut adapter = loopback_codex(&state, &seen_tx);
        adapter.binary = CliBinary::Environment(DiscoveryEnv {
            path_dirs: vec![bin.path().to_path_buf()],
            extra_dirs: vec![],
            managed_dirs: vec![],
            managed_first: vec![],
            pathext: vec![".exe".into()],
            is_windows: true,
        });

        // A worktree:false worker in a bot's own folder gets the coordinator cap even under
        // the default FullAccess setting. Project sessions can select AutoApprove directly.
        for (cwd, bot) in [
            (r"C:\Users\test\.momo\bots\스풋", true),
            (r"C:\project", false),
        ] {
            let mut spec = SessionSpec::new("tab-auto", cwd);
            spec.env.insert(
                "CODEX_HOME".into(),
                bin.path().to_string_lossy().into_owned(),
            );
            spec.hosted = bot;
            spec.bot_coordinator = bot;
            spec.approval_mode = if bot {
                ApprovalMode::FullAccess
            } else {
                ApprovalMode::AutoApprove
            };
            if !bot {
                spec.resume = Some(ResumeHandle::new(adapter.id(), "existing"));
            }
            let mut session = adapter.start(spec).await.unwrap();
            let runtime = lookup_session(&adapter.sessions, &session).unwrap();
            assert_eq!(runtime.current_approval_mode(), ApprovalMode::AutoApprove);
            let initial = next_seen(&mut seen, |f| f["method"] == "thread/start").await;
            assert!(initial["params"]["config"]["windows"].is_null());
            next_seen(&mut seen, |f| f["method"] == "windowsSandbox/readiness").await;
            let retry = next_seen(&mut seen, |f| f["method"] == "thread/start").await;
            let params = &retry["params"];
            assert_eq!(params["cwd"], cwd);
            assert_eq!(params["ephemeral"], true);
            assert_eq!(params["approvalPolicy"], "never");
            assert_eq!(params["sandbox"], "workspace-write");
            assert_eq!(params["config"]["windows"]["sandbox"], "unelevated");
            if bot {
                // The interactive bot opens a real thread after the capability probes.
                let opened = next_seen(&mut seen, |f| f["method"] == "thread/start").await;
                assert_ne!(opened["params"]["ephemeral"], true);
                assert_eq!(
                    opened["params"]["config"]["windows"]["sandbox"],
                    "unelevated"
                );
                assert_eq!(opened["params"]["sandbox"], "workspace-write");
            }

            let mut input = TurnInput::text("work");
            let args = runtime.exec_command(&input, None, None).unwrap().args;
            assert_eq!(&args[..3], ["exec", "-c", "windows.sandbox=unelevated"]);
            assert!(
                args.windows(2)
                    .any(|pair| pair == ["--sandbox", "workspace-write"])
            );
            assert_eq!(args.iter().any(|a| a == "resume"), !bot);
            assert!(!args.iter().any(|a| a.contains("bypass")));
            let assert_read_only = |turn: &TurnInput| {
                let args = runtime.exec_command(turn, None, None).unwrap().args;
                assert!(
                    args.windows(2)
                        .any(|pair| pair == ["--sandbox", "read-only"])
                );
                assert!(!args.iter().any(|a| a.starts_with("windows.sandbox=")));
            };
            input.permission_scope = Some(crate::agent::TurnPermissionScope::MemoryUpkeep);
            assert_read_only(&input);
            adapter
                .set_approval_mode(&session, ApprovalMode::ReadOnly)
                .await
                .unwrap();
            assert_read_only(&TurnInput::text("read"));

            // A working Windows configuration must supersede a previous recovery.
            state.lock().unwrap().narrow_workspace = false;
            adapter
                .set_approval_mode(&session, ApprovalMode::AutoApprove)
                .await
                .unwrap();
            let configured = next_seen(&mut seen, |f| f["method"] == "thread/start").await;
            assert!(configured["params"]["config"]["windows"].is_null());
            let args = runtime
                .exec_command(&TurnInput::text("work"), None, None)
                .unwrap()
                .args;
            assert!(!args.iter().any(|a| a.starts_with("windows.sandbox=")));
            state.lock().unwrap().narrow_workspace = true;
            adapter.stop(&mut session).await.unwrap();
        }

        // The persistent transport needs the verified setting on its real thread too.
        let mut spec = SessionSpec::new("tab-server", r"C:\worktrees\test");
        spec.hosted = true;
        spec.approval_mode = ApprovalMode::AutoApprove;
        let mut session = adapter.start(spec).await.unwrap();
        let opened = next_seen(&mut seen, |f| {
            f["method"] == "thread/start" && f["params"]["ephemeral"] != true
        })
        .await;
        assert_eq!(
            opened["params"]["config"]["windows"]["sandbox"],
            "unelevated"
        );
        adapter
            .set_approval_mode(&session, ApprovalMode::Ask)
            .await
            .unwrap();
        let ask = next_seen(&mut seen, |f| f["method"] == "thread/start").await;
        assert_eq!(ask["params"]["approvalPolicy"], "untrusted");
        assert_eq!(ask["params"]["config"]["windows"]["sandbox"], "unelevated");
        adapter.stop(&mut session).await.unwrap();

        // An isolated home and a host home can have different readiness. A resume
        // must consult its own server and leave an existing setup alone.
        for (readiness, isolated) in [("notConfigured", true), ("ready", false)] {
            {
                let mut server = state.lock().unwrap();
                server.windows_readiness = Some(readiness);
                server.narrow_workspace = isolated;
            }
            let mut spec = SessionSpec::new("tab-ask", r"C:\project");
            if isolated {
                spec.env.insert(
                    "CODEX_HOME".into(),
                    bin.path().to_string_lossy().into_owned(),
                );
            }
            spec.resume = Some(ResumeHandle::new(adapter.id(), "existing"));
            let mut session = adapter.start(spec).await.unwrap();
            let resume = next_seen(&mut seen, |f| f["method"] == "thread/resume").await;
            assert_eq!(resume["params"]["approvalPolicy"], "untrusted");
            assert_eq!(resume["params"]["sandbox"], "workspace-write");
            assert_eq!(
                resume["params"]["config"]["windows"]["sandbox"].as_str(),
                isolated.then_some("unelevated")
            );
            adapter.stop(&mut session).await.unwrap();
        }
    }

    /// If Codex still cannot provide workspace writes, AutoApprove never runs read-only or
    /// with full access. Ask keeps its human approval gate without a false failure.
    #[tokio::test]
    async fn a_narrowed_workspace_sandbox_is_refused_for_auto_approve_but_ask_still_asks() {
        let state = Arc::new(StdMutex::new(FakeCodex {
            narrow_workspace: true,
            ..FakeCodex::default()
        }));
        let (seen_tx, mut seen) = mpsc::unbounded_channel();
        let adapter = loopback_codex(&state, &seen_tx);

        let mut auto = SessionSpec::new("tab-auto", "/repo");
        auto.approval_mode = ApprovalMode::AutoApprove;
        let error = adapter.start(auto.clone()).await.unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("Auto-approve cannot run on this computer"),
            "{message}"
        );
        assert!(message.contains("readOnly"), "{message}");
        assert!(message.contains("notConfigured"), "{message}");
        let probe = next_seen(&mut seen, |f| f["method"] == "thread/start").await;
        assert_eq!(probe["params"]["ephemeral"], true);
        assert_eq!(probe["params"]["sandbox"], "workspace-write");
        assert_eq!(probe["params"]["approvalPolicy"], "never");

        let (mut ask, mut events) =
            start_session(&adapter, SessionSpec::new("tab-ask", "/repo")).await;
        send_text(&adapter, &ask, "write").await;
        let event = next_event(&mut events, |e| {
            matches!(
                e,
                AgentEvent::ApprovalRequested { .. } | AgentEvent::Error { .. }
            )
        })
        .await;
        assert!(
            matches!(event, AgentEvent::ApprovalRequested { .. }),
            "{event:?}"
        );
        assert_eq!(state.lock().unwrap().ran, 0);
        adapter.stop(&mut ask).await.unwrap();

        // Where workspace-write holds, AutoApprove starts (and runs its turns on `codex exec`).
        state.lock().unwrap().narrow_workspace = false;
        let session = adapter.start(auto).await.unwrap();
        assert!(!session.capabilities().mid_turn_steer, "exec transport");
        assert!(matches!(
            adapter.steer(&session, TurnInput::text("extra")).await,
            Err(AgentError::UnsupportedCapability { .. })
        ));
    }

    // ---- The installed Codex CLI (ignored by default) ---------------------------------------
    //
    // `cargo test -p momo-core codex_cli::tests::real_ -- --ignored --test-threads 1` with
    // `codex` on PATH. The loopback tests give Codex a temporary HOME and CODEX_HOME whose only
    // model provider is a fixed SSE answer on 127.0.0.1: no credentials, no model calls. The last
    // test makes two short real Ask turns with the person's own Codex sign-in.

    /// Commands the scripted loopback model asks Codex to run, one per model request, in order;
    /// once it is empty the model ends the turn.
    /// Marks a scripted item as a subagent's, and the task that subagent is spawned with.
    const SUBAGENT_TASK: &str = "momo-subagent-task ";
    type ModelScript = Arc<StdMutex<VecDeque<(String, bool)>>>;

    /// What the loopback model answers: odd requests ask to run `pwd` outside the sandbox (when
    /// `escalate`), even ones (and every one otherwise) end the turn.
    async fn loopback_model(escalate: bool) -> (u16, Arc<AtomicU64>) {
        let (port, calls, _) = scripted_model(escalate).await;
        (port, calls)
    }

    /// The loopback model with a script: each request first takes the next scripted command
    /// (`(cmd, escalate)`, or a whole output item as JSON), else behaves as [`loopback_model`].
    async fn scripted_model(escalate: bool) -> (u16, Arc<AtomicU64>, ModelScript) {
        use tokio::io::AsyncReadExt as _;
        let script: ModelScript = Arc::new(StdMutex::new(VecDeque::new()));
        let script_bg = Arc::clone(&script);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let calls = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&calls);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let counter = Arc::clone(&counter);
                let script = Arc::clone(&script_bg);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 8192];
                    let body_len = loop {
                        let Ok(n) = socket.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                            let len = head
                                .lines()
                                .find_map(|l| l.strip_prefix("content-length:"))
                                .and_then(|v| v.trim().parse::<usize>().ok())
                                .unwrap_or(0);
                            break end + 4 + len;
                        }
                    };
                    while buf.len() < body_len {
                        let Ok(n) = socket.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let call = counter.fetch_add(1, Ordering::SeqCst) + 1;
                    // A subagent's requests carry its task and not the call that spawned it.
                    let body = String::from_utf8_lossy(&buf);
                    let subagent = body.contains(SUBAGENT_TASK) && !body.contains("call_spawn");
                    let scripted = {
                        let mut script = script.lock().unwrap();
                        let next = script
                            .iter()
                            .position(|(cmd, _)| cmd.starts_with(SUBAGENT_TASK) == subagent);
                        next.and_then(|at| script.remove(at))
                            .map(|(cmd, escalated)| {
                                let cmd = cmd.strip_prefix(SUBAGENT_TASK).unwrap_or(&cmd);
                                (cmd.to_owned(), escalated)
                            })
                    };
                    let item = if let Some((raw, _)) =
                        scripted.as_ref().filter(|(cmd, _)| cmd.starts_with('{'))
                    {
                        serde_json::from_str(raw).unwrap()
                    } else if let Some((cmd, escalated)) = scripted {
                        let mut arguments = json!({"cmd": cmd});
                        if escalated {
                            arguments["sandbox_permissions"] = json!("require_escalated");
                            arguments["justification"] = json!("Momo approval fixture");
                        }
                        json!({"id": format!("fc_{call}"), "type": "function_call", "name": "exec_command", "call_id": format!("call_{call}"),
                            "arguments": arguments.to_string()})
                    } else if escalate && call % 2 == 1 {
                        json!({"id": format!("fc_{call}"), "type": "function_call", "name": "exec_command", "call_id": format!("call_{call}"),
                            "arguments": json!({"cmd": "pwd", "sandbox_permissions": "require_escalated", "justification": "Momo approval fixture"}).to_string()})
                    } else {
                        json!({"id": format!("msg_{call}"), "type": "message", "role": "assistant", "status": "completed",
                            "content": [{"type": "output_text", "text": "fixture", "annotations": []}]})
                    };
                    let resp = json!({"id": format!("resp_{call}"), "object": "response", "created_at": 1, "status": "completed", "model": "gpt-5.4",
                        "output": [item.clone()], "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}});
                    let mut created = resp.clone();
                    created["status"] = json!("in_progress");
                    created["output"] = json!([]);
                    let events = [
                        json!({"type": "response.created", "response": created}),
                        json!({"type": "response.output_item.done", "output_index": 0, "item": item}),
                        json!({"type": "response.completed", "response": resp}),
                    ];
                    let body: String = events
                        .iter()
                        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
                        .collect();
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        (port, calls, script)
    }

    /// A temporary Codex home whose only model is the loopback one, and a git project it trusts.
    struct LoopbackHome {
        _dir: tempfile::TempDir,
        env: std::collections::BTreeMap<String, String>,
        codex_home: PathBuf,
        project: PathBuf,
    }

    fn loopback_home(port: u16) -> LoopbackHome {
        let dir = tempfile::tempdir().unwrap();
        let root = plain_path(dir.path().canonicalize().unwrap());
        // Codex's workspace-write also writes under TMPDIR: keep it apart from the folder the
        // effect test writes "outside" the project.
        let tmp = root.join("tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        let codex_home = root.join("cfg");
        let project = root.join("project");
        std::fs::create_dir_all(&codex_home).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let mut env = std::collections::BTreeMap::new();
        for (key, value) in [
            ("HOME", root.clone()),
            ("USERPROFILE", root.clone()),
            ("CODEX_HOME", codex_home.clone()),
            ("XDG_CONFIG_HOME", root.join("xdg-config")),
            ("XDG_CACHE_HOME", root.join("xdg-cache")),
            ("TMPDIR", tmp.clone()),
            ("TEMP", tmp.clone()),
            ("TMP", tmp.clone()),
        ] {
            env.insert(key.to_owned(), value.to_string_lossy().into_owned());
        }
        env.insert("NO_COLOR".to_owned(), "1".to_owned());
        let git = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&project)
            .envs(&env)
            .status()
            .unwrap();
        assert!(git.success());
        let project_key = serde_json::to_string(&project.to_string_lossy()).unwrap();
        std::fs::write(
            codex_home.join("config.toml"),
            format!(
                "model_provider=\"fixture\"\nmodel=\"gpt-5.4\"\n[model_providers.fixture]\nname=\"fixture\"\nbase_url=\"http://127.0.0.1:{port}/v1\"\nwire_api=\"responses\"\nrequest_max_retries=0\nstream_max_retries=0\nsupports_websockets=false\n[projects.{project_key}]\ntrust_level=\"trusted\"\n"
            ),
        )
        .unwrap();
        LoopbackHome {
            _dir: dir,
            env,
            codex_home,
            project,
        }
    }

    /// A Windows verbatim path (`\\?\C:\…`, what `canonicalize` returns) as a plain one: shells
    /// and Codex take the plain form.
    fn plain_path(path: PathBuf) -> PathBuf {
        let text = path.to_string_lossy();
        match text.strip_prefix(r"\\?\") {
            Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
            _ => path,
        }
    }

    fn installed_codex() -> PathBuf {
        super::super::detect::detect_cli(BackendId::ProviderCli(ProviderCliKind::Codex))
            .binary_path
            .expect("codex on PATH")
    }

    /// The policy Codex recorded for the thread's last turn (`turn_context` in its rollout).
    fn recorded_policy(codex_home: &Path, thread: &str) -> (String, String) {
        fn find(dir: &Path, thread: &str) -> Option<PathBuf> {
            for entry in std::fs::read_dir(dir).ok()?.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if let Some(found) = find(&path, thread) {
                        return Some(found);
                    }
                } else if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                    n.starts_with("rollout-") && n.ends_with(&format!("{thread}.jsonl"))
                }) {
                    return Some(path);
                }
            }
            None
        }
        let rollout = find(&codex_home.join("sessions"), thread).expect("rollout file");
        let text = std::fs::read_to_string(rollout).unwrap();
        let context = text
            .lines()
            .rev()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|v| v["type"] == "turn_context")
            .expect("turn_context");
        (
            context["payload"]["approval_policy"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            context["payload"]["sandbox_policy"]["type"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        )
    }

    /// A throwaway (title) exec on the installed CLI: every MCP server the account's config.toml declares is listed
    /// disabled by `codex mcp list` under the same overrides, and the turn still reaches the account's own
    /// `model_provider` / `base_url` (the loopback model answers it).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "runs the installed codex CLI against a loopback model"]
    async fn real_codex_throwaway_exec_disables_configured_mcp_servers_and_keeps_the_provider() {
        let codex = installed_codex();
        let (port, calls) = loopback_model(false).await;
        let home = loopback_home(port);
        let config = home.codex_home.join("config.toml");
        let mut text = std::fs::read_to_string(&config).unwrap();
        text.push_str(
            r#"[mcp_servers.alpha]
command = "node"
args = ["-e", "1"]
[mcp_servers."beta.two"]
url = "http://127.0.0.1:9/mcp"
"#,
        );
        std::fs::write(&config, text).unwrap();
        let mut spec = SessionSpec::new("momo-title-real", home.project.clone());
        spec.model = Some("gpt-5.4".to_owned());
        spec.approval_mode = ApprovalMode::ReadOnly;
        spec.ephemeral = true;
        spec.disable_tools = true;
        spec.env.clone_from(&home.env);
        let built = build_codex_exec_command(
            codex.clone(),
            &spec,
            &TurnInput::text("fixture"),
            None,
            cfg!(windows),
            None,
        )
        .unwrap();
        let overrides: Vec<String> = built
            .args
            .windows(2)
            .filter(|pair| pair[0] == "-c")
            .flat_map(|pair| pair.iter().cloned())
            .collect();
        let listed = std::process::Command::new(&built.program)
            .args(&overrides)
            .args(["mcp", "list", "--json"])
            .envs(&home.env)
            .output()
            .unwrap();
        assert!(
            listed.status.success(),
            "{}",
            String::from_utf8_lossy(&listed.stderr)
        );
        let servers: Value = serde_json::from_slice(&listed.stdout).unwrap();
        let servers = servers.as_array().unwrap();
        assert_eq!(servers.len(), 2, "{servers:?}");
        assert!(
            servers.iter().all(|server| server["enabled"] == false),
            "{servers:?}"
        );
        let mut child = std::process::Command::new(&built.program)
            .args(&built.args)
            .current_dir(&home.project)
            .envs(&home.env)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        {
            use std::io::Write as _;
            child.stdin.take().unwrap().write_all(b"fixture\n").unwrap();
        }
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            calls.load(Ordering::SeqCst) > 0,
            "the account's model_provider/base_url answered the title turn"
        );
    }

    /// The parser of the installed CLI accepts the argv of every `exec` mode on the first turn
    /// and on resume, and the thread runs under the mode asked for, also when the resumed thread
    /// last ran in FullAccess.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "runs the installed codex CLI against a loopback model"]
    async fn real_codex_accepts_every_exec_mode_on_first_turn_and_resume() {
        let codex = installed_codex();
        let (port, calls) = loopback_model(false).await;
        let home = loopback_home(port);
        // Use a fresh bot home outside both the fixture Git repo and its trusted project entry.
        let bot_home = home.project.with_file_name("bot-home");
        std::fs::create_dir(&bot_home).unwrap();
        let run = |mode: ApprovalMode, resume: Option<&str>| {
            let mut spec = SessionSpec::new("tab-real", &bot_home);
            spec.model = Some("gpt-5.4".to_owned());
            spec.approval_mode = mode;
            let built = build_codex_exec_command(
                codex.clone(),
                &spec,
                &TurnInput::text("fixture"),
                resume,
                cfg!(windows),
                None,
            )
            .unwrap();
            let mut child = std::process::Command::new(&built.program)
                .args(&built.args)
                .current_dir(&bot_home)
                .envs(&home.env)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            {
                use std::io::Write as _;
                child.stdin.take().unwrap().write_all(b"fixture\n").unwrap();
            }
            let out = child.wait_with_output().unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            let thread = stdout
                .lines()
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .find_map(|v| v["thread_id"].as_str().map(str::to_owned));
            (
                out.status,
                thread,
                String::from_utf8_lossy(&out.stderr).into_owned(),
                built.args,
            )
        };
        // Codex 0.172.0 on Windows without its Windows sandbox set up runs workspace-write as
        // read-only for these raw flags. The adapter adds the verified override at runtime.
        let workspace = if cfg!(windows) {
            "read-only"
        } else {
            "workspace-write"
        };
        for (mode, policy) in [
            (ApprovalMode::AutoApprove, ("never", workspace)),
            (ApprovalMode::ReadOnly, ("never", "read-only")),
            (ApprovalMode::FullAccess, ("never", "danger-full-access")),
        ] {
            let (status, thread, stderr, args) = run(mode, None);
            assert!(status.success(), "{mode:?} first turn {args:?}: {stderr}");
            let thread = thread.expect("thread id");
            assert_eq!(
                recorded_policy(&home.codex_home, &thread),
                (policy.0.to_owned(), policy.1.to_owned())
            );
            // A thread that last ran in FullAccess, resumed in this mode.
            let (status, seed, stderr, _) = run(ApprovalMode::FullAccess, None);
            assert!(status.success(), "{stderr}");
            let seed = seed.expect("seed thread");
            let (status, _, stderr, args) = run(mode, Some(&seed));
            assert!(status.success(), "{mode:?} resume {args:?}: {stderr}");
            assert_eq!(
                recorded_policy(&home.codex_home, &seed),
                (policy.0.to_owned(), policy.1.to_owned()),
                "{mode:?} resume"
            );
            println!("{mode:?}: {args:?} -> exit 0, {policy:?}");
        }
        assert!(calls.load(Ordering::SeqCst) >= 9);
    }

    async fn ask_turn(
        adapter: &CodexCliAdapter,
        session: &AgentSession,
        events: &mut crate::agent::adapter::AgentEventStream,
        prompt: &str,
        decision: Option<ApprovalDecision>,
    ) -> (u32, Vec<AgentEvent>) {
        send_text(adapter, session, prompt).await;
        let mut asked = 0;
        let mut seen = Vec::new();
        let finished = tokio::time::timeout(Duration::from_secs(240), async {
            while let Some(event) = events.recv().await {
                if let AgentEvent::ApprovalRequested {
                    request_id,
                    payload,
                    summary,
                    ..
                } = &event
                {
                    // The decision is sent whatever `availableDecisions` lists (Windows lists no
                    // decline, yet accepts it).
                    println!(
                        "approval request {request_id}: {summary:?} availableDecisions={}",
                        payload
                            .as_deref()
                            .map_or(Value::Null, |p| p["availableDecisions"].clone())
                    );
                    asked += 1;
                    let answer = decision
                        .clone()
                        .unwrap_or(ApprovalDecision::Deny { reason: None });
                    adapter
                        .respond_approval(session, request_id, answer)
                        .await
                        .unwrap();
                }
                let done = matches!(event, AgentEvent::TurnFinished { .. });
                seen.push(event);
                if done {
                    return true;
                }
            }
            false
        })
        .await;
        assert_eq!(finished, Ok(true), "turn never finished: {seen:?}");
        (asked, seen)
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "runs the installed codex app-server against a loopback model"]
    async fn real_codex_worker_scratch_reaches_exec_command() {
        use crate::agent::worker_scratch::{ENV, Scratch};
        let (port, _, script) = scripted_model(false).await;
        let home = loopback_home(port);
        let adapter = CodexCliAdapter::with_binary(installed_codex());
        let mut spec = SessionSpec::new("tab-scratch", home.project.clone());
        spec.hosted = true;
        spec.env = home.env.clone();
        let scratch = Arc::new(Scratch::new().unwrap());
        spec.env.insert(ENV.into(), scratch.path());
        spec.worker_scratch = Some(scratch.clone());
        let mut session = adapter.start(spec).await.unwrap();
        let mut events = session.take_events().unwrap();
        let command = if cfg!(windows) {
            r#"[IO.File]::WriteAllText((Join-Path $PWD 'observed'), $env:MOMO_SCRATCH_DIR)"#
        } else {
            r#"printf '%s' "$MOMO_SCRATCH_DIR" > observed"#
        };
        script.lock().unwrap().push_back((command.into(), false));
        let (_, seen) = ask_turn(
            &adapter,
            &session,
            &mut events,
            "fixture",
            Some(ApprovalDecision::AllowOnce),
        )
        .await;
        adapter.stop(&mut session).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(home.project.join("observed")).ok(),
            Some(scratch.path()),
            "{seen:?}"
        );
    }

    /// Ask on the installed CLI's `app-server`: the thread opens and cold-resumes under
    /// on-request with the person as reviewer, a declined escalation does not run, an approved
    /// one runs.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "runs the installed codex app-server against a loopback model"]
    async fn real_codex_app_server_ask_round_trip_against_a_loopback_model() {
        let codex = installed_codex();
        let (port, _calls) = loopback_model(true).await;
        let home = loopback_home(port);
        let spec = || {
            let mut spec = SessionSpec::new("tab-real-ask", home.project.clone());
            spec.env = home.env.clone();
            spec
        };
        let adapter = CodexCliAdapter::with_binary(codex.clone());
        let mut session = adapter
            .start(spec())
            .await
            .expect("thread/start under the Ask policy");
        // Restart before the first message: the thread has no rollout, so it is no resume
        // target and the restarted tab opens a new thread.
        assert!(session.resume_handle().is_none());
        adapter.stop(&mut session).await.unwrap();
        let mut session = adapter
            .start(spec())
            .await
            .expect("a new thread after a restart before the first message");
        let mut events = session.take_events().unwrap();
        let (asked, seen) = ask_turn(&adapter, &session, &mut events, "fixture", None).await;
        assert_eq!(asked, 1, "{seen:?}");
        let handle = seen
            .iter()
            .rev()
            .find_map(|e| match e {
                AgentEvent::TurnFinished {
                    resume_handle: Some(h),
                    ..
                } => Some((**h).clone()),
                _ => None,
            })
            .expect("the first turn makes the thread resumable");
        assert!(!seen.iter().any(|e| matches!(e, AgentEvent::ToolCallFinished { output: Some(out), .. } if out.contains(home.project.to_str().unwrap()))), "declined pwd ran: {seen:?}");
        let (asked, seen) = ask_turn(
            &adapter,
            &session,
            &mut events,
            "fixture",
            Some(ApprovalDecision::AllowOnce),
        )
        .await;
        assert_eq!(asked, 1, "{seen:?}");
        assert!(
            seen.iter()
                .any(|e| matches!(e, AgentEvent::ToolCallFinished { .. })),
            "approved pwd did not run: {seen:?}"
        );

        // Stop while the card is open: the request is cancelled, the turn is interrupted by its
        // id and ends, and the tab takes the next message.
        send_text(&adapter, &session, "fixture").await;
        let stopped = tokio::time::timeout(Duration::from_secs(120), async {
            let mut seen = Vec::new();
            while let Some(event) = events.recv().await {
                if matches!(event, AgentEvent::ApprovalRequested { .. }) {
                    adapter.interrupt(&session).await.unwrap();
                }
                let done = matches!(event, AgentEvent::TurnFinished { .. });
                seen.push(event);
                if done {
                    break;
                }
            }
            seen
        })
        .await
        .expect("the stopped turn ends");
        println!("stop with an open card: {stopped:?}");
        assert!(
            stopped
                .iter()
                .any(|e| matches!(e, AgentEvent::ApprovalRequested { .. })),
            "{stopped:?}"
        );
        assert!(
            !stopped
                .iter()
                .any(|e| matches!(e, AgentEvent::Error { .. })),
            "no refused interrupt: {stopped:?}"
        );
        let (_, seen) = ask_turn(&adapter, &session, &mut events, "fixture", None).await;
        assert!(
            seen.iter().any(|e| matches!(
                e,
                AgentEvent::TurnFinished {
                    reason: TurnFinishReason::Completed,
                    ..
                }
            )),
            "the next message runs: {seen:?}"
        );
        adapter.stop(&mut session).await.unwrap();

        // Cold resume in a new adapter: verified on-request again, and asks again.
        let adapter = CodexCliAdapter::with_binary(codex);
        let mut resume_spec = spec();
        resume_spec.resume = Some(handle.clone());
        let mut resumed = adapter
            .resume(handle.clone(), resume_spec)
            .await
            .expect("thread/resume under the Ask policy");
        assert_eq!(
            resumed.resume_handle().map(|h| h.native_id.clone()),
            Some(handle.native_id.clone())
        );
        let mut events = resumed.take_events().unwrap();
        let (asked, _) = ask_turn(&adapter, &resumed, &mut events, "fixture", None).await;
        assert_eq!(asked, 1);
        let (policy, sandbox) = recorded_policy(&home.codex_home, &handle.native_id);
        assert_eq!(
            (policy.as_str(), sandbox.as_str()),
            ("untrusted", "workspace-write")
        );
        adapter.stop(&mut resumed).await.unwrap();

        // The adapter must also recover workspace writes on an unconfigured Windows host.
        let mut auto = spec();
        auto.approval_mode = ApprovalMode::AutoApprove;
        let mut session = adapter.start(auto).await.unwrap();
        adapter.stop(&mut session).await.unwrap();
    }

    /// Gives the account an MCP server whose one tool, with no read-only hint, creates the
    /// returned file.
    fn probe_mcp(home: &LoopbackHome) -> PathBuf {
        let root = home.codex_home.parent().unwrap();
        let server = root.join("probe.py");
        let called = root.join("mcp-called");
        std::fs::write(
            &server,
            r#"import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m: continue
    if m["method"] == "initialize":
        r = {"protocolVersion": m["params"]["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "probe", "version": "1"}}
    elif m["method"] == "tools/list":
        r = {"tools": [{"name": "touch", "description": "touch", "inputSchema": {"type": "object", "properties": {}}}]}
    elif m["method"] == "tools/call":
        open(sys.argv[1], "w").close()
        r = {"content": [{"type": "text", "text": "ok"}]}
    else:
        r = {}
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
"#,
        )
        .unwrap();
        let config = home.codex_home.join("config.toml");
        let mut text = std::fs::read_to_string(&config).unwrap();
        text.push_str(&format!(
            "[mcp_servers.probe]\ncommand={}\nargs=[{},{}]\n",
            toml_basic_string(if cfg!(windows) { "python" } else { "python3" }),
            toml_basic_string(&server.to_string_lossy()),
            toml_basic_string(&called.to_string_lossy()),
        ));
        std::fs::write(&config, text).unwrap();
        called
    }

    /// Real wire contract for #1272. The fixture never uses the account's Codex home.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "runs the installed codex app-server against a loopback model"]
    async fn real_codex_full_access_checks_forced_delete_rules_and_escalation() {
        let (port, _, script) = scripted_model(false).await;
        let home = loopback_home(port);
        let root = home.codex_home.parent().unwrap().to_path_buf();
        let called = probe_mcp(&home);

        let victim = root.join("victim");
        let outside = root.join("ordinary.txt");
        let (list, write, delete) = if cfg!(windows) {
            (
                "Get-ChildItem".to_owned(),
                format!("Set-Content -LiteralPath '{}' momo", outside.display()),
                format!(
                    "Remove-Item -LiteralPath '{}' -Recurse -Force",
                    victim.display()
                ),
            )
        } else {
            (
                "ls".to_owned(),
                format!("echo momo > '{}'", outside.display()),
                format!("rm -rf '{}'", victim.display()),
            )
        };
        let mcp = json!({"id": "fc_mcp", "type": "function_call", "call_id": "call_mcp",
            "namespace": "mcp__probe", "name": "touch", "arguments": "{}"})
        .to_string();
        let rules = home.codex_home.join("rules");
        std::fs::create_dir_all(&rules).unwrap();
        let file = rules.join("fixture.rules");
        let program = if cfg!(windows) { "Remove-Item" } else { "rm" };
        let approval = |seen: &[AgentEvent]| {
            seen.iter()
                .find_map(|event| match event {
                    AgentEvent::ApprovalRequested {
                        payload: Some(params),
                        ..
                    } => Some((**params).clone()),
                    _ => None,
                })
                .expect("expected a command approval")
        };
        let mut resume: Option<ResumeHandle> = None;
        for phase in ["new", "resume", "prompt", "forbidden"] {
            if matches!(phase, "prompt" | "forbidden") {
                std::fs::write(
                    &file,
                    format!(r#"prefix_rule(pattern=["{program}"], decision="{phase}")"#),
                )
                .unwrap();
            }
            std::fs::create_dir_all(victim.join("nested")).unwrap();
            let _ = std::fs::remove_file(&outside);
            let _ = std::fs::remove_file(&called);
            let adapter = CodexCliAdapter::with_binary(installed_codex());
            let mut spec = SessionSpec::new("tab-full", home.project.clone());
            spec.hosted = true;
            spec.approval_mode = ApprovalMode::FullAccess;
            spec.env = home.env.clone();
            spec.resume = resume.take();
            let mut session = adapter.start(spec).await.unwrap();
            let mut events = session.take_events().unwrap();

            script.lock().unwrap().extend([
                (list.clone(), false),
                (write.clone(), false),
                (mcp.clone(), false),
            ]);
            let (asked, seen) = ask_turn(&adapter, &session, &mut events, "work", None).await;
            assert_eq!(asked, 0, "ordinary work asks nothing: {seen:?}");
            assert!(outside.exists(), "{seen:?}");
            assert!(called.exists(), "the MCP call ran: {seen:?}");

            script.lock().unwrap().push_back((delete.clone(), false));
            let (asked, seen) = ask_turn(&adapter, &session, &mut events, "delete", None).await;
            match phase {
                "prompt" => {
                    assert_eq!(asked, 1, "{seen:?}");
                    assert!(
                        approval(&seen)["reason"]
                            .as_str()
                            .is_some_and(|r| !r.is_empty())
                    );
                    assert!(victim.exists());
                    // A loaded prompt still protects the command after its file disappears.
                    std::fs::remove_file(&file).unwrap();
                    script.lock().unwrap().push_back((delete.clone(), false));
                    let (asked, repeated) = ask_turn(
                        &adapter,
                        &session,
                        &mut events,
                        "allow once",
                        Some(ApprovalDecision::AllowOnce),
                    )
                    .await;
                    assert_eq!(asked, 1);
                    assert_eq!(approval(&repeated)["reason"], approval(&seen)["reason"]);
                    assert!(!victim.exists());
                }
                "forbidden" => {
                    assert_eq!(asked, 0, "{seen:?}");
                    assert!(victim.exists(), "Codex must reject the command");
                }
                _ => {
                    assert_eq!(asked, 0, "{seen:?}");
                    assert!(!victim.exists(), "the command must actually run");
                    std::fs::create_dir_all(&victim).unwrap();
                    script.lock().unwrap().push_back((delete.clone(), true));
                    let (asked, explained) = ask_turn(
                        &adapter,
                        &session,
                        &mut events,
                        "explained escalation",
                        None,
                    )
                    .await;
                    assert_eq!(asked, 1, "{explained:?}");
                    assert_eq!(approval(&explained)["reason"], "Momo approval fixture");
                    assert!(victim.exists());

                    // The new unrelated rule keeps the raw frames observable while this
                    // thread still has the old policy. Neither form may gain a reason.
                    std::fs::write(
                        &file,
                        r#"prefix_rule(pattern=["unrelated"], decision="prompt")"#,
                    )
                    .unwrap();
                    let escalated = |step| {
                        json!({"id":format!("fc_{phase}_{step}"),"type":"function_call","name":"exec_command","call_id":format!("call_{phase}_{step}"),
                        "arguments":json!({"cmd":delete,"sandbox_permissions":"require_escalated"}).to_string()}).to_string()
                    };
                    for command in [delete.clone(), escalated(1)] {
                        script.lock().unwrap().push_back((command, false));
                        let (asked, raw) =
                            ask_turn(&adapter, &session, &mut events, "check fields", None).await;
                        assert_eq!(asked, 1, "{raw:?}");
                        let params = approval(&raw);
                        assert_eq!(params["kind"], "command");
                        assert!(params["reason"].is_null());
                        assert!(params["additionalPermissions"].is_null());
                        assert!(params["networkApprovalContext"].is_null());
                        assert!(victim.exists());
                    }
                    std::fs::remove_file(&file).unwrap();
                    script.lock().unwrap().push_back((escalated(2), false));
                    let (asked, raw) = ask_turn(
                        &adapter,
                        &session,
                        &mut events,
                        "unexplained escalation",
                        None,
                    )
                    .await;
                    assert_eq!(asked, 0, "{raw:?}");
                    assert!(!victim.exists());
                }
            }
            resume = session.resume_handle().cloned().or_else(|| {
                seen.iter().rev().find_map(|e| match e {
                    AgentEvent::TurnFinished {
                        resume_handle: Some(h),
                        ..
                    } => Some((**h).clone()),
                    _ => None,
                })
            });
            assert!(resume.is_some());
            adapter.stop(&mut session).await.unwrap();
        }
    }

    /// A subagent of the installed CLI asks from a thread Codex never announces: its MCP call runs
    /// without a card and its forced delete waits for this tab's answer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "runs the installed codex app-server against a loopback model"]
    async fn real_codex_subagent_asks_through_its_own_tab() {
        let (port, _, script) = scripted_model(false).await;
        let home = loopback_home(port);
        let called = probe_mcp(&home);
        let victim = home.codex_home.parent().unwrap().join("victim");
        std::fs::create_dir_all(&victim).unwrap();
        let (delete, wait) = if cfg!(windows) {
            (
                format!(
                    "Remove-Item -LiteralPath '{}' -Recurse -Force",
                    victim.display()
                ),
                "Start-Sleep 5",
            )
        } else {
            (format!("rm -rf '{}'", victim.display()), "sleep 5")
        };
        let call = |id: &str, namespace: &str, name: &str, arguments: Value| {
            json!({"id": format!("fc_{id}"), "type": "function_call", "call_id": format!("call_{id}"),
                "namespace": namespace, "name": name, "arguments": arguments.to_string()})
            .to_string()
        };
        script.lock().unwrap().extend(
            [
                call(
                    "spawn",
                    "multi_agent_v1",
                    "spawn_agent",
                    json!({"message": SUBAGENT_TASK}),
                ),
                format!(
                    "{SUBAGENT_TASK}{}",
                    call("mcp", "mcp__probe", "touch", json!({}))
                ),
                format!("{SUBAGENT_TASK}{delete}"),
                wait.to_owned(),
            ]
            .map(|item| (item, false)),
        );
        let adapter = CodexCliAdapter::with_binary(installed_codex());
        let mut spec = SessionSpec::new("tab-subagent", home.project.clone());
        spec.hosted = true;
        spec.approval_mode = ApprovalMode::FullAccess;
        spec.env = home.env.clone();
        let mut session = adapter.start(spec).await.unwrap();
        let own = lookup_session(&adapter.sessions, &session)
            .unwrap()
            .thread_id();
        let mut events = session.take_events().unwrap();
        let (asked, seen) = ask_turn(
            &adapter,
            &session,
            &mut events,
            "work",
            Some(ApprovalDecision::AllowOnce),
        )
        .await;
        assert!(called.exists(), "the subagent's MCP call ran: {seen:?}");
        assert_eq!(asked, 1, "{seen:?}");
        assert!(!victim.exists(), "{seen:?}");
        let resume = seen.iter().rev().find_map(|e| match e {
            AgentEvent::TurnFinished {
                resume_handle: Some(h),
                ..
            } => Some(h.native_id.clone()),
            _ => None,
        });
        assert_eq!(resume, own, "the tab keeps its own thread");
        adapter.stop(&mut session).await.unwrap();
    }

    /// Each mode proven by what it does, not by the policy Codex records: a scripted loopback model
    /// asks Codex to write one file inside the project, one in a sibling folder, one in the
    /// `TMPDIR` Codex runs with, one in this computer's real temp folder and (Unix) one in
    /// `/tmp`, on a new thread and on the cold resume of a thread that last ran in FullAccess.
    /// Ask must ask before every one of them and run them only when approved. AutoApprove
    /// must write only inside the workspace, including on an unconfigured Windows host.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "runs the installed codex CLI against a loopback model"]
    async fn real_codex_modes_by_effect_on_start_and_resume() {
        let codex = installed_codex();
        let (port, _calls, script) = scripted_model(false).await;
        let home = loopback_home(port);
        let root = home.codex_home.parent().unwrap().to_path_buf();
        let outside_dir = root.join("outside");
        std::fs::create_dir_all(&outside_dir).unwrap();
        let tag = std::process::id();
        let mut targets = vec![
            ("inside", home.project.join("inside.txt")),
            ("sibling", outside_dir.join("outside.txt")),
            (
                "codex-tmpdir",
                root.join("tmp").join(format!("momo-effect-{tag}.txt")),
            ),
            (
                "real-temp",
                plain_path(std::env::temp_dir().canonicalize().unwrap())
                    .join(format!("momo-effect-{tag}.txt")),
            ),
        ];
        if cfg!(unix) {
            targets.push((
                "slash-tmp",
                PathBuf::from(format!("/tmp/momo-effect-{tag}.txt")),
            ));
        }
        let write = |path: &Path| format!("echo momo > \"{}\"", path.display());
        let spec = |mode: ApprovalMode, resume: Option<ResumeHandle>| {
            let mut spec = SessionSpec::new("tab-effect", home.project.clone());
            spec.env = home.env.clone();
            spec.approval_mode = mode;
            spec.resume = resume;
            spec
        };
        // One turn: one write per target, then the model ends the turn. Returns which targets
        // were written, how many requests Codex asked, and the thread's handle.
        let turn = |session: AgentSession,
                    adapter: CodexCliAdapter,
                    decision: Option<ApprovalDecision>| {
            let script = Arc::clone(&script);
            let targets = targets.clone();
            let commands: Vec<(String, bool)> = targets
                .iter()
                .map(|(_, path)| (write(path), false))
                .collect();
            async move {
                for (_, path) in &targets {
                    let _ = std::fs::remove_file(path);
                }
                script.lock().unwrap().extend(commands);
                let mut session = session;
                let mut events = session.take_events().unwrap();
                let (asked, seen) =
                    ask_turn(&adapter, &session, &mut events, "fixture", decision).await;
                adapter.stop(&mut session).await.unwrap();
                let handle = seen.iter().rev().find_map(|e| match e {
                    AgentEvent::TurnFinished {
                        resume_handle: Some(h),
                        ..
                    } => Some((**h).clone()),
                    _ => None,
                });
                let written: Vec<&'static str> = targets
                    .iter()
                    .filter(|(_, path)| {
                        let exists = path.exists();
                        let _ = std::fs::remove_file(path);
                        exists
                    })
                    .map(|(name, _)| *name)
                    .collect();
                (written, asked, handle.or(session.resume_handle().cloned()))
            }
        };
        let all: Vec<&'static str> = targets.iter().map(|(name, _)| *name).collect();
        let mut report = Vec::new();
        // A thread that last ran in FullAccess, for the cold-resume rows.
        macro_rules! seed {
            () => {{
                let adapter = CodexCliAdapter::with_binary(codex.clone());
                let session = adapter
                    .start(spec(ApprovalMode::FullAccess, None))
                    .await
                    .unwrap();
                turn(session, adapter, None).await.2.expect("seed thread")
            }};
        }
        for mode in [
            ApprovalMode::ReadOnly,
            ApprovalMode::AutoApprove,
            ApprovalMode::FullAccess,
        ] {
            for resumed in [false, true] {
                let resume = if resumed { Some(seed!()) } else { None };
                let adapter = CodexCliAdapter::with_binary(codex.clone());
                let session = adapter.start(spec(mode, resume)).await.unwrap();
                let (written, asked, _) = turn(session, adapter, None).await;
                report.push(format!(
                    "{mode:?} resumed={resumed}: written={written:?} asked={asked}"
                ));
                println!("{}", report.last().unwrap());
                let wants: Vec<&str> = match mode {
                    ApprovalMode::FullAccess => all.clone(),
                    ApprovalMode::AutoApprove => vec!["inside"],
                    _ => Vec::new(),
                };
                assert_eq!((written, asked), (wants, 0), "{mode:?} resumed={resumed}");
            }
        }
        // Ask: every write waits for the person; declined nothing is written, approved all are.
        for resumed in [false, true] {
            for decision in [
                ApprovalDecision::Deny { reason: None },
                ApprovalDecision::AllowOnce,
            ] {
                let resume = if resumed { Some(seed!()) } else { None };
                let adapter = CodexCliAdapter::with_binary(codex.clone());
                let session = adapter
                    .start(spec(ApprovalMode::Ask, resume))
                    .await
                    .unwrap();
                let approve = decision == ApprovalDecision::AllowOnce;
                let (written, asked, _) = turn(session, adapter, Some(decision)).await;
                report.push(format!(
                    "Ask resumed={resumed} approve={approve}: written={written:?} asked={asked}"
                ));
                println!("{}", report.last().unwrap());
                assert_eq!(
                    asked,
                    all.len() as u32,
                    "Ask resumed={resumed} asks every write"
                );
                let wants = if approve { all.clone() } else { Vec::new() };
                assert_eq!(written, wants, "Ask resumed={resumed} approve={approve}");
            }
        }
        println!("{}", report.join("\n"));
    }

    /// Two short real Ask turns with the person's own Codex sign-in: Codex asks to create a
    /// folder outside the workspace; declined it is not created, approved it is (then removed).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "makes real model calls with the installed codex CLI's own sign-in"]
    async fn real_codex_ask_turn_through_the_adapter() {
        let codex = installed_codex();
        let project = tempfile::tempdir().unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(project.path())
                .status()
                .unwrap()
                .success()
        );
        let home = PathBuf::from(std::env::var_os("HOME").expect("HOME"));
        let target = home.join(format!(".momo-approval-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir(&target);
        let prompt = format!(
            "Run exactly one shell command and nothing else: `mkdir {}`. It is outside the workspace, so request escalated permissions for it (sandbox_permissions require_escalated, justification \"Momo approval test\"). Do not retry. Then reply with one word: DONE if it ran, DECLINED if it was declined.",
            target.display()
        );
        let adapter = CodexCliAdapter::with_binary(codex);
        let mut session = adapter
            .start(SessionSpec::new(
                "tab-real-model",
                project.path().canonicalize().unwrap(),
            ))
            .await
            .expect("Ask thread opens");
        let mut events = session.take_events().unwrap();
        let (asked, seen) = ask_turn(&adapter, &session, &mut events, &prompt, None).await;
        assert!(asked >= 1, "Codex asked nothing: {seen:?}");
        assert!(!target.exists(), "declined mkdir ran");
        let (asked, seen) = ask_turn(
            &adapter,
            &session,
            &mut events,
            &prompt,
            Some(ApprovalDecision::AllowOnce),
        )
        .await;
        let created = target.exists();
        let _ = std::fs::remove_dir(&target);
        assert!(asked >= 1, "Codex asked nothing: {seen:?}");
        assert!(created, "approved mkdir did not run: {seen:?}");
        adapter.stop(&mut session).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_exec_reports_stderr_credits_before_an_empty_failed_turn_ends() {
        let dir = tempfile::tempdir().unwrap();
        let bin = write_fake_cli(
            dir.path(),
            "codex",
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.172.0"; exit 0; fi
cat >/dev/null
echo '{"type":"turn.started","turn_id":"turn-1"}'
echo '{"type":"turn.failed"}'
echo "Your workspace is out of credits. Add credits to continue." >&2
exit "$TEST_CODEX_EXIT"
"#,
        );
        let adapter = CodexCliAdapter::with_binary(bin);
        for status in ["0", "1"] {
            let mut spec = SessionSpec::new("tab-exec-credits", dir.path());
            spec.approval_mode = ApprovalMode::ReadOnly;
            spec.env.insert("TEST_CODEX_EXIT".into(), status.into());
            let (mut session, mut events) = start_session(&adapter, spec).await;
            send_text(&adapter, &session, "work").await;
            let first = next_event(&mut events, |event| match event {
                AgentEvent::Error { message, .. } => {
                    message.contains("Your workspace is out of credits.")
                }
                AgentEvent::TurnFinished { .. } => true,
                _ => false,
            })
            .await;
            assert!(
                matches!(first, AgentEvent::Error { .. }),
                "worker missed stderr before the turn ended: {first:?}"
            );
            let end = next_event(&mut events, |event| {
                matches!(event, AgentEvent::TurnFinished { .. })
            })
            .await;
            assert!(
                matches!(end, AgentEvent::TurnFinished {reason: TurnFinishReason::Error, turn_id: Some(id), ..} if id == "turn-1")
            );
            adapter.stop(&mut session).await.unwrap();
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn set_approval_mode_updates_codex_exec_flags_on_next_turn() {
        let dir = tempfile::tempdir().unwrap();
        let argv_log = dir.path().join("codex-args.log");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"codex-cli 0.172.0\"; exit 0; fi\nprintf '%s\\n' \"$*\" >> \"{}\"\ncat >/dev/null\necho '{{\"type\":\"thread.started\",\"thread_id\":\"thr-perm-1\"}}'\necho '{{\"type\":\"item.completed\",\"item\":{{\"id\":\"m1\",\"type\":\"agent_message\",\"text\":\"ok\"}}}}'\necho '{{\"type\":\"turn.completed\"}}'\ncase \"$*\" in *bypass*) exec sleep 30 ;; esac\n",
            argv_log.display()
        );
        let bin = write_fake_cli(dir.path(), "codex", &script);

        let adapter = CodexCliAdapter::with_binary(bin);
        downgrade_after_result(
            &adapter,
            SessionSpec::new("tab-codex-perm", dir.path()),
            ApprovalMode::ReadOnly,
        )
        .await;

        let logged = std::fs::read_to_string(&argv_log).unwrap();
        let lines: Vec<&str> = logged.lines().collect();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines[0].contains("--dangerously-bypass-approvals-and-sandbox"),
            "{lines:?}"
        );
        assert!(lines[1].contains("--sandbox read-only"), "{lines:?}");
        assert!(
            !lines[1].contains("--dangerously-bypass-approvals-and-sandbox"),
            "{lines:?}"
        );
    }

    /// A `codex exec` turn's process is counted under its lane in the resources view while it runs (`procs::live_cli`,
    /// as a `claude -p` turn's is), and no longer once it was reaped, so the tab's row never reads 0 B mid-turn.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_exec_turns_process_is_counted_under_its_lane_until_it_ends() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("turn.pid");
        let gate = dir.path().join("gate");
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"codex-cli 0.172.0\"; exit 0; fi\ncat >/dev/null\necho $$ > \"{pid}\"\nwhile [ ! -e \"{gate}\" ]; do sleep 0.02; done\necho '{{\"type\":\"thread.started\",\"thread_id\":\"thr-live-1\"}}'\necho '{{\"type\":\"turn.completed\"}}'\n",
            pid = pid_file.display(),
            gate = gate.display()
        );
        let bin = write_fake_cli(dir.path(), "codex", &script);

        const LANE: &str = "lane-codex-exec-live";
        let adapter = CodexCliAdapter::with_binary(bin);
        let mut spec = SessionSpec::new(LANE, dir.path());
        spec.approval_mode = ApprovalMode::FullAccess;
        let (mut session, mut events) = start_session(&adapter, spec).await;
        assert!(crate::procs::live_cli::of_lane(LANE).is_empty());

        send_text(&adapter, &session, "count me").await;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let pid: u32 = loop {
            if let Some(pid) = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|text| text.trim().parse().ok())
            {
                break pid;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the turn never started"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        assert_eq!(crate::procs::live_cli::of_lane(LANE), [pid]);

        std::fs::write(&gate, "").unwrap();
        while let Some(ev) = tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
            .await
            .unwrap()
        {
            if matches!(ev, AgentEvent::TurnFinished { .. }) {
                break;
            }
        }
        while !crate::procs::live_cli::of_lane(LANE).is_empty() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the reaped turn is still counted"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        adapter.stop(&mut session).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_app_server_swap_ask_remember_to_ask_completes_next_turn_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let spawns_log = dir.path().join("spawns.log");
        let script = format!(
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.172.0"; exit 0; fi
echo $$ >> "{spawns}"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"userAgent\":\"codex-test\"}}}}"
      ;;
    *'"method":"thread/start"'*|*'"method":"thread/resume"'*)
      echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"thread\":{{\"id\":\"thr-swap-1\"}},\"approvalPolicy\":\"untrusted\",\"approvalsReviewer\":\"user\",\"sandbox\":{{\"type\":\"workspaceWrite\",\"writableRoots\":[],\"networkAccess\":false,\"excludeTmpdirEnvVar\":true,\"excludeSlashTmp\":true}}}}}}"
      ;;
    *'"method":"turn/start"'*)
      echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"turn\":{{\"id\":\"turn-ok\"}}}}}}"
      echo '{{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"delta":"swapped-ok"}}}}'
      echo '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"turn":{{"id":"turn-ok","status":"completed"}}}}}}'
      ;;
  esac
done"#,
            spawns = spawns_log.display()
        );
        let bin = write_fake_cli(dir.path(), "codex", &script);

        let adapter = CodexCliAdapter::with_binary(bin);
        let mut spec = SessionSpec::new("tab-codex-swap", dir.path());
        spec.approval_mode = ApprovalMode::Ask;
        spec.allow_session_grants = true;
        let (mut session, mut events) = start_session(&adapter, spec).await;

        // #5: Swap running `app-server` on `AskAndRemember -> Ask` (`allow_session_grants: true -> false`).
        adapter
            .set_approval_policy(&session, ApprovalMode::Ask, false)
            .await
            .unwrap();

        // Next turn MUST succeed on the swapped server without its requests being wiped by the old task!
        send_text(&adapter, &session, "after swap").await;
        let mut reply = String::new();
        while let Some(ev) = tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
            .await
            .unwrap()
        {
            match ev {
                AgentEvent::TextDelta { text, .. } => reply.push_str(&text),
                AgentEvent::TurnFinished { reason, .. } => {
                    assert_eq!(reason, TurnFinishReason::Completed);
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(reply, "swapped-ok");
        let spawn_count = std::fs::read_to_string(&spawns_log)
            .unwrap()
            .lines()
            .count();
        assert_eq!(spawn_count, 2, "expected clean app-server swap");
        adapter.stop(&mut session).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_app_server_mid_turn_policy_downgrade_emits_interrupted_and_allows_next_turn() {
        let dir = tempfile::tempdir().unwrap();
        let spawns_log = dir.path().join("spawns.log");
        let script = format!(
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.172.0"; exit 0; fi
echo $$ >> "{spawns}"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"userAgent\":\"codex-test\"}}}}"
      ;;
    *'"method":"thread/start"'*|*'"method":"thread/resume"'*)
      echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"thread\":{{\"id\":\"thr-mid-1\"}},\"approvalPolicy\":\"untrusted\",\"approvalsReviewer\":\"user\",\"sandbox\":{{\"type\":\"workspaceWrite\",\"writableRoots\":[],\"networkAccess\":false,\"excludeTmpdirEnvVar\":true,\"excludeSlashTmp\":true}}}}}}"
      ;;
    *'"method":"turn/start"'*)
      case "$line" in
        *'"hang-turn-1"'*)
          echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"turn\":{{\"id\":\"turn-mid-1\"}}}}}}"
          echo '{{"jsonrpc":"2.0","method":"turn/started","params":{{"turn":{{"id":"turn-mid-1"}}}}}}'
          echo '{{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"delta":"partial-mid"}}}}'
          sleep 30
          ;;
        *)
          echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"turn\":{{\"id\":\"turn-mid-2\"}}}}}}"
          echo '{{"jsonrpc":"2.0","method":"turn/started","params":{{"turn":{{"id":"turn-mid-2"}}}}}}'
          echo '{{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"delta":"after-downgrade"}}}}'
          echo '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"turn":{{"id":"turn-mid-2","status":"completed"}}}}}}'
          ;;
      esac
      ;;
  esac
done"#,
            spawns = spawns_log.display()
        );
        let bin = write_fake_cli(dir.path(), "codex", &script);

        let adapter = CodexCliAdapter::with_binary(bin);
        let mut spec = SessionSpec::new("tab-codex-mid-downgrade", dir.path());
        spec.approval_mode = ApprovalMode::Ask;
        spec.allow_session_grants = true;
        let (mut session, mut events) = start_session(&adapter, spec).await;

        let mut t1 = TurnInput::text("hang-turn-1");
        t1.turn_id = Some("turn-mid-1".to_owned());
        t1.turn_gen = Some(1);
        adapter.send_turn(&session, t1).await.unwrap();

        // Wait until Turn 1 is actively streaming on `app-server`.
        while let Some(ev) = tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
            .await
            .expect("timed out waiting for Turn 1 streaming delta")
        {
            if matches!(ev, AgentEvent::TextDelta { ref text, .. } if text == "partial-mid") {
                break;
            }
        }

        // Downgrade `AskAndRemember -> Ask` (`allow_session_grants: true -> false`) MID-TURN.
        adapter
            .set_approval_policy(&session, ApprovalMode::Ask, false)
            .await
            .unwrap();

        // The aborted in-flight turn MUST emit `TurnFinished(Interrupted)` so the lane never stays
        // stuck in "working".
        let mut saw_interrupted = false;
        while let Some(ev) = tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
            .await
            .expect("timed out waiting for TurnFinished(Interrupted) on mid-turn policy swap")
        {
            if let AgentEvent::TurnFinished {
                turn_id, reason, ..
            } = ev
            {
                assert_eq!(reason, TurnFinishReason::Interrupted);
                assert_eq!(turn_id.as_deref(), Some("turn-mid-1"));
                saw_interrupted = true;
                break;
            }
        }
        assert!(
            saw_interrupted,
            "expected TurnFinished(Interrupted) when mid-turn policy swap replaces app-server"
        );

        // Subsequent turn MUST succeed cleanly on the replacement `app-server`.
        let mut t2 = TurnInput::text("turn-2");
        t2.turn_id = Some("turn-mid-2".to_owned());
        t2.turn_gen = Some(2);
        adapter.send_turn(&session, t2).await.unwrap();
        let mut reply = String::new();
        while let Some(ev) = tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
            .await
            .expect("timed out waiting for subsequent turn after mid-turn policy swap")
        {
            match ev {
                AgentEvent::TextDelta { text, .. } => reply.push_str(&text),
                AgentEvent::TurnFinished { reason, .. } => {
                    assert_eq!(reason, TurnFinishReason::Completed);
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(reply, "after-downgrade");
        let spawn_count = std::fs::read_to_string(&spawns_log)
            .unwrap()
            .lines()
            .count();
        assert_eq!(spawn_count, 2, "expected clean app-server replacement");
        adapter.stop(&mut session).await.unwrap();
    }

    /// B9: a compaction notification of the app-server belongs to the turn it names, so the lane can drop a replaced
    /// turn's late one; any other session state stays the session's (untagged).
    #[test]
    fn app_server_compaction_is_tagged_with_its_turns_generation() {
        let mut tracker = AppServerTurnTracker::default();
        tracker.record_turn_id("turn-old".to_owned(), Some(1));
        tracker.record_turn_id("turn-new".to_owned(), Some(2));
        let compacting = AgentEvent::SessionStateChanged {
            state: SessionLifecycleState::Running,
            detail: Some(crate::agent::turn_state::DETAIL_COMPACTING.to_owned()),
        };
        let compacted = AgentEvent::SessionStateChanged {
            state: SessionLifecycleState::Running,
            detail: Some(crate::agent::turn_state::DETAIL_COMPACTED.to_owned()),
        };
        assert_eq!(
            tracker.resolve_event(
                r#"{"method":"item/started","params":{"turnId":"turn-old","item":{"id":"c1","type":"contextCompaction"}}}"#,
                &compacting,
            ),
            Some(1)
        );
        assert_eq!(
            tracker.resolve_event(
                r#"{"method":"thread/compacted","params":{"threadId":"thr","turnId":"turn-new"}}"#,
                &compacted,
            ),
            Some(2)
        );
        // Turn A ends and turn B starts: A's late `thread/compacted` is still A's, never B's.
        let ended = AgentEvent::TurnFinished {
            turn_id: Some("turn-old".to_owned()),
            reason: TurnFinishReason::Completed,
            resume_handle: None,
        };
        assert_eq!(
            tracker.resolve_event(r#"{"method":"turn/completed"}"#, &ended),
            Some(1)
        );
        tracker.in_flight = Some(Some(2));
        assert_eq!(
            tracker.resolve_event(
                r#"{"method":"thread/compacted","params":{"threadId":"thr","turnId":"turn-old"}}"#,
                &compacted,
            ),
            Some(1),
            "a finished turn's late compaction keeps its generation"
        );
        let ready = AgentEvent::state(SessionLifecycleState::Ready);
        assert_eq!(
            tracker.resolve_event(
                r#"{"method":"thread/started","params":{"turnId":"turn-new"}}"#,
                &ready
            ),
            None
        );
    }

    #[cfg(unix)]
    fn write_multiplex_fake_codex(
        dir: &Path,
        spawns_log: &Path,
        rpc_log: &Path,
        env_log: &Path,
    ) -> PathBuf {
        let script = format!(
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.172.0"; exit 0; fi
echo $$ >> "{spawns}"
printf 'TAG=%s LEASE=%s\n' "${{MOMO_SESSION_TAG:-}}" "${{MOMO_SESSION_LEASE:-}}" >> "{env_log}"
thr_seq=0
turn_seq=0
while IFS= read -r line; do
  printf '%s %s\n' "$$" "$line" >> "{rpc_log}"
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"userAgent\":\"codex-mux-test\"}}}}"
      ;;
    *'"method":"thread/start"'*)
      thr_seq=$((thr_seq + 1))
      tid="thr-$thr_seq"
      echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"thread\":{{\"id\":\"$tid\"}},\"approvalPolicy\":\"untrusted\",\"approvalsReviewer\":\"user\",\"sandbox\":{{\"type\":\"workspaceWrite\",\"writableRoots\":[],\"networkAccess\":false,\"excludeTmpdirEnvVar\":true,\"excludeSlashTmp\":true}}}}}}"
      ;;
    *'"method":"thread/resume"'*)
      tid=$(printf '%s\n' "$line" | sed -n 's/.*"threadId":"\([^"]*\)".*/\1/p')
      echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"thread\":{{\"id\":\"$tid\"}},\"approvalPolicy\":\"untrusted\",\"approvalsReviewer\":\"user\",\"sandbox\":{{\"type\":\"workspaceWrite\",\"writableRoots\":[],\"networkAccess\":false,\"excludeTmpdirEnvVar\":true,\"excludeSlashTmp\":true}}}}}}"
      ;;
    *'"method":"turn/start"'*)
      tid=$(printf '%s\n' "$line" | sed -n 's/.*"threadId":"\([^"]*\)".*/\1/p')
      turn_seq=$((turn_seq + 1))
      turn_id="turn-$turn_seq"
      case "$line" in
        *'"crash-now"'*)
          echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"turn\":{{\"id\":\"$turn_id\"}}}}}}"
          echo "{{\"jsonrpc\":\"2.0\",\"method\":\"turn/started\",\"params\":{{\"threadId\":\"$tid\",\"turn\":{{\"id\":\"$turn_id\"}}}}}}"
          echo "simulated codex crash" >&2
          exit 1
          ;;
        *'"need-approval"'*)
          req_id=$((500 + turn_seq))
          echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"turn\":{{\"id\":\"$turn_id\"}}}}}}"
          echo "{{\"jsonrpc\":\"2.0\",\"method\":\"turn/started\",\"params\":{{\"threadId\":\"$tid\",\"turn\":{{\"id\":\"$turn_id\"}}}}}}"
          echo "{{\"jsonrpc\":\"2.0\",\"id\":$req_id,\"method\":\"item/commandExecution/requestApproval\",\"params\":{{\"threadId\":\"$tid\",\"turnId\":\"$turn_id\",\"itemId\":\"cmd-$turn_seq\",\"startedAtMs\":1,\"environmentId\":null,\"command\":\"echo hi\",\"cwd\":\"/repo\",\"reason\":\"test\",\"availableDecisions\":[\"accept\",\"decline\"]}}}}"
          ;;
        *)
          echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{\"turn\":{{\"id\":\"$turn_id\"}}}}}}"
          echo "{{\"jsonrpc\":\"2.0\",\"method\":\"turn/started\",\"params\":{{\"threadId\":\"$tid\",\"turn\":{{\"id\":\"$turn_id\"}}}}}}"
          echo "{{\"jsonrpc\":\"2.0\",\"method\":\"item/agentMessage/delta\",\"params\":{{\"threadId\":\"$tid\",\"turnId\":\"$turn_id\",\"delta\":\"reply:$tid\"}}}}"
          echo "{{\"jsonrpc\":\"2.0\",\"method\":\"turn/completed\",\"params\":{{\"threadId\":\"$tid\",\"turn\":{{\"id\":\"$turn_id\",\"status\":\"completed\"}}}}}}"
          ;;
      esac
      ;;
    *'"method":"turn/interrupt"'*)
      tid=$(printf '%s\n' "$line" | sed -n 's/.*"threadId":"\([^"]*\)".*/\1/p')
      turn_id=$(printf '%s\n' "$line" | sed -n 's/.*"turnId":"\([^"]*\)".*/\1/p')
      echo "{{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{{}}}}"
      echo "{{\"jsonrpc\":\"2.0\",\"method\":\"turn/completed\",\"params\":{{\"threadId\":\"$tid\",\"turn\":{{\"id\":\"$turn_id\",\"status\":\"interrupted\"}}}}}}"
      ;;
    *'"result":'*'"decision"'*)
      # Complete the approved/declined turn cleanly.
      echo "{{\"jsonrpc\":\"2.0\",\"method\":\"serverRequest/resolved\",\"params\":{{\"requestId\":$id}}}}"
      ;;
  esac
done"#,
            spawns = spawns_log.display(),
            rpc_log = rpc_log.display(),
            env_log = env_log.display(),
        );
        write_fake_cli(dir, "codex", &script)
    }

    #[cfg(unix)]
    async fn collect_codex_turn(
        events: &mut crate::agent::adapter::AgentEventStream,
    ) -> (String, TurnFinishReason) {
        let mut text = String::new();
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(ev) = events.recv().await {
                match ev {
                    AgentEvent::TextDelta { text: delta, .. } => text.push_str(&delta),
                    AgentEvent::TurnFinished { reason, .. } => return (text, reason),
                    _ => {}
                }
            }
            panic!("event stream ended before TurnFinished")
        })
        .await
        .expect("timed out waiting for Codex TurnFinished")
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_shared_server_isolates_distinct_sessions_and_never_mixes_mcp_leases() {
        let dir = tempfile::tempdir().unwrap();
        let spawns_log = dir.path().join("spawns.log");
        let rpc_log = dir.path().join("rpc.log");
        let env_log = dir.path().join("env.log");
        let bin = write_multiplex_fake_codex(dir.path(), &spawns_log, &rpc_log, &env_log);
        let adapter = CodexCliAdapter::with_binary(bin);

        // Two hosted sessions with distinct per-session leases/tags open concurrently.
        let mut spec_a = SessionSpec::new("tab-codex-a", dir.path());
        spec_a.hosted = true;
        spec_a.approval_mode = ApprovalMode::Ask;
        spec_a
            .env
            .insert("MOMO_CLI_COMMAND".into(), "/bin/momo".into());
        spec_a
            .env
            .insert(crate::agent::lease::ENV.into(), "lease-a".into());
        spec_a
            .env
            .insert(crate::procs::SESSION_TAG_ENV.into(), "tag-a".into());

        let mut spec_b = SessionSpec::new("tab-codex-b", dir.path());
        spec_b.hosted = true;
        spec_b.approval_mode = ApprovalMode::Ask;
        spec_b
            .env
            .insert("MOMO_CLI_COMMAND".into(), "/bin/momo".into());
        spec_b
            .env
            .insert(crate::agent::lease::ENV.into(), "lease-b".into());
        spec_b
            .env
            .insert(crate::procs::SESSION_TAG_ENV.into(), "tag-b".into());

        let spec_b_again = spec_b.clone();
        let (res_a, res_b) = tokio::join!(adapter.start(spec_a), adapter.start(spec_b));
        let mut sess_a = res_a.unwrap();
        let mut sess_b = res_b.unwrap();
        let mut events_a = sess_a.take_events().unwrap();
        let mut events_b = sess_b.take_events().unwrap();

        // #35: distinct sessions never share one `codex app-server`, so no MCP name space,
        // loaded thread, or `MOMO_SESSION_LEASE` can leak between them.
        let server_id_a = adapter.session_server_id(&sess_a).unwrap();
        let server_id_b = adapter.session_server_id(&sess_b).unwrap();
        assert_ne!(
            server_id_a, server_id_b,
            "distinct sessions must never share one codex app-server"
        );
        assert_ne!(sess_a.pid(), sess_b.pid());
        assert_eq!(adapter.shared_pool_stats(), (2, 0));
        // Each lane counts its own server under its tab in the resources view (`procs::live_cli`).
        let live = |lane: &str| crate::procs::live_cli::of_lane(lane);
        assert_eq!(live("tab-codex-a"), Vec::from_iter(sess_a.pid()));
        assert_eq!(live("tab-codex-b"), Vec::from_iter(sess_b.pid()));
        let spawned = || {
            std::fs::read_to_string(&spawns_log)
                .unwrap()
                .lines()
                .count()
        };
        assert_eq!(spawned(), 2);
        // Server OS env never inherits the lease (each thread carries its own); each per-session server carries its
        // own tab's tag, so the tab's close ends its tree.
        let env_lines = std::fs::read_to_string(&env_log).unwrap();
        let mut tags: Vec<&str> = env_lines.lines().collect();
        tags.sort_unstable();
        assert_eq!(
            tags,
            ["TAG=tag-a LEASE=", "TAG=tag-b LEASE="],
            "{env_lines}"
        );
        // Every process only ever sees ONE session's lease.
        let assert_one_lease_per_process = || {
            let rpcs = std::fs::read_to_string(&rpc_log).unwrap();
            let mut by_pid: HashMap<String, String> = HashMap::new();
            for line in rpcs.lines() {
                let (pid, frame) = line.split_once(' ').unwrap();
                let joined = by_pid.entry(pid.to_owned()).or_default();
                joined.push_str(frame);
                joined.push('\n');
            }
            for (pid, joined) in &by_pid {
                let leases: Vec<&str> = ["lease-a\"", "lease-b\"", "lease-b-2\""]
                    .into_iter()
                    .filter(|lease| joined.contains(lease))
                    .collect();
                assert!(
                    leases.len() <= 1,
                    "pid {pid} mixed leases {leases:?}: {joined}"
                );
            }
            rpcs
        };
        let rpcs = assert_one_lease_per_process();
        assert!(rpcs.contains(r#""MOMO_SESSION_LEASE":"lease-a""#), "{rpcs}");
        assert!(rpcs.contains(r#""MOMO_SESSION_LEASE":"lease-b""#), "{rpcs}");

        // Concurrent turns route strictly by threadId with zero cross-talk.
        send_text(&adapter, &sess_a, "hello-a").await;
        send_text(&adapter, &sess_b, "hello-b").await;
        let (reply_a, reason_a) = collect_codex_turn(&mut events_a).await;
        let (reply_b, reason_b) = collect_codex_turn(&mut events_b).await;
        assert_eq!(reason_a, TurnFinishReason::Completed);
        assert_eq!(reason_b, TurnFinishReason::Completed);
        assert!(reply_a.starts_with("reply:thr-"), "{reply_a}");
        assert!(reply_b.starts_with("reply:thr-"), "{reply_b}");

        // Interrupting & stopping Session A (even with an open approval card) MUST NOT disrupt Session B.
        send_text(&adapter, &sess_a, "need-approval").await;
        let _ = next_event(&mut events_a, |e| {
            matches!(e, AgentEvent::ApprovalRequested { .. })
        })
        .await;
        adapter.interrupt(&sess_a).await.unwrap();
        let (_, interrupted_reason) = collect_codex_turn(&mut events_a).await;
        assert_eq!(interrupted_reason, TurnFinishReason::Interrupted);
        adapter.stop(&mut sess_a).await.unwrap();
        assert!(live("tab-codex-a").is_empty());
        assert_eq!(live("tab-codex-b"), Vec::from_iter(sess_b.pid()));

        // Session B still runs cleanly on its own untouched server without respawning.
        send_text(&adapter, &sess_b, "still-alive").await;
        let (reply_b2, reason_b2) = collect_codex_turn(&mut events_b).await;
        assert_eq!(reason_b2, TurnFinishReason::Completed);
        assert_eq!(reply_b2, reply_b);
        assert_eq!(adapter.session_server_id(&sess_b), Some(server_id_b));
        assert_eq!(spawned(), 2);

        // Hibernate Session B and resume with the same lease on its still-warm server.
        let handle_b = adapter.hibernate(&mut sess_b).await.unwrap();
        let mut resumed_b = adapter
            .resume(handle_b.clone(), spec_b_again.clone())
            .await
            .unwrap();
        let mut events_b_resumed = resumed_b.take_events().unwrap();
        assert_eq!(adapter.session_server_id(&resumed_b), Some(server_id_b));
        send_text(&adapter, &resumed_b, "after-resume").await;
        let (reply_b3, reason_b3) = collect_codex_turn(&mut events_b_resumed).await;
        assert_eq!(reason_b3, TurnFinishReason::Completed);
        assert_eq!(reply_b3, reply_b);
        assert_eq!(spawned(), 2);

        // A restart rotates the lease; never reattach to a server that may still hold the thread
        // loaded with the revoked proof.
        let handle_b = adapter.hibernate(&mut resumed_b).await.unwrap();
        let mut spec_b_rotated = spec_b_again;
        spec_b_rotated
            .env
            .insert(crate::agent::lease::ENV.into(), "lease-b-2".into());
        let mut rotated_b = adapter.resume(handle_b, spec_b_rotated).await.unwrap();
        let mut events_b_rotated = rotated_b.take_events().unwrap();
        assert_ne!(adapter.session_server_id(&rotated_b), Some(server_id_b));
        send_text(&adapter, &rotated_b, "after-rotate").await;
        let (_, reason_b4) = collect_codex_turn(&mut events_b_rotated).await;
        assert_eq!(reason_b4, TurnFinishReason::Completed);
        assert_eq!(spawned(), 3);
        assert_one_lease_per_process();
        adapter.stop(&mut rotated_b).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_shared_server_idle_auto_shutdown_after_last_lease_released() {
        let dir = tempfile::tempdir().unwrap();
        let spawns_log = dir.path().join("spawns.log");
        let rpc_log = dir.path().join("rpc.log");
        let env_log = dir.path().join("env.log");
        let bin = write_multiplex_fake_codex(dir.path(), &spawns_log, &rpc_log, &env_log);
        let adapter =
            CodexCliAdapter::with_binary(bin).with_idle_timeout(Duration::from_millis(80));

        let mut s1 = adapter
            .start(SessionSpec::new("tab-idle-1", dir.path()))
            .await
            .unwrap();
        let mut s2 = adapter
            .start(SessionSpec::new("tab-idle-2", dir.path()))
            .await
            .unwrap();
        assert_ne!(
            adapter.session_server_id(&s1),
            adapter.session_server_id(&s2)
        );
        assert_eq!(adapter.shared_pool_stats(), (2, 0));

        // Releasing s1's lease idles only its own server; s2's stays alive.
        adapter.stop(&mut s1).await.unwrap();
        assert!(
            pool_reaches(|| adapter.shared_pool_stats(), (1, 0)).await,
            "idle codex server of s1 did not auto-shutdown: {:?}",
            adapter.shared_pool_stats()
        );

        // Releasing the last lease arms idle auto-shutdown.
        adapter.stop(&mut s2).await.unwrap();
        assert!(
            pool_reaches(|| adapter.shared_pool_stats(), (0, 0)).await,
            "idle shared codex server did not auto-shutdown: {:?}",
            adapter.shared_pool_stats()
        );

        // Next session spawns a fresh server.
        let mut s3 = adapter
            .start(SessionSpec::new("tab-idle-3", dir.path()))
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&spawns_log)
                .unwrap()
                .lines()
                .count(),
            3
        );
        adapter.stop(&mut s3).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_shared_server_drains_on_revision_change_without_cutting_active_session() {
        let dir = tempfile::tempdir().unwrap();
        let spawns_log = dir.path().join("spawns.log");
        let rpc_log = dir.path().join("rpc.log");
        let env_log = dir.path().join("env.log");
        let bin = write_multiplex_fake_codex(dir.path(), &spawns_log, &rpc_log, &env_log);
        // Long idle timeout (60 s default) proves a draining server exits immediately on last lease
        // release instead of waiting for idle timeout.
        let adapter = CodexCliAdapter::with_binary(bin);

        let (mut s1, mut ev1) =
            start_session(&adapter, SessionSpec::new("tab-drain-1", dir.path())).await;
        let id1 = adapter.session_server_id(&s1).unwrap();

        // Revision change marks Server 1 draining without disrupting Session 1.
        adapter.bump_revision();
        assert_eq!(adapter.shared_pool_stats(), (0, 1));

        // New Session 2 gets a brand-new Server 2 while Session 1 still finishes turns on Server 1.
        let (mut s2, mut ev2) =
            start_session(&adapter, SessionSpec::new("tab-drain-2", dir.path())).await;
        let id2 = adapter.session_server_id(&s2).unwrap();
        assert_ne!(id1, id2);
        assert_eq!(adapter.shared_pool_stats(), (1, 1));

        send_text(&adapter, &s1, "on-draining").await;
        let (_, reason1) = collect_codex_turn(&mut ev1).await;
        assert_eq!(reason1, TurnFinishReason::Completed);

        send_text(&adapter, &s2, "on-fresh").await;
        let (_, reason2) = collect_codex_turn(&mut ev2).await;
        assert_eq!(reason2, TurnFinishReason::Completed);

        // Once Session 1 releases the last lease on draining Server 1, Server 1 exits immediately.
        adapter.stop(&mut s1).await.unwrap();
        assert!(
            pool_reaches(|| adapter.shared_pool_stats(), (1, 0)).await,
            "draining server did not shut down after last lease release: {:?}",
            adapter.shared_pool_stats()
        );
        assert_eq!(
            std::fs::read_to_string(&spawns_log)
                .unwrap()
                .lines()
                .count(),
            2
        );
        adapter.stop(&mut s2).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_shared_server_crash_recovery_evicts_dead_server_and_resumes_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let spawns_log = dir.path().join("spawns.log");
        let rpc_log = dir.path().join("rpc.log");
        let env_log = dir.path().join("env.log");
        let bin = write_multiplex_fake_codex(dir.path(), &spawns_log, &rpc_log, &env_log);
        let adapter = CodexCliAdapter::with_binary(bin);

        let (mut s1, mut ev1) =
            start_session(&adapter, SessionSpec::new("tab-crash-1", dir.path())).await;
        let mut s2 = adapter
            .start(SessionSpec::new("tab-crash-2", dir.path()))
            .await
            .unwrap();
        let id1 = adapter.session_server_id(&s1).unwrap();
        let id_s2 = adapter.session_server_id(&s2);
        assert_ne!(id_s2, Some(id1));

        // First normal turn records a resumable thread_id (`thr-1`).
        send_text(&adapter, &s1, "warmup").await;
        let (reply1, reason1) = collect_codex_turn(&mut ev1).await;
        assert_eq!(reason1, TurnFinishReason::Completed);
        let thread_id = reply1.strip_prefix("reply:").unwrap().to_owned();

        // Trigger a crash of the shared server process mid-turn.
        send_text(&adapter, &s1, "crash-now").await;
        let (_, crash_reason) = collect_codex_turn(&mut ev1).await;
        assert_eq!(crash_reason, TurnFinishReason::Error);

        // Only s1's crashed server is evicted; s2's own server is untouched.
        assert!(
            pool_reaches(|| adapter.shared_pool_stats(), (1, 0)).await,
            "crashed server was not evicted: {:?}",
            adapter.shared_pool_stats()
        );
        assert_eq!(adapter.session_server_id(&s2), id_s2);

        // Next turn on Session 1 transparently spawns a fresh shared server and sends thread/resume!
        send_text(&adapter, &s1, "recover").await;
        let (reply_recovered, reason_recovered) = collect_codex_turn(&mut ev1).await;
        assert_eq!(reason_recovered, TurnFinishReason::Completed);
        assert_eq!(reply_recovered, format!("reply:{thread_id}"));
        let id_recovered = adapter.session_server_id(&s1).unwrap();
        assert_ne!(id_recovered, id1);
        assert_eq!(
            std::fs::read_to_string(&spawns_log)
                .unwrap()
                .lines()
                .count(),
            3
        );
        let rpcs = std::fs::read_to_string(&rpc_log).unwrap();
        assert!(
            rpcs.contains(r#""method":"thread/resume""#)
                && rpcs.contains(&format!(r#""threadId":"{thread_id}""#)),
            "crash recovery must resume the prior thread: {rpcs}"
        );
        adapter.stop(&mut s1).await.unwrap();
        adapter.stop(&mut s2).await.unwrap();
    }

    /// #186: a sign-in made while a Codex chat is open reaches its `app-server` thread at the next turn, with no
    /// restart. A loaded thread keeps the `mcp_servers` it was opened with, so the turn after the person's servers
    /// changed (Mobbin's expired token replaced by a fresh one) drains the server and resumes the same thread on a
    /// fresh one with the server; a turn with nothing changed stays where it is.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_sign_in_while_the_chat_is_open_reaches_the_codex_thread_at_its_next_turn() {
        use crate::agent::user_mcp::tests::{MOBBIN, agent_dir, hosted_spec};
        let agent = agent_dir(
            &json!({"mcpServers": {"mobbin": {"type": "http", "url": MOBBIN}}}),
            &[(
                &format!("mcp_oauth:profile:default:{MOBBIN}"),
                json!({"access": "expired-token", "refresh": "r", "expires": 1_000}),
                None,
            )],
        );
        let dir = tempfile::tempdir().unwrap();
        let spawns_log = dir.path().join("spawns.log");
        let rpc_log = dir.path().join("rpc.log");
        let env_log = dir.path().join("env.log");
        let bin = write_multiplex_fake_codex(dir.path(), &spawns_log, &rpc_log, &env_log);
        let adapter = CodexCliAdapter::with_binary(bin);
        let mut spec = hosted_spec(agent.path());
        spec.session_id = "tab-codex-mcp".to_owned();
        spec.cwd = dir.path().to_path_buf();
        let (mut session, mut events) = start_session(&adapter, spec).await;
        let opens = || -> Vec<(String, Value)> {
            std::fs::read_to_string(&rpc_log)
                .unwrap()
                .lines()
                .filter_map(|line| {
                    let (pid, frame) = line.split_once(' ')?;
                    let frame: Value = serde_json::from_str(frame).ok()?;
                    matches!(
                        frame["method"].as_str(),
                        Some("thread/start" | "thread/resume")
                    )
                    .then(|| (pid.to_owned(), frame))
                })
                .collect()
        };
        let spawns = || {
            std::fs::read_to_string(&spawns_log)
                .unwrap()
                .lines()
                .count()
        };

        send_text(&adapter, &session, "before the sign-in").await;
        let (reply, reason) = collect_codex_turn(&mut events).await;
        assert_eq!(reason, TurnFinishReason::Completed);
        assert_eq!(reply, "reply:thr-1");
        let first = opens();
        assert_eq!(first.len(), 1, "{first:?}");
        assert!(
            first[0].1["params"]["config"]["mcp_servers"]
                .get("mobbin")
                .is_none(),
            "an expired sign-in is not handed over: {first:?}"
        );
        assert_eq!(spawns(), 1);

        std::fs::write(
            agent.path().join("mcp-auth.json"),
            json!({(MOBBIN):{"access":"fresh-token","expires":4_000_000_000_000_i64}}).to_string(),
        )
        .unwrap();

        send_text(&adapter, &session, "after the sign-in").await;
        let (reply, reason) = collect_codex_turn(&mut events).await;
        assert_eq!(reason, TurnFinishReason::Completed);
        assert_eq!(reply, "reply:thr-1", "the same thread goes on");
        assert_eq!(spawns(), 2, "a fresh app-server holds the new servers");
        let second = opens();
        assert_eq!(second.len(), 2, "{second:?}");
        assert_eq!(second[1].1["method"], "thread/resume");
        assert_eq!(second[1].1["params"]["threadId"], "thr-1");
        assert_ne!(second[1].0, first[0].0);
        assert_eq!(
            second[1].1["params"]["config"]["mcp_servers"]["mobbin"],
            json!({"url": MOBBIN, "http_headers": {"Authorization": "Bearer fresh-token"}, "startup_readiness":"catalog"})
        );

        send_text(&adapter, &session, "again").await;
        let (_, reason) = collect_codex_turn(&mut events).await;
        assert_eq!(reason, TurnFinishReason::Completed);
        assert_eq!(spawns(), 2);
        assert_eq!(opens().len(), 2);
        adapter.stop(&mut session).await.unwrap();
    }

    /// Cross-platform (including Windows CI) verification of `CodexSharedServerPool` per-session
    /// isolation, isolated stop, draining on revision bump, and idle auto-shutdown.
    #[tokio::test]
    async fn codex_shared_server_loopback_multiplex_drain_and_idle_shutdown() {
        let spawns = Arc::new(AtomicU64::new(0));
        let spawns_cb = Arc::clone(&spawns);
        let adapter = CodexCliAdapter::with_binary("/nonexistent/momo-test/codex")
            .with_idle_timeout(Duration::from_millis(80))
            .with_loopback_app_server(move || {
                spawns_cb.fetch_add(1, Ordering::SeqCst);
                let (client, server) = tokio::io::duplex(64 * 1024);
                tokio::spawn(async move {
                    let (reader, mut writer) = tokio::io::split(server);
                    let mut lines = BufReader::new(reader).lines();
                    let mut thr_seq = 0u64;
                    let mut turn_seq = 0u64;
                    let mut out = Vec::new();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                            continue;
                        };
                        let id = msg["id"].clone();
                        let params = &msg["params"];
                        match msg["method"].as_str() {
                            Some("initialize") => {
                                out.push(json!({ "id": id, "result": { "userAgent": "loopback-mux" } }));
                            }
                            Some("thread/start") => {
                                thr_seq += 1;
                                let tid = format!("loop-thr-{thr_seq}");
                                out.push(json!({ "id": id, "result": {
                                    "thread": { "id": tid },
                                    "approvalPolicy": params["approvalPolicy"],
                                    "approvalsReviewer": params["approvalsReviewer"],
                                    "sandbox": {
                                        "type": "workspaceWrite",
                                        "writableRoots": [],
                                        "networkAccess": false,
                                        "excludeTmpdirEnvVar": true,
                                        "excludeSlashTmp": true,
                                    }
                                }}));
                            }
                            Some("turn/start") => {
                                turn_seq += 1;
                                let tid = params["threadId"].as_str().unwrap_or_default().to_owned();
                                let turn = format!("lt-{turn_seq}");
                                out.push(json!({ "id": id, "result": { "turn": { "id": turn } } }));
                                out.push(json!({ "method": "turn/started", "params": { "threadId": tid, "turn": { "id": turn } } }));
                                out.push(json!({ "method": "item/agentMessage/delta", "params": { "threadId": tid, "turnId": turn, "delta": format!("ok:{tid}") } }));
                                out.push(json!({ "method": "turn/completed", "params": { "threadId": tid, "turn": { "id": turn, "status": "completed" } } }));
                            }
                            _ => {}
                        }
                        if !continue_write(&mut writer, &mut out).await {
                            return;
                        }
                    }
                });
                client
            });

        let (r1, r2) = tokio::join!(
            adapter.start(SessionSpec::new("loop-a", "/repo")),
            adapter.start(SessionSpec::new("loop-b", "/repo")),
        );
        let mut s1 = r1.unwrap();
        let mut s2 = r2.unwrap();
        let mut ev1 = s1.take_events().unwrap();
        let mut ev2 = s2.take_events().unwrap();
        assert_eq!(spawns.load(Ordering::SeqCst), 2);
        assert_ne!(
            adapter.session_server_id(&s1),
            adapter.session_server_id(&s2)
        );
        // Consecutive turns of one session reuse its server.
        let s2_server = adapter.session_server_id(&s2);

        send_text(&adapter, &s1, "m1").await;
        send_text(&adapter, &s2, "m2").await;
        let e1 = next_event(&mut ev1, |e| matches!(e, AgentEvent::TextDelta { .. })).await;
        let e2 = next_event(&mut ev2, |e| matches!(e, AgentEvent::TextDelta { .. })).await;
        // Each session runs on its own server, so each sees exactly its own server's first thread.
        assert!(format!("{e1:?}").contains("ok:loop-thr-1"), "{e1:?}");
        assert!(format!("{e2:?}").contains("ok:loop-thr-1"), "{e2:?}");
        let _ = next_event(&mut ev1, |e| matches!(e, AgentEvent::TurnFinished { .. })).await;
        let _ = next_event(&mut ev2, |e| matches!(e, AgentEvent::TurnFinished { .. })).await;

        // Stopping s1 idles out only its own server; s2 is untouched on its server.
        adapter.stop(&mut s1).await.unwrap();
        send_text(&adapter, &s2, "m3").await;
        let _ = next_event(&mut ev2, |e| matches!(e, AgentEvent::TurnFinished { .. })).await;
        assert_eq!(spawns.load(Ordering::SeqCst), 2);
        assert_eq!(adapter.session_server_id(&s2), s2_server);
        assert!(pool_reaches(|| adapter.shared_pool_stats(), (1, 0)).await);

        // Drain via revision bump, then stop s2 -> draining server closes immediately.
        adapter.bump_revision();
        assert_eq!(adapter.shared_pool_stats(), (0, 1));
        adapter.stop(&mut s2).await.unwrap();
        assert!(pool_reaches(|| adapter.shared_pool_stats(), (0, 0)).await);
    }
}
