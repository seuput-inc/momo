//! Normalized domain types for the agent-neutral Rust runtime.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::speed::SpeedMode;

/// The CLI locators.
pub fn control_env(source: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    ["MOMO_CLI_COMMAND", "MOMO_CONTROL_DIR", "MOMO_SOCKET"]
        .iter()
        .filter_map(|&key| source.get(key).map(|value| (key.to_owned(), value.clone())))
        .collect()
}

#[cfg(test)]
#[test]
fn control_env_only_includes_cli_locators_without_the_lane_credential() {
    let env = BTreeMap::from([
        ("MOMO_CLI_COMMAND".into(), "momo.exe".into()),
        ("MOMO_CONTROL_DIR".into(), "dir".into()),
        ("MOMO_HUB_TOKEN".into(), "fixture".into()),
        (crate::agent::lease::ENV.into(), "session".into()),
    ]);
    let kept = control_env(&env);
    assert_eq!(kept.len(), 2);
    assert!(!kept.contains_key(crate::agent::lease::ENV));
    assert!(!kept.contains_key("MOMO_HUB_TOKEN"));
}

#[cfg(test)]
#[test]
fn control_env_never_turns_control_off_for_a_hosted_session() {
    // What main hands every lane now, a paired computer's or the phone page's too, plus a marker an older Momo set.
    let env = BTreeMap::from([
        ("MOMO_CLI_COMMAND".into(), "/app/momo".into()),
        ("MOMO_CONTROL_DIR".into(), "/app/control".into()),
        ("MOMO_SOCKET".into(), "/app/control/control.sock".into()),
        ("MOMO_CONTROL_OFF".into(), "1".into()),
    ]);
    let kept = control_env(&env);
    assert_eq!(
        kept.keys().map(String::as_str).collect::<Vec<_>>(),
        ["MOMO_CLI_COMMAND", "MOMO_CONTROL_DIR", "MOMO_SOCKET"]
    );
}

/// Top-level execution backend family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    ProviderCli,
    Omp,
    DirectApi,
}

impl fmt::Display for BackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProviderCli => f.write_str("provider_cli"),
            Self::Omp => f.write_str("omp"),
            Self::DirectApi => f.write_str("direct_api"),
        }
    }
}

/// Supported external provider CLIs under [`BackendKind::ProviderCli`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderCliKind {
    ClaudeCode,
    Codex,
    Antigravity,
    GenericPty,
}

impl fmt::Display for ProviderCliKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClaudeCode => f.write_str("claude_code"),
            Self::Codex => f.write_str("codex"),
            Self::Antigravity => f.write_str("antigravity"),
            Self::GenericPty => f.write_str("generic_pty"),
        }
    }
}

/// Supported HTTP API providers under [`BackendKind::DirectApi`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectApiProvider {
    Anthropic,
    OpenAi,
    Google,
    OpenRouter,
    OpenAiCompatible,
}

impl fmt::Display for DirectApiProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Anthropic => f.write_str("anthropic"),
            Self::OpenAi => f.write_str("openai"),
            Self::Google => f.write_str("google"),
            Self::OpenRouter => f.write_str("openrouter"),
            Self::OpenAiCompatible => f.write_str("openai_compatible"),
        }
    }
}

/// Exact concrete backend identifier combining [`BackendKind`] with its provider discriminator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "provider", rename_all = "snake_case")]
pub enum BackendId {
    ProviderCli(ProviderCliKind),
    Omp,
    DirectApi(DirectApiProvider),
}

impl BackendId {
    pub fn uses_session_cli(self) -> bool {
        matches!(
            self,
            Self::DirectApi(_)
                | Self::ProviderCli(
                    ProviderCliKind::ClaudeCode
                        | ProviderCliKind::Codex
                        | ProviderCliKind::Antigravity
                )
        )
    }

    /// The capability profile of this backend (what its adapter advertises), without building an adapter: what the
    /// pool reads to tell whether a tab of it may sleep (`idle_hibernation`).
    pub const fn capabilities(self) -> AgentCapabilities {
        match self {
            Self::ProviderCli(cli) => AgentCapabilities::provider_cli(cli),
            Self::Omp => AgentCapabilities::omp(),
            Self::DirectApi(_) => AgentCapabilities::direct_api(),
        }
    }

    /// Whether this backend provides `capability` ([`HarnessCapability`]): what Momo's host can hold it to, not only
    /// what its CLI or API offers.
    pub const fn supports(self, capability: HarnessCapability) -> bool {
        let caps = self.capabilities();
        match capability {
            // Managed work belongs to the host. Raw generic PTYs have no session tool transport.
            HarnessCapability::ManagedItems => {
                !matches!(self, Self::ProviderCli(ProviderCliKind::GenericPty))
            }
            HarnessCapability::Steer => caps.mid_turn_steer,
            HarnessCapability::InteractiveApproval => caps.tool_approvals,
            // omp's bridge builds the bot section into every turn's prompt and a direct API sends `system` with
            // every request; Claude Code and Codex CLI keep a conversation's first instructions, so changed ones ride
            // the next turn's message (`sidecar/bot_rules.rs`). Antigravity resumes with changed ACP metadata.
            HarnessCapability::LiveInstructionUpdate => {
                !matches!(self, Self::ProviderCli(ProviderCliKind::GenericPty))
            }
            // A whole memory upkeep: the scope and its wake-up taken in one step (omp's bridge, `turn-scope.ts`; another
            // backend's lane, `sidecar/agent_lane/turn_scope.rs`), held at the backend's tool boundary
            // (`holds_turn_scope`), and the bot's `momo_bot memory_tidy` through the core's control boundary.
            HarnessCapability::MemoryUpkeep => self.holds_turn_scope(),
            HarnessCapability::PtyWorker => {
                matches!(self, Self::ProviderCli(ProviderCliKind::GenericPty))
            }
        }
    }

    /// Whether a turn of this backend can be held to a host-issued [`TurnPermissionScope`] at its tool boundary: omp's
    /// bridge guard, a direct API's own tool loop, Claude Code's per-turn invocation (`--permission-mode default` with
    /// every writing or running tool refused and no MCP server but Momo's), Codex's per-turn `codex exec` (read-only
    /// sandbox, the account's MCP servers off; its `app-server` transport, Ask, refuses it in the lane). Antigravity
    /// keeps one ACP session's policy and a generic PTY has no tool boundary.
    pub const fn holds_turn_scope(self) -> bool {
        matches!(
            self,
            Self::Omp
                | Self::DirectApi(_)
                | Self::ProviderCli(ProviderCliKind::ClaudeCode | ProviderCliKind::Codex)
        )
    }

    /// Returns the coarse backend family.
    pub const fn kind(self) -> BackendKind {
        match self {
            Self::ProviderCli(_) => BackendKind::ProviderCli,
            Self::Omp => BackendKind::Omp,
            Self::DirectApi(_) => BackendKind::DirectApi,
        }
    }

