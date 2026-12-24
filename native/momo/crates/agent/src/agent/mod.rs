//! Agent-neutral Rust multi-agent runtime (Stage 1 + Stage 2A/2B/2C isolated core runtime).
//!
//! Defines a uniform contract across three first-class execution backend families:
//! - **Provider CLI** (`claude`, `codex`, `agy`, generic PTY)
//! - **OMP** (existing stock `omp` CLI behind an optional adapter)
//! - **Direct LLM API** (native Rust HTTP streaming + built-in tool loop)
//!
//! See `docs/architecture/multi-agent-runtime.md` for the 3-stage migration plan,
//! capability matrix, and Stage 2 wiring checklist.

pub mod adapter;
pub mod attachments;
pub mod backends;
pub mod bot_guard;
pub mod cli_manager;
pub mod context_window;
pub mod default_backend;
pub mod effort;
pub mod image_generation;
mod image_http;
pub mod ipc;
pub mod journal;
pub mod lease;
pub mod message_usage;
pub mod omp_adapter;
pub mod omp_contract;
pub mod parsers;
pub mod permission_scope;
pub mod prompt_history;
pub mod registry;
pub mod service;
mod shell_commands;
pub mod speed;
pub mod stock_tail;
pub mod tool_output;
pub mod tools;
pub mod turn_state;
pub mod types;
pub mod user_mcp;
pub mod worker_scratch;

/// Same contract as `concreteModelId` in src/shared/model-restore.ts. Only the
/// stock selector is reserved after a slash: `vendor/default` is a real id.
pub fn concrete_model(model: &str) -> Option<&str> {
    static PLACEHOLDER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        // ECMAScript whitespace includes BOM but excludes NEXT LINE.
        let pattern =
            r"(?i)^(?:@?default(?:\s+model)?|기본값|기본\s*모델)(?:\s*\([^)]*\))?$|/@default$";
        regex::Regex::new(&pattern.replace(r"\s", r"[\s\uFEFF&&[^\u0085]]"))
            .expect("model placeholder pattern")
    });
    let model = crate::fs::order::js_trim(model);
    (!model.is_empty() && !PLACEHOLDER.is_match(model)).then_some(model)
}

pub use adapter::{
    AgentAdapter, AgentEventStream, AgentSession, BoxFuture, LivenessClock, TurnLiveness,
};
pub use backends::{
    AntigravityCliAdapter, AntigravityStreamParser, ClaudeCliAdapter, CliCommandSpec,
    CliDescriptor, CodexCliAdapter, CodexTransportMode, ConversationMessage, ConversationRole,
    DEFAULT_MAX_TOOL_ROUNDS, DirectApiAdapter, DirectApiHttpRequest, DiscoveryEnv,
    HyperSseTransport, InstalledBackendInfo, NoopToolExecutor, RecordedToolCall, RoundCollector,
    RoundOutcome, SecretHeader, SseTransport, ToolExecutionResult, ToolExecutor, ToolInvocation,
    ToolSchema, acp_permission_response_frame, antigravity_acp_mode, antigravity_approval_args,
    build_antigravity_acp_command, build_antigravity_command, detect_all_clis, detect_cli,
    detect_direct_api, pump_antigravity_stream,
};
pub use journal::{
    DIRECT_RESUME_PREFIX, JOURNAL_FORMAT_VERSION, JournalEntry, JournalHeader, JournalSnapshot,
    JournalStore, accumulate_usage, format_direct_resume_id, parse_direct_journal_id,
    sanitize_journal_id, validate_journal_id,
};
pub use omp_adapter::{OmpAdapter, build_omp_command, pump_omp_stream};
pub use omp_contract::{
    OMP_FRAME_MAPPINGS, OmpAdapterContract, OmpContractState, OmpFrameMappingSpec,
    OmpFrameTranslation, OmpPassthroughKind, map_sidecar_status, translate_omp_frame,
    translate_omp_raw_line,
};
pub use parsers::claude_stream::ClaudeStreamParser;
pub use parsers::codex_stream::CodexStreamParser;
pub use parsers::direct_sse::{DirectSseParser, SseFrame, SseFrameDecoder};
pub use registry::{
    AdapterRegistry, DEFAULT_PREFERENCE_ORDER, ResolutionOutcome, ResolutionRequest, SkipReason,
    SkippedCandidate, discovery_status_for, select_preferred_install,
};
pub use service::{
    AgentBackendService, AuthReadiness, BackendSummary, DetectBackendsRequest,
    DetectBackendsResponse, HealthCheckResponse, HealthStatus, ListBackendsResponse,
    ResolveBackendRequest, ResolveBackendResponse, SkipReasonDto, SkippedBackendReport,
    backend_display_name, redact_secrets,
};
pub use speed::{SpeedMode, SpeedSupport, speed_support};
pub use tools::{LocalToolExecutor, LocalToolPolicy, builtin_tool_schemas, resolve_confined_path};
pub use types::{
    AgentCapabilities, AgentError, AgentEvent, ApprovalDecision, ApprovalKind, ApprovalMode,
    BackendId, BackendKind, CapabilityGap, CapabilityRequirements, DirectApiConfig,
    DirectApiProvider, DiscoverySource, HarnessCapability, InstallStatus, InstalledBackend,
    ProviderCliKind, RequiredCapabilities, ResumeHandle, SessionLifecycleState, SessionSpec,
    TokenUsage, TurnAttachment, TurnFinishReason, TurnInput, TurnPermissionScope, UsageScope,
};
