//! Concrete backend adapters for Momo's agent-neutral Rust runtime (Stage 2A + 2C).

use tokio::io::{AsyncBufRead, AsyncBufReadExt};
use tokio::sync::mpsc;

use super::types::{AgentError, AgentEvent};

pub mod acp_shared;
pub mod antigravity;
pub mod claude_cli;
#[cfg(test)]
mod cli_probe;
mod codex_bot;
pub mod codex_cli;
mod codex_config;
pub mod codex_shared;
pub mod detect;
pub mod direct_api;
pub mod shared_server;

pub use antigravity::{
    AntigravityCliAdapter, AntigravityStreamParser, acp_permission_response_frame,
    antigravity_acp_mode, antigravity_approval_args, build_antigravity_acp_command,
    build_antigravity_command, pump_antigravity_stream,
};
pub use claude_cli::{
    ClaudeCliAdapter, build_claude_command, claude_permission_mode, pump_claude_stream,
};
pub use codex_cli::{
    AppServerThread, CODEX_VERIFIED_VERSIONS, CodexCliAdapter, CodexExecPolicy, CodexThreadPolicy,
    CodexTransportMode, SandboxFit, WORKSPACE_LIMITS, app_server_approval_response_frame,
    app_server_initialize_frame, app_server_initialized_frame, app_server_refusal_frame,
    app_server_thread_resume_frame, app_server_thread_start_frame, app_server_turn_interrupt_frame,
    app_server_turn_start_frame, build_codex_app_server_command, build_codex_exec_command,
    codex_exec_policy_args, codex_thread_policy, describe_codex_exit, parse_codex_version,
    pump_codex_stream, sandbox_fit, verify_thread_policy,
};
pub use detect::{
    CliCommandSpec, CliDescriptor, DiscoveryEnv, HostEnvironmentProbe, InstalledBackendInfo,
    cli_descriptor, detect_all_clis, detect_all_clis_in, detect_cli, detect_cli_in,
    detect_direct_api, detect_direct_api_in, has_existing_host_cli_login, is_windows_cmd_shim,
    probe_cli_version, probe_host_environment, probe_host_environment_in, quote_cmd_arg,
    resolve_effective_cli_env,
};
pub use direct_api::{
    ConversationMessage, ConversationRole, DEFAULT_MAX_TOOL_ROUNDS, DirectApiAdapter,
    DirectApiHttpRequest, HyperSseTransport, NoopToolExecutor, RecordedToolCall, RoundCollector,
    RoundOutcome, SecretHeader, SseTransport, ToolExecutionResult, ToolExecutor, ToolInvocation,
    ToolSchema, build_http_request, default_api_key_env, default_model, drive_sse_byte_chunks,
    drive_sse_round, resolve_endpoint_url,
};

/// Forwards the events from each JSON line, reporting malformed input and continuing with the next line.
async fn pump_cli_lines(
    mut reader: impl AsyncBufRead + Unpin,
    tx: &mpsc::Sender<AgentEvent>,
    mut parse: impl FnMut(&str) -> Result<Vec<AgentEvent>, AgentError>,
) -> Result<(), AgentError> {
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        match parse(&line) {
            Ok(events) => {
                for event in events {
                    if tx.send(event).await.is_err() {
                        return Ok(());
                    }
                }
            }
            Err(error) => {
                let _ = tx.send(AgentEvent::failed(&error)).await;
            }
        }
    }
}