    /// Canonical lowercase identifier suitable for logs, persistence keys, and diagnostics.
    pub const fn canonical_name(self) -> &'static str {
        match self {
            Self::ProviderCli(ProviderCliKind::ClaudeCode) => "claude_code",
            Self::ProviderCli(ProviderCliKind::Codex) => "codex",
            Self::ProviderCli(ProviderCliKind::Antigravity) => "antigravity",
            Self::ProviderCli(ProviderCliKind::GenericPty) => "generic_pty",
            Self::Omp => "omp",
            Self::DirectApi(DirectApiProvider::Anthropic) => "anthropic",
            Self::DirectApi(DirectApiProvider::OpenAi) => "openai",
            Self::DirectApi(DirectApiProvider::Google) => "google",
            Self::DirectApi(DirectApiProvider::OpenRouter) => "openrouter",
            Self::DirectApi(DirectApiProvider::OpenAiCompatible) => "openai_compatible",
        }
    }
}

impl fmt::Display for BackendId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.canonical_name())
    }
}

/// Explicit feature surface advertised by an [`crate::agent::AgentAdapter`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCapabilities {
    pub streaming_text: bool,
    pub streaming_thinking: bool,
    pub structured_tool_calls: bool,
    pub tool_approvals: bool,
    pub mid_turn_steer: bool,
    pub interrupt: bool,
    pub resume: bool,
    pub idle_hibernation: bool,
    pub mcp_bridge: bool,
    pub built_in_tool_loop: bool,
    pub requires_external_cli: bool,
}

impl AgentCapabilities {
    /// Baseline capabilities for each Provider CLI backend.
    pub const fn provider_cli(cli: ProviderCliKind) -> Self {
        match cli {
            ProviderCliKind::ClaudeCode | ProviderCliKind::Codex | ProviderCliKind::Antigravity => {
                Self {
                    streaming_text: true,
                    streaming_thinking: true,
                    structured_tool_calls: true,
                    tool_approvals: true,
                    mid_turn_steer: !matches!(cli, ProviderCliKind::Antigravity),
                    interrupt: true,
                    resume: true,
                    idle_hibernation: true,
                    mcp_bridge: true,
                    built_in_tool_loop: false,
                    requires_external_cli: true,
                }
            }
            ProviderCliKind::GenericPty => Self {
                streaming_text: true,
                streaming_thinking: false,
                structured_tool_calls: false,
                tool_approvals: false,
                mid_turn_steer: false,
                interrupt: true,
                resume: false,
                idle_hibernation: false,
                mcp_bridge: false,
                built_in_tool_loop: false,
                requires_external_cli: true,
            },
        }
    }

    /// Baseline capabilities for the stock `omp` adapter (`omp --mode rpc-ui` + `gui-bridge`).
    pub const fn omp() -> Self {
        Self {
            streaming_text: true,
            streaming_thinking: true,
            structured_tool_calls: true,
            tool_approvals: true,
            mid_turn_steer: true,
            interrupt: true,
            resume: true,
            idle_hibernation: true,
            mcp_bridge: true,
            built_in_tool_loop: false,
            requires_external_cli: true,
        }
    }

    /// Baseline capabilities for the native Rust Direct LLM API backend.
    pub const fn direct_api() -> Self {
        Self {
            streaming_text: true,
            streaming_thinking: true,
            structured_tool_calls: true,
            tool_approvals: true,
            mid_turn_steer: true,
            interrupt: true,
            resume: true,
            idle_hibernation: true,
            mcp_bridge: true,
            built_in_tool_loop: true,
            requires_external_cli: false,
        }
    }

    /// Returns `true` when every flag requested in `required` is satisfied.
    pub fn satisfies(&self, required: &CapabilityRequirements) -> bool {
        self.missing_for(required).is_empty()
    }

    /// Names every capability requested in `required` that this backend does not provide.
    pub fn missing_for(&self, required: &CapabilityRequirements) -> Vec<&'static str> {
        let checks = [
            (
                required.streaming_text,
                self.streaming_text,
                "streaming_text",
            ),
            (
                required.streaming_thinking,
                self.streaming_thinking,
                "streaming_thinking",
            ),
            (
                required.structured_tool_calls,
                self.structured_tool_calls,
                "structured_tool_calls",
            ),
            (
                required.tool_approvals,
                self.tool_approvals,
                "tool_approvals",
            ),
            (
                required.mid_turn_steer,
                self.mid_turn_steer,
                "mid_turn_steer",
            ),
            (required.interrupt, self.interrupt, "interrupt"),
            (required.resume, self.resume, "resume"),
            (
                required.idle_hibernation,
                self.idle_hibernation,
                "idle_hibernation",
            ),
            (required.mcp_bridge, self.mcp_bridge, "mcp_bridge"),
            (
                required.no_external_cli,
                !self.requires_external_cli,
                "no_external_cli",
            ),
        ];
        checks
            .into_iter()
            .filter_map(|(need, have, name)| (need && !have).then_some(name))
            .collect()
    }
}

/// Capabilities a caller requires when resolving a backend from [`crate::agent::AdapterRegistry`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CapabilityRequirements {
    pub streaming_text: bool,
    pub streaming_thinking: bool,
    pub structured_tool_calls: bool,
    pub tool_approvals: bool,
    pub mid_turn_steer: bool,
    pub interrupt: bool,
    pub resume: bool,
    pub idle_hibernation: bool,
    pub mcp_bridge: bool,
    pub no_external_cli: bool,
}

impl CapabilityRequirements {
    pub const fn with_streaming_text(mut self) -> Self {
        self.streaming_text = true;
        self
    }

    pub const fn with_streaming_thinking(mut self) -> Self {
        self.streaming_thinking = true;
        self
    }

    pub const fn with_structured_tool_calls(mut self) -> Self {
        self.structured_tool_calls = true;
        self
    }

    pub const fn with_tool_approvals(mut self) -> Self {
        self.tool_approvals = true;
        self
    }

    pub const fn with_mid_turn_steer(mut self) -> Self {
        self.mid_turn_steer = true;
        self
    }

    pub const fn with_interrupt(mut self) -> Self {
        self.interrupt = true;
        self
    }

    pub const fn with_resume(mut self) -> Self {
        self.resume = true;
        self
    }

    pub const fn with_idle_hibernation(mut self) -> Self {
        self.idle_hibernation = true;
        self
    }

    pub const fn with_mcp_bridge(mut self) -> Self {
        self.mcp_bridge = true;
        self
    }

    pub const fn with_no_external_cli(mut self) -> Self {
        self.no_external_cli = true;
        self
    }
}

/// Session-level approval policy applied consistently across backends. What each mode allows on
/// Codex CLI: `codex_exec_policy_args` / `codex_thread_policy` in `backends/codex_cli.rs`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    /// Work inside the workspace runs; anything beyond it waits for the person's answer.
    #[default]
    Ask,
    /// Commands and edits run inside the workspace without asking; anything that would leave it
    /// is refused, never escalated or decided by a model.
    AutoApprove,
    /// Reads only: writes, commands that write and escalations are refused.
    ReadOnly,
    /// No sandbox: tools run without asking. In a Codex tab the commands Codex itself never runs
    /// unapproved (a forced delete) still wait for an answer.
    FullAccess,
}

impl ApprovalMode {
    /// Strictness rank (`FullAccess < AutoApprove < Ask < ReadOnly`).
    pub const fn strictness(self) -> u8 {
        match self {
            Self::FullAccess => 0,
            Self::AutoApprove => 1,
            Self::Ask => 2,
            Self::ReadOnly => 3,
        }
    }

    /// Returns `true` when transitioning from `(prev_mode, prev_allow_session)` to
    /// `(next_mode, next_allow_session)` narrows permissions or disables session grants.
    pub const fn is_downgrade(
        prev_mode: Self,
        prev_allow_session: bool,
        next_mode: Self,
        next_allow_session: bool,
    ) -> bool {
        next_mode.strictness() > prev_mode.strictness()
            || (next_mode.strictness() == prev_mode.strictness()
                && prev_allow_session
                && !next_allow_session)
    }

    /// Maps one of Momo/stock's 4 UI `tools.approvalMode` values (`yolo`, `write`,
    /// `always-ask-cached`, `always-ask`) onto [`ApprovalMode`].
    ///
    /// Rejects non-stock values such as `read-only` so shared `config.yml` and the Run Settings UI
    /// stay 100% aligned with `src/shared/tool-approval.ts`.
    pub fn from_setting_value(value: &str) -> Option<Self> {
        match value.trim() {
            "yolo" => Some(Self::FullAccess),
            "write" => Some(Self::AutoApprove),
            "always-ask" | "always-ask-cached" => Some(Self::Ask),
            _ => None,
        }
    }

    /// Maps either a stock `tools.approvalMode` setting string or an internal serialized
    /// [`ApprovalMode`] variant (including `read_only` / `read-only` for headless/bot tabs)
    /// when opening a lane.
    pub fn from_open_param(value: &str) -> Option<Self> {
        Self::from_setting_value(value).or_else(|| match value.trim() {
            "full_access" => Some(Self::FullAccess),
            "auto_approve" => Some(Self::AutoApprove),
            "ask" => Some(Self::Ask),
            "read-only" | "read_only" => Some(Self::ReadOnly),
            _ => None,
        })
    }

    /// Canonical setting string for this mode when no explicit raw setting (`"always-ask"` vs
    /// `"always-ask-cached"`) was stored alongside it. Explicit/programmatic [`Self::ReadOnly`]
    /// sessions report `"read-only"` from `get_settings` (never falsely reporting `"always-ask"`),
    /// while `normalize_setting_value` keeps shared `config.yml` writes limited to the 4 stock values.
    pub const fn default_setting_value(self) -> &'static str {
        match self {
            Self::FullAccess => "yolo",
            Self::AutoApprove => "write",
            Self::Ask => "always-ask-cached",
            Self::ReadOnly => "read-only",
        }
    }

    /// Normalizes a stock `tools.approvalMode` setting string to its canonical form when recognized.
    /// Accepts only the 4 stock values shared with OMP and `src/shared/tool-approval.ts`.
    pub fn normalize_setting_value(value: &str) -> Option<&'static str> {
        match value.trim() {
            "yolo" => Some("yolo"),
            "write" => Some("write"),
            "always-ask" => Some("always-ask"),
            "always-ask-cached" => Some("always-ask-cached"),
            _ => None,
        }
    }
}

/// Endpoint configuration used when launching a [`BackendKind::DirectApi`] session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectApiConfig {
    pub provider: DirectApiProvider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tool_rounds: Option<u32>,
}

/// Opaque backend-native handle persisted across restarts and idle hibernation.
///
/// Examples:
/// - Claude Code: `session_id` UUID passed to `--resume`
/// - Codex CLI: `thread_id` passed to `thread/resume` or `codex exec resume`
/// - OMP: session JSONL path (plus optional leaf entry ID cursor)
/// - Direct API: local journal identifier (plus optional message index cursor)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeHandle {
    pub backend: BackendId,
    pub native_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_cursor: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, String>,
}

impl ResumeHandle {
    pub const WORKER_KEY: &'static str = "worker";
    /// The conversations this one continues, oldest first and space-separated: the provider could not go on with them,
    /// so the backend opened a new one that got the earlier messages as text (Antigravity's request media limit). The
    /// chat moves here from whichever of them it still names, as a pending id's does once the provider names it. An id
    /// stays on until a turn nobody replaced has reported it, so a lane that dropped a replaced turn's handle still
    /// finds the conversation it holds.
    pub const CONTINUES_KEY: &'static str = "continues";

    pub fn is_worker(&self) -> bool {
        self.metadata.contains_key(Self::WORKER_KEY)
    }

    /// The conversations this one continues ([`Self::CONTINUES_KEY`]), oldest first.
    pub fn continued(&self) -> Vec<&str> {
        self.metadata
            .get(Self::CONTINUES_KEY)
            .map_or_else(Vec::new, |ids| ids.split_whitespace().collect())
    }

    /// [`Self::continued`], taken off the handle: a saved handle never keeps them.
    pub fn take_continued(&mut self) -> Vec<String> {
        self.metadata
            .remove(Self::CONTINUES_KEY)
            .map(|ids| ids.split_whitespace().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    pub fn new(backend: BackendId, native_id: impl Into<String>) -> Self {
        Self {
            backend,
            native_id: native_id.into(),
            cwd: None,
            checkpoint_cursor: None,
            metadata: BTreeMap::new(),
        }
    }

    /// The backing Momo journal, including a CLI conversation awaiting its provider id.
    pub fn journal_id(&self) -> Option<String> {
        super::registry::AdapterRegistry::journal_id(self.backend, &self.native_id)
    }

    /// Account ID that owns this resume handle (stored in `metadata["accountId"]`), if recorded.
    pub fn account_id(&self) -> Option<&str> {
        self.metadata
            .get("accountId")
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }

    /// Stamps the owning account ID onto this resume handle.
    pub fn set_account_id(&mut self, account_id: impl Into<String>) {
        let acct = account_id.into();
        if !acct.is_empty() {
            self.metadata.insert("accountId".to_owned(), acct);
        }
    }

    /// Returns `false` when this Provider CLI or Direct API handle records an owning account that
    /// differs from `target_account_id`. A Provider CLI thread is private to its account's home
    /// (`no rollout found` across `CODEX_HOME` or `CLAUDE_CONFIG_DIR` switches); a Direct API journal
    /// resumed on another account would send that conversation to the other account's server. An
    /// explicit switch hands the conversation over itself (`apply_selection`), never through the
    /// handle. A handle with no recorded owner (older ones) stays usable.
    pub fn compatible_with_account(&self, target_account_id: Option<&str>) -> bool {
        if !matches!(
            self.backend.kind(),
            BackendKind::ProviderCli | BackendKind::DirectApi
        ) {
            return true;
        }
        match (self.account_id(), target_account_id) {
            (Some(owner), Some(target)) => owner == target,
            (Some(_), None) => false,
            _ => true,
        }
    }
}

/// Profile-neutral conversation turn carried across cross-account / cross-runtime handoffs
/// when a profile-private native resume handle (e.g. Codex `threadId` in `CODEX_HOME`) cannot
/// be reused under the target account's isolated home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryMessage {
    /// Local provenance accompanies the text across account changes. Never included in a provider prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<String>,
    pub role: String,
    pub content: String,
}

impl HistoryMessage {
    fn label(&self) -> &str {
        match self.role.as_str() {
            "user" => "User",
            "assistant" => "Assistant",
            other => other,
        }
    }

    /// Bytes around the body in a nonempty line of `format_history_prompt`.
    pub(crate) fn framing_bytes(&self) -> usize {
        self.label().len() + ": \n".len()
    }
}

pub(crate) const ACCOUNT_SWITCH_INTRO: &str =
    "Continue this conversation seamlessly. Prior conversation history before account switch:\n";
pub(crate) const CURRENT_MESSAGE: &str = "\nCurrent user message:\n";

/// Formats prior profile-neutral conversation turns into a concise handoff preamble prepended to
/// the first prompt sent to a newly started Provider CLI thread after an account switch.
pub fn format_history_handoff_prompt(history: &[HistoryMessage], user_prompt: &str) -> String {
    format_history_prompt(ACCOUNT_SWITCH_INTRO, history, user_prompt)
}

/// `intro`, one `Role: text` line per prior turn, then the current message: the layout every history handoff sends.
pub fn format_history_prompt(intro: &str, history: &[HistoryMessage], user_prompt: &str) -> String {
    if history.is_empty() {
        return user_prompt.to_owned();
    }
    let mut out = String::from(intro);
    for msg in history {
        let text = msg.content.trim();
        if text.is_empty() {
            continue;
        }
        out.push_str(msg.label());
        out.push_str(": ");
        out.push_str(text);
        out.push('\n');
    }
    out.push_str(CURRENT_MESSAGE);
    out.push_str(user_prompt);
    out
}

/// Backend-neutral parameters required to launch or resume an agent session.
fn default_true() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSpec {
    /// Only a local sidecar creates this session. Wire requests cannot claim a tab.
    #[serde(skip)]
    pub hosted: bool,
    #[serde(skip)]
    pub worker_scratch: Option<std::sync::Arc<super::worker_scratch::Scratch>>,
    /// This hosted session coordinates a registered bot from its own cwd. Set by the host only.
    #[serde(skip)]
    pub bot_coordinator: bool,
    pub session_id: String,
    pub cwd: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<BackendId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<ResumeHandle>,
    #[serde(default)]
    pub approval_mode: ApprovalMode,
    /// Whether session-scoped approval grants (`always-ask-cached`) are permitted for this session.
    /// `false` under `always-ask` and `ReadOnly`.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub allow_session_grants: bool,
    /// Where a hosted session finds Momo MCP definitions and sign-ins. Only the local sidecar
    /// sets it: a wire request never names a folder the core would read credentials from.
    #[serde(skip)]
    pub user_mcp: Option<crate::agent::user_mcp::UserMcpSource>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub isolated_env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_config: Option<DirectApiConfig>,
    /// R8 P1-6: Profile-neutral conversation turns handed off when switching accounts/backends
    /// clears a profile-private native resume handle.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub initial_history: Vec<HistoryMessage>,
    /// Serving speed the session starts on (`agent::speed`); each turn may carry its own.
    #[serde(default, skip_serializing_if = "SpeedMode::is_standard")]
    pub speed: SpeedMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// A one-off session the backend keeps no history of (no Momo journal, no Claude Code transcript, no Codex
    /// rollout, no omp session file): automatic session titles (`sidecar::auto_title`) and the lane's prompt-suggestion
    /// request (`sidecar/suggest.rs`). A backend without such a switch ignores it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ephemeral: bool,
    /// The model gets no tool at all and nothing it asks to run runs: Direct API sends no tool definitions, Claude Code
    /// starts with `--tools ""`, no MCP server and no slash command, Codex with its shell tool, the MCP servers its
    /// config declares and web search off, omp with `--no-tools`, and every approval or permission request any backend
    /// raises is refused. Automatic titles and prompt suggestions, which only write text.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disable_tools: bool,
}

impl SessionSpec {
    pub fn new(session_id: impl Into<String>, cwd: impl Into<PathBuf>) -> Self {
        Self {
            hosted: false,
            worker_scratch: None,
            bot_coordinator: false,
            session_id: session_id.into(),
            cwd: cwd.into(),
            backend: None,
            account_id: None,
            model: None,
            sub_provider: None,
            system_prompt: None,
            resume: None,
            approval_mode: ApprovalMode::Ask,
            allow_session_grants: true,
            user_mcp: None,
            env: BTreeMap::new(),
            isolated_env: BTreeMap::new(),
            extra_args: Vec::new(),
            api_config: None,
            initial_history: Vec::new(),
            speed: SpeedMode::Standard,
            effort: None,
            ephemeral: false,
            disable_tools: false,
        }
    }

    /// An unresolved role selector must never mask the session's concrete model.
    pub fn effective_model<'a>(&'a self, model_override: Option<&'a str>) -> Option<&'a str> {
        model_override
            .and_then(super::concrete_model)
            .or_else(|| self.model.as_deref().and_then(super::concrete_model))
    }

    /// The speed a turn runs at: its own when it names one, else the session's.
    pub fn effective_speed(&self, turn: Option<&TurnInput>) -> SpeedMode {
        turn.and_then(|input| input.speed).unwrap_or(self.speed)
    }
}

/// Optional attachment bundled with a user turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnAttachment {
    pub name: String,
    pub mime_type: String,
    /// Composer receipt retained by the journal and live transcript across image conversion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_base64: Option<String>,
}

/// Input payload submitted for a new turn or mid-turn steer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnInput {
    /// Local receipt for a worker instruction accepted inside an existing turn.
    /// A steer does not own the running turn's ID.
    #[serde(skip)]
    pub steer_dispatch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_gen: Option<u64>,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<TurnAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_provider: Option<String>,
    /// Explicit per-turn `sub_provider` override distinguishing an intentional clear (`Some(None)`)
    /// from an unspecified field (`None`, which inherits `SessionSpec.sub_provider`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_provider_override: Option<Option<String>>,
    /// Standing instructions for this turn through the backend's own instruction channel (Claude Code's prompt file,
    /// Antigravity's ACP session metadata, a direct API's `system`), never part of the user's message or the
    /// conversation the provider stores; in place of `SessionSpec.system_prompt` for this turn. A bot chat's
    /// `<momo-bot>` section (`sidecar/bot_rules.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    /// Byte offset of the independently replaceable MEMORY.md section.
    /// Only local assembly knows the boundary, never a wire request.
    #[serde(skip)]
    pub memory_start: Option<usize>,
    /// Current complete reference data for a stateless request or a new
    /// Antigravity conversation. Scoped to this runtime and never serialized.
    #[serde(skip)]
    pub prior_memory: Option<String>,
    /// Only the live conversation needs the edit relative to its last receipt.
    #[serde(skip)]
    pub live_memory_patch: Option<String>,
    /// The assembler's reference offset and original roster for a context
    /// change between assembly and submission. Never accepted from the wire.
    #[serde(skip)]
    pub(crate) room_roster: Option<Box<(usize, String)>>,
    /// Exact live and replacement suffixes of a bot's turn note. Only the
    /// local assembler may authorize a replay after compaction.
    #[serde(skip)]
    pub(crate) bot_work: Option<Box<(String, String)>>,
    /// Separately replaceable inventory and the following per-turn guidance.
    #[serde(skip)]
    pub capabilities_start: Option<usize>,
    #[serde(skip)]
    pub turn_context_start: Option<usize>,
    /// This turn's serving speed (`agent::speed`), already clamped to what the model offers; `None` inherits
    /// `SessionSpec.speed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<SpeedMode>,
    /// Concrete effort for this request, or omitted for the backend default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Model ladder for local round decisions. Empty for manual levels and fixed models.
    #[serde(skip)]
    pub auto_levels: Vec<String>,
    /// The local lane knows whether this turn is a bot or a delegated task, even after a late worker mark.
    #[serde(skip)]
    pub tool_role: super::effort::Role,
    /// Image sessions share their chat or worker effort profile, but need the image tool up front.
    #[serde(skip)]
    pub image_session: bool,
    /// A host-issued restriction on this one turn ([`TurnPermissionScope`]); never set from model output or prompt
    /// text. It narrows the session's approval mode for this turn only and is gone with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_scope: Option<TurnPermissionScope>,
    /// A turn that only compacts the conversation, with what the person asked the summary to keep (or an empty text).
    /// It carries no message: `prompt` is empty and nothing of it enters the conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact: Option<String>,
}

impl TurnInput {
    /// Only a locally resolved level from this model's ladder may update a running CLI.
    pub(crate) fn steer_effort(&self) -> Option<&str> {
        self.effort
            .as_ref()
            .filter(|level| self.auto_levels.contains(level))
            .map(String::as_str)
    }

    pub fn text(prompt: impl Into<String>) -> Self {
        Self {
            turn_id: None,
            turn_gen: None,
            prompt: prompt.into(),
            attachments: Vec::new(),
            model_override: None,
            sub_provider: None,
            sub_provider_override: None,
            system_prompt: None,
            memory_start: None,
            prior_memory: None,
            live_memory_patch: None,
            room_roster: None,
            bot_work: None,
            steer_dispatch: None,
            capabilities_start: None,
            turn_context_start: None,
            speed: None,
            effort: None,
            auto_levels: Vec::new(),
            tool_role: Default::default(),
            image_session: false,
            permission_scope: None,
            compact: None,
        }
    }
}

/// A restriction the host lays on one turn, apart from the session's [`ApprovalMode`]: the turn may do less than the
/// session allows, never more. Issued only by Momo's core (a bot's memory upkeep wake), never by a model or a prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnPermissionScope {
    /// A bot's background memory upkeep: read-only inspection and submitting checked memory changes, nothing else
    /// (`agent/permission_scope.rs`).
    MemoryUpkeep,
}

impl TurnPermissionScope {
    pub const fn name(self) -> &'static str {
        match self {
            Self::MemoryUpkeep => "memory_upkeep",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        (value == "memory_upkeep").then_some(Self::MemoryUpkeep)
    }
}

/// What a session or one of its turns may need from its backend beyond running a prompt, checked before anything is
/// created for it (`AdapterRegistry::preflight`): a child tab, a worktree or a first prompt never exist for a request
/// its backend cannot serve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessCapability {
    /// A board item's worker: omp's bridge holds the item tools and the item fence.
    ManagedItems,
    /// Input steered into a running turn.
    Steer,
    /// An approval card that holds the action until the person answers.
    InteractiveApproval,
    /// A changed standing instruction (a bot's rules) reaches the live conversation's next turn.
    LiveInstructionUpdate,
    /// A turn held to [`TurnPermissionScope::MemoryUpkeep`] at the host's tool boundary.
    MemoryUpkeep,
    /// The backend runs as an interactive terminal program (a PTY).
    PtyWorker,
}

impl HarnessCapability {
    pub const ALL: [HarnessCapability; 6] = [
        Self::ManagedItems,
        Self::Steer,
        Self::InteractiveApproval,
        Self::LiveInstructionUpdate,
        Self::MemoryUpkeep,
        Self::PtyWorker,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::ManagedItems => "managed_items",
            Self::Steer => "steer",
            Self::InteractiveApproval => "interactive_approval",
            Self::LiveInstructionUpdate => "live_instruction_update",
            Self::MemoryUpkeep => "memory_upkeep",
            Self::PtyWorker => "pty_worker",
        }
    }
}

/// The [`HarnessCapability`]s a request needs, in a fixed order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequiredCapabilities(pub Vec<HarnessCapability>);

impl RequiredCapabilities {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn with(mut self, capability: HarnessCapability) -> Self {
        if !self.0.contains(&capability) {
            self.0.push(capability);
            self.0.sort();
        }
        self
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The ones `backend` lacks.
    pub fn missing_on(&self, backend: BackendId) -> Vec<HarnessCapability> {
        self.0
            .iter()
            .copied()
            .filter(|capability| !backend.supports(*capability))
            .collect()
    }
}

/// A request refused before anything was made for it: what `backend` lacks and which backends have all of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityGap {
    pub backend: BackendId,
    pub missing: Vec<HarnessCapability>,
    pub supported_by: Vec<BackendId>,
}

impl CapabilityGap {
    pub const CODE: &'static str = "unsupported_capability";

    /// One line a person or an agent can act on; starts with the code, names the capability, the backend and where
    /// it runs.
    pub fn message(&self) -> String {
        let missing: Vec<&str> = self.missing.iter().map(|cap| cap.name()).collect();
        let names: Vec<String> = self
            .supported_by
            .iter()
            .map(|backend| {
                format!(
                    "{} ({backend})",
                    crate::agent::backend_display_name(*backend)
                )
            })
            .collect();
        format!(
            "{}: this request needs {} that {} ({}) does not provide; {}.",
            Self::CODE,
            missing.join(", "),
            crate::agent::backend_display_name(self.backend),
            self.backend,
            if names.is_empty() {
                "no registered backend provides it".to_owned()
            } else {
                format!("it runs on {}", names.join(", "))
            }
        )
    }

    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "code": Self::CODE,
            "backend": self.backend.canonical_name(),
            "missing": self.missing.iter().map(|cap| cap.name()).collect::<Vec<_>>(),
            "supportedBy": self.supported_by.iter().map(|backend| backend.canonical_name()).collect::<Vec<_>>(),
        })
    }
}

/// Coarse lifecycle state of a live or hibernated agent session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionLifecycleState {
    Starting,
    Ready,
    Running,
    WaitingForApproval,
    Hibernating,
    Hibernated,
    Stopping,
    Stopped,
    Error,
}

/// Whether `backend` announces a call ([`AgentEvent::ToolCallStarted`] without arguments) before its arguments stream
/// and it runs: Claude Code's `tool_use` block and a direct API's do, and report the call again whole before it runs.
/// Codex and Antigravity report a call as it starts running.
pub fn streams_tool_arguments(backend: BackendId) -> bool {
    matches!(
        backend,
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode) | BackendId::DirectApi(_)
    )
}

/// Normalized completion reason for an agent turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnFinishReason {
    Completed,
    Interrupted,
    MaxTokens,
    ToolUse,
    Error,
    Unknown,
}

impl TurnFinishReason {
    /// The turn's message reached the model: it answered, ran out of tokens or stopped at a tool. An interrupted,
    /// failed or unexplained turn may have ended before its message was sent.
    pub fn delivered(self) -> bool {
        matches!(self, Self::Completed | Self::MaxTokens | Self::ToolUse)
    }
}

/// Category of interactive approval or prompt requested by a backend.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalKind {
    ToolExecution,
    CommandExecution,
    FileEdit,
    UserQuestion,
    #[default]
    Generic,
}

/// User or policy decision answering an [`AgentEvent::ApprovalRequested`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ApprovalDecision {
    AllowOnce,
    AllowSession,
    Deny {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// The approval card or turn was cancelled/withdrawn before a user decision was applied.
    Cancelled,
}

/// What the counts of a [`TokenUsage`] cover. The parser that read them knows, and says so: neither the size of the
/// counts nor the occupancy beside them tells one call from several.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageScope {
    /// One model call of the conversation itself.
    Request,
    /// Several calls added up: a whole turn, or all of a thread's.
    Turn,
    /// A subagent's call: billed with the turn, no request of this conversation.
    Subagent,
}

/// Estimated shares of a single projected prompt. The renderer scales these
/// weights to the provider's measured input before adding requests together.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputBreakdown {
    pub system: u64,
    pub tools: u64,
    pub conversation: u64,
}

impl InputBreakdown {
    pub(crate) fn total(self) -> u64 {
        self.system
            .saturating_add(self.tools)
            .saturating_add(self.conversation)
    }
}

/// Token accounting and optional cost reported for a turn or step.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenUsage {
    /// `None` on a reading without counts, and on one an older Momo recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<UsageScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_breakdown: Option<InputBreakdown>,
    /// The model that produced this call (never part of a cumulative provider baseline).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub reasoning_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    /// Context occupancy (prompt + output tokens) of the latest single model call when known.
    /// Differs from cumulative turn totals on multi-step turns (tool loops).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
    /// `context_tokens` is the backend's estimate of what a compaction left, not a request the provider measured.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub context_estimated: bool,
    /// Model context window reported directly by the backend runtime (e.g. Claude `modelUsage.contextWindow`,
    /// Codex `modelContextWindow`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// The context occupancy at which the backend compacts by itself, as it runs now; 0 when it does not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_at: Option<u64>,
}

impl TokenUsage {
    /// What the backend says a compaction left in the context: no call, nothing billed.
    pub fn left_by_compaction(tokens: u64) -> Self {
        Self {
            context_tokens: Some(tokens),
            context_estimated: true,
            ..Self::default()
        }
    }

    /// Returns `true` when no token counts or cost were populated.
    pub fn is_empty(&self) -> bool {
        self.input_tokens == 0
            && self.output_tokens == 0
            && self.cache_read_tokens == 0
            && self.cache_write_tokens == 0
            && self.reasoning_tokens == 0
            && self.cost_usd.is_none()
            && self.context_tokens.is_none()
            && self.context_window.is_none()
            && self.compact_at.is_none()
    }
}

/// Normalized event stream emitted by every backend adapter.
///
/// Uses a manual tag-dispatched [`Deserialize`] impl so decimal numbers inside
/// [`AgentEvent::Usage`] (`TokenUsage::cost_usd`) and JSON payloads deserialize cleanly even when
/// workspace feature unification enables `serde_json/arbitrary_precision`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    EffortChanged {
        level: String,
    },
    TurnStarted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume_handle: Option<Box<ResumeHandle>>,
    },
    TextDelta {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block_index: Option<u32>,
    },
    ThinkingDelta {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block_index: Option<u32>,
    },
    ToolCallStarted {
        call_id: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        arguments: Option<Box<Value>>,
    },
    ToolCallDelta {
        call_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        arguments_delta: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_delta: Option<String>,
    },
    ToolCallFinished {
        call_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        #[serde(default)]
        is_error: bool,
    },
    ApprovalRequested {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_name: Option<String>,
        summary: String,
        #[serde(default)]
        kind: ApprovalKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<Box<Value>>,
    },
    Usage {
        usage: TokenUsage,
    },
    TurnFinished {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        reason: TurnFinishReason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume_handle: Option<Box<ResumeHandle>>,
    },
    SessionStateChanged {
        state: SessionLifecycleState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    Error {
        code: String,
        message: String,
        #[serde(default)]
        retryable: bool,
    },
}

impl<'de> Deserialize<'de> for AgentEvent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct TurnStartedPayload {
            #[serde(default)]
            turn_id: Option<String>,
            #[serde(default)]
            model: Option<String>,
            #[serde(default)]
            resume_handle: Option<Box<ResumeHandle>>,
        }

        #[derive(Deserialize)]
        struct DeltaPayload {
            text: String,
            #[serde(default)]
            block_index: Option<u32>,
        }

        #[derive(Deserialize)]
        struct ToolCallStartedPayload {
            call_id: String,
            name: String,
            #[serde(default)]
            arguments: Option<Box<Value>>,
        }

        #[derive(Deserialize)]
        struct ToolCallDeltaPayload {
            call_id: String,
            #[serde(default)]
            arguments_delta: Option<String>,
            #[serde(default)]
            output_delta: Option<String>,
        }

        #[derive(Deserialize)]
        struct ToolCallFinishedPayload {
            call_id: String,
            #[serde(default)]
            name: Option<String>,
            #[serde(default)]
            output: Option<String>,
            #[serde(default)]
            is_error: bool,
        }

        #[derive(Deserialize)]
        struct ApprovalRequestedPayload {
            request_id: String,
            #[serde(default)]
            tool_name: Option<String>,
            summary: String,
            #[serde(default)]
            kind: ApprovalKind,
            #[serde(default)]
            payload: Option<Box<Value>>,
        }

        #[derive(Deserialize)]
        struct UsagePayload {
            usage: TokenUsage,
        }

        #[derive(Deserialize)]
        struct TurnFinishedPayload {
            #[serde(default)]
            turn_id: Option<String>,
            reason: TurnFinishReason,
            #[serde(default)]
            resume_handle: Option<Box<ResumeHandle>>,
        }

        #[derive(Deserialize)]
        struct SessionStateChangedPayload {
            state: SessionLifecycleState,
            #[serde(default)]
            detail: Option<String>,
        }

        #[derive(Deserialize)]
        struct ErrorPayload {
            code: String,
            message: String,
            #[serde(default)]
            retryable: bool,
        }

        let mut obj = serde_json::Map::<String, Value>::deserialize(deserializer)?;
        let kind_value = obj
            .remove("type")
            .ok_or_else(|| serde::de::Error::missing_field("type"))?;
        let kind = String::deserialize(kind_value).map_err(serde::de::Error::custom)?;
        let payload = Value::Object(obj);

        match kind.as_str() {
            "turn_started" => serde_json::from_value::<TurnStartedPayload>(payload)
                .map(|p| Self::TurnStarted {
                    turn_id: p.turn_id,
                    model: p.model,
                    resume_handle: p.resume_handle,
                })
                .map_err(serde::de::Error::custom),
            "text_delta" => serde_json::from_value::<DeltaPayload>(payload)
                .map(|p| Self::TextDelta {
                    text: p.text,
                    block_index: p.block_index,
                })
                .map_err(serde::de::Error::custom),
            "effort_changed" => payload["level"]
                .as_str()
                .map(|level| Self::EffortChanged {
                    level: level.to_owned(),
                })
                .ok_or_else(|| serde::de::Error::missing_field("level")),
            "thinking_delta" => serde_json::from_value::<DeltaPayload>(payload)
                .map(|p| Self::ThinkingDelta {
                    text: p.text,
                    block_index: p.block_index,
                })
                .map_err(serde::de::Error::custom),
            "tool_call_started" => serde_json::from_value::<ToolCallStartedPayload>(payload)
                .map(|p| Self::ToolCallStarted {
                    call_id: p.call_id,
                    name: p.name,
                    arguments: p.arguments,
                })
                .map_err(serde::de::Error::custom),
            "tool_call_delta" => serde_json::from_value::<ToolCallDeltaPayload>(payload)
                .map(|p| Self::ToolCallDelta {
                    call_id: p.call_id,
                    arguments_delta: p.arguments_delta,
                    output_delta: p.output_delta,
                })
                .map_err(serde::de::Error::custom),
            "tool_call_finished" => serde_json::from_value::<ToolCallFinishedPayload>(payload)
                .map(|p| Self::ToolCallFinished {
                    call_id: p.call_id,
                    name: p.name,
                    output: p.output,
                    is_error: p.is_error,
                })
                .map_err(serde::de::Error::custom),
            "approval_requested" => serde_json::from_value::<ApprovalRequestedPayload>(payload)
                .map(|p| Self::ApprovalRequested {
                    request_id: p.request_id,
                    tool_name: p.tool_name,
                    summary: p.summary,
                    kind: p.kind,
                    payload: p.payload,
                })
                .map_err(serde::de::Error::custom),
            "usage" => serde_json::from_value::<UsagePayload>(payload)
                .map(|p| Self::Usage { usage: p.usage })
                .map_err(serde::de::Error::custom),
            "turn_finished" => serde_json::from_value::<TurnFinishedPayload>(payload)
                .map(|p| Self::TurnFinished {
                    turn_id: p.turn_id,
                    reason: p.reason,
                    resume_handle: p.resume_handle,
                })
                .map_err(serde::de::Error::custom),
            "session_state_changed" => {
                serde_json::from_value::<SessionStateChangedPayload>(payload)
                    .map(|p| Self::SessionStateChanged {
                        state: p.state,
                        detail: p.detail,
                    })
                    .map_err(serde::de::Error::custom)
            }
            "error" => serde_json::from_value::<ErrorPayload>(payload)
                .map(|p| Self::Error {
                    code: p.code,
                    message: p.message,
                    retryable: p.retryable,
                })
                .map_err(serde::de::Error::custom),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &[
                    "turn_started",
                    "text_delta",
                    "effort_changed",
                    "thinking_delta",
                    "tool_call_started",
                    "tool_call_delta",
                    "tool_call_finished",
                    "approval_requested",
                    "usage",
                    "turn_finished",
                    "session_state_changed",
                    "error",
                ],
            )),
        }
    }
}

/// Origin of a discovered backend binary or credential set.
///
/// Precedence follows the user-install-first invariant:
/// `UserInstall` > `ManagedCopy` > `EnvironmentCredentials` > `Builtin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoverySource {
    UserInstall,
    ManagedCopy,
    EnvironmentCredentials,
    Builtin,
}

impl DiscoverySource {
    /// Higher value wins when multiple installations are discovered for the same backend.
    pub const fn priority(self) -> u8 {
        match self {
            Self::UserInstall => 4,
            Self::ManagedCopy => 3,
            Self::EnvironmentCredentials => 2,
            Self::Builtin => 1,
        }
    }
}

/// Health classification returned by [`crate::agent::AgentAdapter::detect_installed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallStatus {
    Available,
    VersionTooOld,
    Missing,
    Unauthenticated,
    Broken,
}

/// Discovery record for one backend on this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledBackend {
    pub backend: BackendId,
    pub status: InstallStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<DiscoverySource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl InstalledBackend {
    pub fn available(backend: BackendId, source: DiscoverySource) -> Self {
        Self {
            backend,
            status: InstallStatus::Available,
            source: Some(source),
            executable_path: None,
            version: None,
            detail: None,
        }
    }

    pub fn missing(backend: BackendId, detail: impl Into<String>) -> Self {
        Self {
            backend,
            status: InstallStatus::Missing,
            source: None,
            executable_path: None,
            version: None,
            detail: Some(detail.into()),
        }
    }

    pub fn is_available(&self) -> bool {
        self.status == InstallStatus::Available
    }
}

/// Structured error type shared across adapters, parsers, and registry resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum AgentError {
    NotInstalled {
        backend: BackendId,
        detail: String,
    },
    UnsupportedCapability {
        backend: BackendId,
        capability: String,
    },
    NoMatchingBackend {
        reason: String,
    },
    InvalidSpec {
        message: String,
    },
    InvalidResumeHandle {
        expected: BackendId,
        found: BackendId,
    },
    SessionNotReady {
        state: SessionLifecycleState,
    },
    SpawnFailed {
        message: String,
    },
    Transport {
        message: String,
    },
    Protocol {
        message: String,
    },
    Timeout {
        operation: String,
    },
    Cancelled,
    Provider {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<u16>,
        message: String,
        #[serde(default)]
        retryable: bool,
    },
}

impl AgentEvent {
    /// The session moved to `state`, with nothing more to say about it.
    pub fn state(state: SessionLifecycleState) -> AgentEvent {
        AgentEvent::SessionStateChanged {
            state,
            detail: None,
        }
    }

    /// The error event that reports `error`, which retrying the turn does not mend.
    pub fn failed(error: &AgentError) -> AgentEvent {
        AgentEvent::Error {
            code: error.code().to_owned(),
            message: error.to_string(),
            retryable: false,
        }
    }
}

impl AgentError {
    /// Stable machine-readable error code matching the serde discriminator.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NotInstalled { .. } => "not_installed",
            Self::UnsupportedCapability { .. } => "unsupported_capability",
            Self::NoMatchingBackend { .. } => "no_matching_backend",
            Self::InvalidSpec { .. } => "invalid_spec",
            Self::InvalidResumeHandle { .. } => "invalid_resume_handle",
            Self::SessionNotReady { .. } => "session_not_ready",
            Self::SpawnFailed { .. } => "spawn_failed",
            Self::Transport { .. } => "transport",
            Self::Protocol { .. } => "protocol",
            Self::Timeout { .. } => "timeout",
            Self::Cancelled => "cancelled",
            Self::Provider { .. } => "provider",
        }
    }

    /// Whether a caller may safely retry the failed operation without user intervention.
    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::Transport { .. } | Self::Timeout { .. } => true,
            Self::Provider { retryable, .. } => *retryable,
            _ => false,
        }
    }
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInstalled { backend, detail } => {
                write!(f, "backend {backend} is not installed: {detail}")
            }
            Self::UnsupportedCapability {
                backend,
                capability,
            } => write!(f, "backend {backend} does not support {capability}"),
            Self::NoMatchingBackend { reason } => write!(f, "no matching backend: {reason}"),
            Self::InvalidSpec { message } => write!(f, "invalid session spec: {message}"),
            Self::InvalidResumeHandle { expected, found } => write!(
                f,
                "resume handle backend mismatch: expected {expected}, found {found}"
            ),
            Self::SessionNotReady { state } => write!(f, "session is not ready ({state:?})"),
            Self::SpawnFailed { message } => write!(f, "failed to spawn backend: {message}"),
            Self::Transport { message } => write!(f, "transport error: {message}"),
            Self::Protocol { message } => write!(f, "protocol parse error: {message}"),
            Self::Timeout { operation } => write!(f, "operation timed out: {operation}"),
            Self::Cancelled => f.write_str("operation cancelled"),
            Self::Provider {
                status: Some(code),
                message,
                ..
            } => write!(f, "provider error ({code}): {message}"),
            Self::Provider {
                status: None,
                message,
                ..
            } => write!(f, "provider error: {message}"),
        }
    }
}

impl std::error::Error for AgentError {}

impl From<std::io::Error> for AgentError {
    fn from(error: std::io::Error) -> Self {
        Self::Transport {
            message: error.to_string(),
        }
    }
}

impl From<serde_json::Error> for AgentError {
    fn from(error: serde_json::Error) -> Self {
        Self::Protocol {
            message: error.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn instruction_offsets_are_only_set_locally() {
        let wire: TurnInput = serde_json::from_value(json!({
            "prompt":"go","memoryStart":1,"capabilitiesStart":2,"turnContextStart":3,
            "roomRoster":[0,"untrusted"],"priorMemory":"untrusted","liveMemoryPatch":"untrusted",
            "botWork":["go","untrusted"]
        }))
        .unwrap();
        assert_eq!(wire.memory_start, None);
        assert_eq!(wire.capabilities_start, None);
        assert_eq!(wire.turn_context_start, None);
        assert_eq!(wire.room_roster, None);
        assert_eq!(wire.bot_work, None);
        assert_eq!(wire.prior_memory, None);
        assert_eq!(wire.live_memory_patch, None);
    }

    #[test]
    fn backend_id_round_trips_and_maps_to_expected_family() {
        let cases = [
            (
                BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
                BackendKind::ProviderCli,
                "claude_code",
            ),
            (
                BackendId::ProviderCli(ProviderCliKind::Codex),
                BackendKind::ProviderCli,
                "codex",
            ),
            (
                BackendId::ProviderCli(ProviderCliKind::Antigravity),
                BackendKind::ProviderCli,
                "antigravity",
            ),
            (
                BackendId::ProviderCli(ProviderCliKind::GenericPty),
                BackendKind::ProviderCli,
                "generic_pty",
            ),
            (BackendId::Omp, BackendKind::Omp, "omp"),
            (
                BackendId::DirectApi(DirectApiProvider::Anthropic),
                BackendKind::DirectApi,
                "anthropic",
            ),
            (
                BackendId::DirectApi(DirectApiProvider::OpenAi),
                BackendKind::DirectApi,
                "openai",
            ),
            (
                BackendId::DirectApi(DirectApiProvider::OpenRouter),
                BackendKind::DirectApi,
                "openrouter",
            ),
            (
                BackendId::DirectApi(DirectApiProvider::OpenAiCompatible),
                BackendKind::DirectApi,
                "openai_compatible",
            ),
        ];

        for (id, expected_kind, expected_name) in cases {
            assert_eq!(id.kind(), expected_kind);
            assert_eq!(id.canonical_name(), expected_name);
            let encoded = serde_json::to_string(&id).unwrap();
            let decoded: BackendId = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, id);
        }
    }

    #[test]
    fn capability_negotiation_reports_exact_missing_requirements() {
        let pty = AgentCapabilities::provider_cli(ProviderCliKind::GenericPty);
        let strict = CapabilityRequirements::default()
            .with_streaming_text()
            .with_structured_tool_calls()
            .with_resume()
            .with_idle_hibernation();
        assert!(!pty.satisfies(&strict));
        assert_eq!(
            pty.missing_for(&strict),
            vec!["structured_tool_calls", "resume", "idle_hibernation"]
        );

        let direct = AgentCapabilities::direct_api();
        let zero_cli = strict.with_no_external_cli().with_mcp_bridge();
        assert!(direct.satisfies(&zero_cli));

        let omp = AgentCapabilities::omp();
        assert!(!omp.satisfies(&zero_cli));
        assert_eq!(omp.missing_for(&zero_cli), vec!["no_external_cli"]);
    }

    #[test]
    fn agent_event_serializes_and_deserializes_with_type_tag() {
        let events = [
            AgentEvent::TurnStarted {
                turn_id: Some("turn-1".to_owned()),
                model: Some("claude-sonnet-4-6".to_owned()),
                resume_handle: Some(Box::new(ResumeHandle::new(
                    BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
                    "sess-abc",
                ))),
            },
            AgentEvent::TextDelta {
                text: "hello".to_owned(),
                block_index: Some(0),
            },
            AgentEvent::EffortChanged {
                level: "medium".into(),
            },
            AgentEvent::ThinkingDelta {
                text: "pondering".to_owned(),
                block_index: Some(0),
            },
            AgentEvent::ToolCallStarted {
                call_id: "call-1".to_owned(),
                name: "read_file".to_owned(),
                arguments: Some(Box::new(
                    json!({ "path": "Cargo.toml", "temperature": 0.25 }),
                )),
            },
            AgentEvent::ToolCallDelta {
                call_id: "call-1".to_owned(),
                arguments_delta: Some("{\"path\":".to_owned()),
                output_delta: None,
            },
            AgentEvent::ToolCallFinished {
                call_id: "call-1".to_owned(),
                name: Some("read_file".to_owned()),
                output: Some("ok".to_owned()),
                is_error: false,
            },
            AgentEvent::ApprovalRequested {
                request_id: "req-1".to_owned(),
                tool_name: Some("bash".to_owned()),
                summary: "Run git status".to_owned(),
                kind: ApprovalKind::CommandExecution,
                payload: Some(Box::new(json!({ "command": "git status" }))),
            },
            AgentEvent::Usage {
                usage: TokenUsage {
                    scope: Some(UsageScope::Request),
                    model: None,
                    input_tokens: 100,
                    output_tokens: 42,
                    cache_read_tokens: 10,
                    cache_write_tokens: 5,
                    reasoning_tokens: 12,
                    cost_usd: Some(0.0025),
                    context_tokens: None,
                    input_breakdown: None,
                    context_estimated: false,
                    compact_at: None,
                    context_window: None,
                },
            },
            AgentEvent::TurnFinished {
                turn_id: Some("turn-1".to_owned()),
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            },
            AgentEvent::SessionStateChanged {
                state: SessionLifecycleState::Ready,
                detail: Some("initialized".to_owned()),
            },
            AgentEvent::Error {
                code: "rate_limit".to_owned(),
                message: "slow down".to_owned(),
                retryable: true,
            },
        ];

        for event in events {
            let value = serde_json::to_value(&event).unwrap();
            assert!(value.get("type").and_then(Value::as_str).is_some());
            let decoded: AgentEvent = serde_json::from_value(value).unwrap();
            assert_eq!(decoded, event);
            let encoded = serde_json::to_string(&event).unwrap();
            let decoded_str: AgentEvent = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded_str, event);
        }
    }
}
