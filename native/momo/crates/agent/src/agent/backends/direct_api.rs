//! Concrete [`AgentAdapter`] for Direct LLM API streaming over native Rust HTTP/1.1 + TLS.
//!
//! Uses `momo-core`'s existing `hyper` + `hyper-util` + `http-body-util` + `tokio-rustls` +
//! `crate::http::machine_tls()` stack (zero external CLI, zero `Cargo.lock` additions), streams
//! response chunks incrementally through [`DirectSseParser`], redacts secrets from all `Debug`
//! surfaces, and executes a bounded multi-round [`ToolExecutor`] loop appending provider-native
//! tool calls and tool results across Anthropic Messages, OpenAI Responses, and OpenRouter /
//! OpenAI-compatible Chat Completions.

mod compaction;
mod toolset;

use self::compaction::{ContextProjection, Limits, Need, Plan, Summarizer};
pub(super) use self::compaction::{excerpt, message_tokens};
use self::toolset::{Stage, Toolset};
use crate::relock::Relock;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::net::IpAddr;
use std::path::PathBuf;
#[cfg(test)]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, Weak};

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard, mpsc, oneshot, watch};
use tokio_rustls::TlsConnector;
use url::{Host, Position, Url};

use super::detect::{TurnCancelSlot, resolve_env_base_url_in};
use super::{Sessions, image_budget, lookup_session};
use crate::agent::adapter::{AgentAdapter, AgentSession, BoxFuture};
use crate::agent::context_window::{
    Overflow, UNKNOWN_WINDOW, context_window, estimate_tokens, overflow,
};
use crate::agent::effort::Adaptive;
use crate::agent::journal::{
    ContextReading, JournalEntry, JournalHeader, JournalStore, JournalWriter, TurnCheckpoint,
    TurnCheckpointOutcome, accumulate_usage, format_direct_resume_id, now_unix_ms,
    parse_direct_journal_id, sanitize_journal_id,
};
use crate::agent::parsers::direct_sse::DirectSseParser;
use crate::agent::speed::SpeedMode;
use crate::agent::tools::{LEGACY_MOMO_UI, MOMO_UI};
use crate::agent::turn_state::{DETAIL_COMPACTED, DETAIL_COMPACTING};
use crate::agent::types::{
    AgentCapabilities, AgentError, AgentEvent, ApprovalDecision, ApprovalKind, ApprovalMode,
    BackendId, DirectApiProvider, InstalledBackend, ResumeHandle, SessionLifecycleState,
    SessionSpec, TokenUsage, TurnAttachment, TurnFinishReason, TurnInput,
};
use crate::agent::user_mcp::DirectMcp;
use crate::http::machine_tls;

const EVENT_CHANNEL_CAPACITY: usize = 256;
const MAX_ERROR_BODY_BYTES: usize = 16 * 1024;
const ANTHROPIC_API_VERSION: &str = "2023-06-01";
const DEFAULT_ANTHROPIC_MAX_TOKENS: u32 = 4096;
/// Requests in a row a turn shortens and sends again after a provider refused them as too large.
const MAX_RECOVERIES: u32 = 2;

/// Search results can narrow the loader's enum, never add a route. The
/// current, admitted metadata supplies both the aliases and fingerprints.
fn remember_mcp_hits(hits: &mut BTreeSet<String>, result: &ToolExecutionResult) -> bool {
    if result.is_error {
        return false;
    }
    let Ok(value) = serde_json::from_str::<Value>(&result.output) else {
        return false;
    };
    // A custom finder can return a single capability instead of the host's grouped rows.
    let rows = value["mcp"]
        .as_array()
        .map_or(std::slice::from_ref(&value), Vec::as_slice);
    let mut found = false;
    for row in rows {
        if let Some(name) = row["name"].as_str().filter(|s| s.starts_with("mcp__")) {
            hits.insert(name.to_owned());
            found = true;
        }
    }
    found
}

/// Initial model-to-tool execution budget per turn when `DirectApiConfig::max_tool_rounds`
/// is omitted.
pub const DEFAULT_MAX_TOOL_ROUNDS: u32 = 16;

/// JSON Schema description of one local or MCP tool exposed to a Direct LLM API turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    #[serde(alias = "parameters")]
    pub input_schema: Value,
}

/// Request handed to a [`ToolExecutor`] when the model emits a tool call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolInvocation {
    /// Host policy for file and working-directory access, including any narrower turn scope.
    #[serde(skip)]
    pub approval_mode: ApprovalMode,
    #[serde(skip)]
    pub control_env: std::collections::BTreeMap<String, String>,
    pub call_id: String,
    pub name: String,
    pub arguments: Value,
    pub cwd: PathBuf,
}

/// Result returned by a [`ToolExecutor`] and fed back into the next model round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolExecutionResult {
    pub output: String,
    #[serde(default)]
    pub is_error: bool,
}

/// Plug-in hook for local filesystem, shell, and `mcp_hub` tools in the Direct API loop.
pub trait ToolExecutor: Send + Sync {
    fn list_tools(&self) -> Vec<ToolSchema>;

    fn execute(
        &self,
        invocation: ToolInvocation,
    ) -> BoxFuture<'_, Result<ToolExecutionResult, AgentError>>;
}

/// Default zero-tool [`ToolExecutor`] for sessions without local/MCP tools enabled.
#[derive(Debug, Default)]
pub struct NoopToolExecutor;

impl ToolExecutor for NoopToolExecutor {
    fn list_tools(&self) -> Vec<ToolSchema> {
        Vec::new()
    }

    fn execute(
        &self,
        invocation: ToolInvocation,
    ) -> BoxFuture<'_, Result<ToolExecutionResult, AgentError>> {
        Box::pin(async move {
            Ok(ToolExecutionResult {
                output: format!(
                    "tool `{}` is not registered in this runtime",
                    invocation.name
                ),
                is_error: true,
            })
        })
    }
}

/// Role inside the in-memory Direct API conversation history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationRole {
    User,
    Assistant,
    Tool,
}

/// One tool call recorded on an assistant turn in conversation history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedToolCall {
    pub call_id: String,
    pub name: String,
    pub arguments: Value,
}

/// One persisted conversation message sent on subsequent Direct API turns and tool rounds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationMessage {
    pub role: ConversationRole,
    pub content: String,
    /// A steer has no input checkpoint of its own. Keep its receipt on the row so
    /// it also follows the conversation when the provider renames the journal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) dispatch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<TurnAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<RecordedToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub is_error: bool,
    #[serde(skip)]
    pub(crate) preview: Option<crate::agent::tool_output::Preview>,
    /// Local transcript only. Provider request builders select the content and tools explicitly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<Box<ReplyMeta>>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyMeta {
    #[serde(
        default,
        skip_serializing_if = "crate::agent::journal::missing_model",
        deserialize_with = "crate::agent::journal::read_model"
    )]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub usage: serde_json::Map<String, Value>,
}

impl ConversationMessage {
    /// Only the text of user and assistant turns crosses an account boundary.
    pub(crate) fn from_handoff(message: &crate::agent::types::HistoryMessage) -> Option<Self> {
        if message.content.trim().is_empty() {
            return None;
        }
        match message.role.as_str() {
            "user" => {
                let mut row = Self::user(message.content.clone());
                if message.attribution.as_deref() == Some("agent") {
                    row.dispatch_id = Some(crate::agent::journal::dispatch_turn_id(&row.content));
                }
                Some(row)
            }
            "assistant" => Some(Self::assistant(message.content.clone())),
            _ => None,
        }
    }

    pub(crate) fn user_input(
        content: String,
        attachments: Vec<TurnAttachment>,
        turn_id: Option<&str>,
    ) -> Self {
        let mut row = Self::user_with_attachments(content, attachments);
        if row.attachments.is_empty() {
            row.dispatch_id = turn_id
                .filter(|id| crate::agent::journal::dispatch_matches(id, &row.content))
                .map(str::to_owned);
        }
        row
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self::user_with_attachments(content, Vec::new())
    }

    pub fn user_with_attachments(
        content: impl Into<String>,
        attachments: Vec<TurnAttachment>,
    ) -> Self {
        Self {
            reply: None,
            preview: None,
            dispatch_id: None,
            role: ConversationRole::User,
            content: content.into(),
            attachments,
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            is_error: false,
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            reply: None,
            preview: None,
            dispatch_id: None,
            role: ConversationRole::Assistant,
            content: content.into(),
            attachments: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            is_error: false,
        }
    }

    pub fn assistant_with_tools(
        content: impl Into<String>,
        tool_calls: Vec<RecordedToolCall>,
    ) -> Self {
        Self {
            reply: None,
            preview: None,
            dispatch_id: None,
            role: ConversationRole::Assistant,
            content: content.into(),
            attachments: Vec::new(),
            tool_calls,
            tool_call_id: None,
            tool_name: None,
            is_error: false,
        }
    }

    pub fn tool_result(
        call_id: impl Into<String>,
        name: impl Into<String>,
        output: impl Into<String>,
        is_error: bool,
    ) -> Self {
        Self {
            reply: None,
            preview: None,
            dispatch_id: None,
            role: ConversationRole::Tool,
            content: output.into(),
            attachments: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id.into()),
            tool_name: Some(name.into()),
            is_error,
        }
    }
}

/// Secret HTTP header whose value is always redacted in [`fmt::Debug`] output.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretHeader {
    name: String,
    value: String,
}

impl SecretHeader {
    fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

impl fmt::Debug for SecretHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretHeader")
            .field("name", &self.name)
            .field("value", &"[REDACTED]")
            .finish()
    }
}

/// Prepared Direct LLM API SSE request (secret auth values are redacted in `Debug`).
#[derive(Debug, Clone, PartialEq)]
pub struct DirectApiHttpRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    auth_headers: Vec<SecretHeader>,
    pub body: Value,
}

impl DirectApiHttpRequest {
    pub(crate) fn mcp(
        url: &str,
        headers: &std::collections::BTreeMap<String, String>,
        body: Value,
    ) -> Self {
        Self {
            url: url.to_owned(),
            headers: vec![
                ("content-type".into(), "application/json".into()),
                (
                    "accept".into(),
                    "application/json, text/event-stream".into(),
                ),
            ],
            auth_headers: headers
                .iter()
                .map(|(name, value)| SecretHeader::new(name, value))
                .collect(),
            body,
        }
    }

    /// Lists the names of attached authentication headers without revealing their values.
    pub fn auth_header_names(&self) -> Vec<&str> {
        self.auth_headers.iter().map(SecretHeader::name).collect()
    }

    /// Returns `true` when an authentication header matching `name` (ASCII case-insensitive) is set.
    pub fn has_auth_header(&self, name: &str) -> bool {
        self.auth_headers
            .iter()
            .any(|header| header.name.eq_ignore_ascii_case(name))
    }

    /// Serializes the JSON request body into UTF-8 bytes.
    pub fn body_bytes(&self) -> Result<Vec<u8>, AgentError> {
        serde_json::to_vec(&self.body).map_err(AgentError::from)
    }

    fn all_header_pairs(&self) -> Vec<(&str, &str)> {
        let mut pairs = Vec::with_capacity(self.headers.len() + self.auth_headers.len());
        for (name, value) in &self.headers {
            pairs.push((name.as_str(), value.as_str()));
        }
        for secret in &self.auth_headers {
            pairs.push((secret.name.as_str(), secret.value.as_str()));
        }
        pairs
    }

    fn carries_credentials(&self) -> bool {
        !self.auth_headers.is_empty()
            || self.headers.iter().any(|(name, _)| {
                name.eq_ignore_ascii_case("authorization")
                    || name.eq_ignore_ascii_case("x-api-key")
                    || name.eq_ignore_ascii_case("x-goog-api-key")
                    || name.eq_ignore_ascii_case("api-key")
            })
    }
}

fn is_loopback_host(host: &Host<String>) -> bool {
    match host {
        Host::Domain(name) => {
            name.eq_ignore_ascii_case("localhost") || name.eq_ignore_ascii_case("localhost.")
        }
        Host::Ipv4(addr) => addr.is_loopback(),
        Host::Ipv6(addr) => addr.is_loopback(),
    }
}

/// Validates a Direct API endpoint URL, rejecting plaintext `http://` when authentication
/// credentials are attached unless the host is loopback (`localhost`, `127.0.0.1`, `[::1]`).
pub fn validate_direct_api_url(
    raw_url: &str,
    has_auth: bool,
) -> Result<(Url, bool, Host<String>), AgentError> {
    let url = Url::parse(raw_url).map_err(|error| AgentError::InvalidSpec {
        message: format!("invalid Direct API URL: {error}"),
    })?;
    let tls = match url.scheme() {
        "http" => false,
        "https" => true,
        scheme => {
            return Err(AgentError::InvalidSpec {
                message: format!("unsupported Direct API URL scheme: {scheme}"),
            });
        }
    };
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AgentError::InvalidSpec {
            message: "Direct API URL must not embed credentials".to_owned(),
        });
    }
    let host = url
        .host()
        .ok_or_else(|| AgentError::InvalidSpec {
            message: "Direct API URL is missing host".to_owned(),
        })?
        .to_owned();
    if !tls && has_auth && !is_loopback_host(&host) {
        return Err(AgentError::InvalidSpec {
            message: format!(
                "plaintext http:// endpoint `{host}` is not allowed when sending authentication credentials; use https:// or a loopback address"
            ),
        });
    }
    Ok((url, tls, host))
}

/// Default environment variable holding the API key for each [`DirectApiProvider`].
pub const fn default_api_key_env(provider: DirectApiProvider) -> &'static str {
    match provider {
        DirectApiProvider::Anthropic => "ANTHROPIC_API_KEY",
        DirectApiProvider::OpenAi => "OPENAI_API_KEY",
        DirectApiProvider::Google => "GEMINI_API_KEY",
        DirectApiProvider::OpenRouter => "OPENROUTER_API_KEY",
        DirectApiProvider::OpenAiCompatible => "OPENAI_COMPATIBLE_API_KEY",
    }
}

/// Only the configured OpenAI-compatible endpoint knows its own model IDs.
pub const fn default_model(provider: DirectApiProvider) -> Option<&'static str> {
    match provider {
        DirectApiProvider::Anthropic => Some("claude-sonnet-4-6"),
        DirectApiProvider::OpenAi => Some("gpt-5.4"),
        DirectApiProvider::Google => Some("gemini-2.5-pro"),
        DirectApiProvider::OpenRouter => Some("anthropic/claude-sonnet-4.6"),
        DirectApiProvider::OpenAiCompatible => None,
    }
}

pub(crate) const SUMMARY_PREF: &str = "directSummaryModel";
const SUMMARY_ENV: &str = "MOMO_DIRECT_SUMMARY_MODEL";

fn summary_id(model: &str) -> Option<&str> {
    if model.starts_with([':', '/'])
        || model.ends_with([':', '/'])
        || model.contains("//")
        || model
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\u{feff}')
    {
        return None;
    }
    crate::agent::concrete_model(model)
}

/// Only the first separator belongs to the route. OpenRouter model IDs
/// themselves can contain both separators (e.g. vendor/model:free).
pub(crate) fn summary_selector(setting: &str) -> Option<(DirectApiProvider, &str)> {
    use DirectApiProvider::*;
    let (owner, id) = crate::fs::order::js_trim(setting).split_once([':', '/'])?;
    let provider = [Anthropic, OpenAi, Google, OpenRouter, OpenAiCompatible]
        .into_iter()
        .find(|p| owner.eq_ignore_ascii_case(BackendId::DirectApi(*p).canonical_name()))?;
    Some((provider, summary_id(id)?))
}

fn summary_model_for(provider: DirectApiProvider, setting: &str) -> Option<&str> {
    let (owner, model) = summary_selector(setting)?;
    (owner == provider).then_some(model)
}

/// A session override historically accepts the provider's raw model ID.
/// App-wide overrides always need a provider and never switch accounts.
fn configured_summary_model(
    provider: DirectApiProvider,
    spec: &SessionSpec,
    process_env: Option<&str>,
    preference: impl FnOnce() -> Option<Value>,
) -> Option<String> {
    if let Some(setting) = spec
        .isolated_env
        .get(SUMMARY_ENV)
        .or_else(|| spec.env.get(SUMMARY_ENV))
    {
        let setting = crate::fs::order::js_trim(setting);
        return match summary_selector(setting) {
            Some((owner, id)) => (owner == provider).then(|| id.to_owned()),
            None => summary_id(setting).map(str::to_owned),
        };
    }
    if let Some(setting) = process_env.filter(|s| !s.trim().is_empty()) {
        return summary_model_for(provider, setting).map(str::to_owned);
    }
    summary_model_for(provider, preference()?.as_str()?).map(str::to_owned)
}

/// Resolves the streaming endpoint URL for `provider` and optional custom `base_url`.
pub fn resolve_endpoint_url(provider: DirectApiProvider, base_url: Option<&str>) -> String {
    let suffix = match provider {
        DirectApiProvider::Anthropic => "/messages",
        DirectApiProvider::OpenAi => "/responses",
        DirectApiProvider::Google
        | DirectApiProvider::OpenRouter
        | DirectApiProvider::OpenAiCompatible => "/chat/completions",
    };
    if let Some(custom) = base_url.map(str::trim).filter(|url| !url.is_empty()) {
        let trimmed = custom.trim_end_matches('/');
        if trimmed.ends_with(suffix) {
            return trimmed.to_owned();
        }
        return format!("{trimmed}{suffix}");
    }
    match provider {
        DirectApiProvider::Anthropic => "https://api.anthropic.com/v1/messages".to_owned(),
        DirectApiProvider::OpenAi => "https://api.openai.com/v1/responses".to_owned(),
        DirectApiProvider::Google => {
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions".to_owned()
        }
        DirectApiProvider::OpenRouter => "https://openrouter.ai/api/v1/chat/completions".to_owned(),
        DirectApiProvider::OpenAiCompatible => {
            "http://127.0.0.1:11434/v1/chat/completions".to_owned()
        }
    }
}

/// Builds a provider-specific SSE streaming HTTP request payload and redacted auth headers.
pub fn build_http_request(
    provider: DirectApiProvider,
    spec: &SessionSpec,
    messages: &[ConversationMessage],
    tools: &[ToolSchema],
    api_key: Option<&str>,
    model_override: Option<&str>,
) -> Result<DirectApiHttpRequest, AgentError> {
    build_http_request_with_sub_provider(
        provider,
        spec,
        messages,
        tools,
        api_key,
        model_override,
        spec.sub_provider.as_deref(),
    )
}

/// Builds a provider-specific SSE streaming HTTP request payload with optional `sub_provider` routing.
pub fn build_http_request_with_sub_provider(
    provider: DirectApiProvider,
    spec: &SessionSpec,
    messages: &[ConversationMessage],
    tools: &[ToolSchema],
    api_key: Option<&str>,
    model_override: Option<&str>,
    sub_provider: Option<&str>,
) -> Result<DirectApiHttpRequest, AgentError> {
    // Standalone calls lack tier metadata. Keep the changing loader last, as
    // Toolset does, and sort the other definitions without touching live tiers.
    fn key(tool: &ToolSchema) -> (bool, &str) {
        (tool.name == "load_tools", &tool.name)
    }
    let mut ordered = std::borrow::Cow::Borrowed(tools);
    if !tools.is_sorted_by(|a, b| key(a) <= key(b)) {
        ordered.to_mut().sort_by(|a, b| key(a).cmp(&key(b)));
    }
    let tools = ordered.as_ref();
    build_request(
        provider,
        spec,
        messages,
        PromptPrefix {
            tools,
            stable_tools: tools.len(),
            system_bytes: spec.system_prompt.as_ref().map_or(0, String::len),
            conversation: false,
        },
        api_key,
        model_override,
        sub_provider,
    )
}

struct PromptPrefix<'a> {
    tools: &'a [ToolSchema],
    stable_tools: usize,
    system_bytes: usize,
    /// The request belongs to a conversation, whose next one sends these messages again.
    conversation: bool,
}

impl Toolset {
    fn prefix(&self, system_bytes: usize) -> PromptPrefix<'_> {
        PromptPrefix {
            tools: &self.schemas,
            stable_tools: self.stable_count,
            system_bytes,
            conversation: true,
        }
    }
}

fn build_request(
    provider: DirectApiProvider,
    spec: &SessionSpec,
    messages: &[ConversationMessage],
    prefix: PromptPrefix<'_>,
    api_key: Option<&str>,
    model_override: Option<&str>,
    sub_provider: Option<&str>,
) -> Result<DirectApiHttpRequest, AgentError> {
    let tools = prefix.tools;
    let projected = image_budget::for_request(messages);
    let messages = projected.as_ref();
    let paired = paired_tool_history(messages);
    let messages = paired.as_deref().unwrap_or(messages);
    let backend = BackendId::DirectApi(provider);
    let clean_key = api_key.map(str::trim).filter(|key| !key.is_empty());
    if clean_key.is_none() && provider != DirectApiProvider::OpenAiCompatible {
        let detail = if let Some(account_id) = spec.account_id.as_deref() {
            format!("missing credentials for registered account `{account_id}`")
        } else {
            format!("missing credentials: register an account for {backend}")
        };
        return Err(AgentError::NotInstalled { backend, detail });
    }

    // Never silently read ambient process environment variables for base URL.
    let env_base_url = resolve_env_base_url_in(provider, |key| {
        spec.isolated_env
            .get(key)
            .or_else(|| spec.env.get(key))
            .cloned()
    });
    let spec_base_url = spec
        .api_config
        .as_ref()
        .and_then(|cfg| cfg.base_url.as_deref())
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(str::to_owned);
    let base_url = if let Some(account_id) = spec.account_id.as_deref() {
        // When an account_id is bound, verify provider & customBaseUrl against the registered
        // account so a rogue spec.api_config.base_url can never exfiltrate credentials.
        if crate::accounts::get_registered_account(account_id).is_some()
            || crate::accounts::is_profile_configured()
        {
            let resolved =
                crate::accounts::resolve_session_isolation(account_id).map_err(|message| {
                    AgentError::InvalidSpec {
                        message: format!("account `{account_id}` invalid: {message}"),
                    }
                })?;
            if resolved.backend != backend {
                return Err(AgentError::InvalidSpec {
                    message: format!(
                        "account `{account_id}` belongs to backend `{}` (expected `{backend}`)",
                        resolved.backend
                    ),
                });
            }
            let norm_spec = crate::accounts::normalize_base_url(spec_base_url.as_deref());
            let norm_acct =
                crate::accounts::normalize_base_url(resolved.custom_base_url.as_deref());
            if let Some(req_url) = norm_spec
                && norm_acct.as_deref() != Some(req_url.as_str())
            {
                return Err(AgentError::InvalidSpec {
                    message: format!(
                        "requested base URL does not match registered account `{account_id}`"
                    ),
                });
            }
            resolved.custom_base_url
        } else {
            spec_base_url.or(env_base_url)
        }
    } else {
        spec_base_url.or(env_base_url)
    };
    let url = resolve_endpoint_url(provider, base_url.as_deref());
    let model = spec
        .effective_model(model_override)
        .or_else(|| default_model(provider));
    let required_model = || {
        model.ok_or_else(|| AgentError::InvalidSpec {
            message: format!("Choose a model for {backend}"),
        })
    };
    let effective_sub_provider = sub_provider.map(str::trim).filter(|s| !s.is_empty());
    let max_tokens = max_output(provider, spec);

    let mut headers = vec![
        ("content-type".to_owned(), "application/json".to_owned()),
        ("accept".to_owned(), "text/event-stream".to_owned()),
    ];
    let mut auth_headers = Vec::new();

    let mut body = match provider {
        DirectApiProvider::Anthropic => {
            let model = required_model()?;
            headers.push((
                "anthropic-version".to_owned(),
                ANTHROPIC_API_VERSION.to_owned(),
            ));
            if let Some(key) = clean_key {
                auth_headers.push(SecretHeader::new("x-api-key", key));
            }
            let resent = prefix.conversation && !spec.ephemeral;
            let mut body = build_anthropic_body(
                model,
                spec.system_prompt.as_deref(),
                messages,
                prefix,
                max_tokens.unwrap_or(DEFAULT_ANTHROPIC_MAX_TOKENS),
            );
            if resent {
                cache_anthropic_messages(&mut body);
            }
            // Fast mode: `speed: "fast"` behind its beta, on the Claude models that serve it (`agent::speed`).
            if spec.speed == SpeedMode::Fast
                && crate::agent::speed::account_claude_fast(
                    spec.account_id.as_deref(),
                    backend,
                    model,
                )
                && let Some(obj) = body.as_object_mut()
            {
                headers.push((
                    "anthropic-beta".to_owned(),
                    ANTHROPIC_FAST_MODE_BETA.to_owned(),
                ));
                obj.insert("speed".to_owned(), json!("fast"));
            }
            body
        }
        DirectApiProvider::OpenAi => {
            if let Some(key) = clean_key {
                auth_headers.push(SecretHeader::new("authorization", format!("Bearer {key}")));
            }
            let mut body = build_openai_responses_body(
                required_model()?,
                spec.system_prompt.as_deref(),
                messages,
                tools,
                max_tokens,
            );
            // Route related turns consistently despite live memory, background
            // notes and discovery. The provider validates the actual prefix.
            // Custom gateways need not support Responses cache routing.
            if prefix.conversation && !spec.ephemeral && base_url.is_none() {
                let account = spec.account_id.as_deref().unwrap_or(&spec.session_id);
                let standing = spec.system_prompt.as_deref().unwrap_or_default();
                let stable = &standing[..prefix.system_bytes];
                body["prompt_cache_key"] = Value::from(crate::sha256_hex(
                    format!("momo:{}:{account}{stable}", account.len()).as_bytes(),
                ));
            }
            insert_service_tier(&mut body, spec.speed.openai_service_tier());
            body
        }
        DirectApiProvider::Google
        | DirectApiProvider::OpenRouter
        | DirectApiProvider::OpenAiCompatible => {
            if provider == DirectApiProvider::OpenRouter {
                headers.push((
                    "http-referer".to_owned(),
                    "https://github.com/seuput-inc/momo".to_owned(),
                ));
                headers.push(("x-title".to_owned(), "Momo".to_owned()));
            }
            if let Some(key) = clean_key {
                auth_headers.push(SecretHeader::new("authorization", format!("Bearer {key}")));
            }
            let mut body = build_chat_completions_body(
                model,
                spec.system_prompt.as_deref(),
                messages,
                tools,
                max_tokens,
            );
            if provider == DirectApiProvider::OpenRouter
                && let Some(sub) = effective_sub_provider
                && !sub.eq_ignore_ascii_case("open_router")
                && !sub.eq_ignore_ascii_case("openrouter")
                && let Some(obj) = body.as_object_mut()
            {
                obj.insert("provider".to_owned(), json!({ "order": [sub] }));
            }
            // OpenRouter passes `service_tier` to its OpenAI- and Google-family upstreams, priority only; a relay
            // takes the OpenAI tiers it reported; Gemini's OpenAI-compatible endpoint has no tier field.
            let tier = match provider {
                DirectApiProvider::OpenRouter => (spec.speed == SpeedMode::Fast
                    && crate::agent::speed::speed_support(
                        backend,
                        required_model()?,
                        effective_sub_provider,
                        None,
                    )
                    .fast)
                    .then_some("priority"),
                DirectApiProvider::OpenAiCompatible => spec.speed.openai_service_tier(),
                _ => None,
            };
            insert_service_tier(&mut body, tier);
            body
        }
    };

    if let Some(level) = &spec.effort {
        match provider {
            DirectApiProvider::Anthropic => body["output_config"]["effort"] = json!(level),
            DirectApiProvider::OpenAi | DirectApiProvider::OpenRouter => {
                body["reasoning"]["effort"] = json!(level)
            }
            DirectApiProvider::Google | DirectApiProvider::OpenAiCompatible => {
                body["reasoning_effort"] = json!(level)
            }
        }
    }
    let request = DirectApiHttpRequest {
        url,
        headers,
        auth_headers,
        body,
    };
    validate_direct_api_url(&request.url, request.carries_credentials())?;
    Ok(request)
}

/// Anthropic's Fast mode beta (`speed: "fast"`), as stock omp's `pi-ai` sends it.
const ANTHROPIC_FAST_MODE_BETA: &str = "fast-mode-2026-02-01";

/// Adds an OpenAI-family `service_tier` to a request body.
fn insert_service_tier(body: &mut Value, tier: Option<&str>) {
    if let Some(tier) = tier
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert("service_tier".to_owned(), json!(tier));
    }
}

fn is_supported_text_mime(mime: &str) -> bool {
    mime.starts_with("text/") || mime == "application/json"
}

fn decode_text_attachment(att: &TurnAttachment) -> Option<String> {
    use base64::Engine as _;
    let raw = att.data_base64.as_deref()?.trim();
    let bytes = base64::engine::general_purpose::STANDARD.decode(raw).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// A user message as a provider's content: the text alone when nothing is attached, else a list of blocks, the
/// text first (a `text_type` block) when there is any, then one block per attachment in order: `image(att, mime,
/// data)` for an image with inline data (`mime` lowercased), a `text_type` block holding a text attachment decoded
/// under its name. Any other attachment is left out.
fn build_user_content(
    msg: &ConversationMessage,
    text_type: &str,
    image: impl Fn(&TurnAttachment, &str, &str) -> Value,
) -> Value {
    if msg.attachments.is_empty() {
        return Value::String(msg.content.clone());
    }
    let text = |text: &str| json!({ "type": text_type, "text": text });
    let mut blocks = Vec::new();
    if !msg.content.is_empty() {
        blocks.push(text(&msg.content));
    }
    for att in &msg.attachments {
        let mime = att.mime_type.trim().to_ascii_lowercase();
        if mime.starts_with("image/") {
            match att.data_base64.as_deref() {
                Some(data) if !data.trim().is_empty() => blocks.push(image(att, &mime, data)),
                None => blocks.push(text(&image_budget::image_reference(&att.name, None))),
                _ => {}
            }
        } else if is_supported_text_mime(&mime)
            && let Some(decoded) = decode_text_attachment(att)
        {
            blocks.push(text(&format!("[Attachment: {}]\n{}", att.name, decoded)));
        }
    }
    Value::Array(blocks)
}

fn build_anthropic_user_content(msg: &ConversationMessage) -> Value {
    build_user_content(msg, "text", |att, _, _| {
        crate::agent::attachments::anthropic_image(att)
    })
}

fn build_openai_responses_user_content(msg: &ConversationMessage) -> Value {
    build_user_content(msg, "input_text", |_, mime, data| {
        json!({
            "type": "input_image",
            "image_url": format!("data:{mime};base64,{data}"),
        })
    })
}

fn build_chat_completions_user_content(msg: &ConversationMessage) -> Value {
    build_user_content(msg, "text", |_, mime, data| {
        json!({
            "type": "image_url",
            "image_url": { "url": format!("data:{mime};base64,{data}") },
        })
    })
}

fn build_anthropic_body(
    model: &str,
    system_prompt: Option<&str>,
    messages: &[ConversationMessage],
    prefix: PromptPrefix<'_>,
    max_tokens: u32,
) -> Value {
    let mut obj = Map::new();
    obj.insert("model".to_owned(), Value::String(model.to_owned()));
    obj.insert("max_tokens".to_owned(), Value::from(max_tokens));
    obj.insert("stream".to_owned(), Value::Bool(true));
    if let Some(system) = system_prompt.filter(|s| !s.is_empty()) {
        let (standing, dynamic) = system.split_at(prefix.system_bytes);
        let mut blocks = Vec::new();
        if !standing.is_empty() {
            blocks.push(
                json!({"type":"text", "text":standing, "cache_control":{"type":"ephemeral"}}),
            );
        }
        if !dynamic.is_empty() {
            let text = dynamic.strip_prefix("\n\n").unwrap_or(dynamic);
            if !text.is_empty() {
                blocks.push(json!({"type":"text", "text":text}));
            }
        }
        if !blocks.is_empty() {
            obj.insert("system".to_owned(), Value::Array(blocks));
        }
    }

    let mut msg_values: Vec<Value> = Vec::new();
    let mut pending_tool_results: Vec<Value> = Vec::new();

    let flush_tool_results = |pending: &mut Vec<Value>, out: &mut Vec<Value>| {
        if !pending.is_empty() {
            out.push(json!({
                "role": "user",
                "content": std::mem::take(pending),
            }));
        }
    };

    for msg in messages {
        match msg.role {
            ConversationRole::Tool => {
                let mut block = Map::new();
                block.insert("type".to_owned(), Value::String("tool_result".to_owned()));
                block.insert(
                    "tool_use_id".to_owned(),
                    Value::String(msg.tool_call_id.clone().unwrap_or_default()),
                );
                block.insert("content".to_owned(), Value::String(msg.content.clone()));
                if msg.is_error {
                    block.insert("is_error".to_owned(), Value::Bool(true));
                }
                pending_tool_results.push(Value::Object(block));
            }
            ConversationRole::User => {
                flush_tool_results(&mut pending_tool_results, &mut msg_values);
                msg_values.push(json!({
                    "role": "user",
                    "content": build_anthropic_user_content(msg),
                }));
            }
            ConversationRole::Assistant => {
                flush_tool_results(&mut pending_tool_results, &mut msg_values);
                if msg.tool_calls.is_empty() {
                    msg_values.push(json!({
                        "role": "assistant",
                        "content": msg.content,
                    }));
                } else {
                    let mut blocks = Vec::new();
                    if !msg.content.is_empty() {
                        blocks.push(json!({ "type": "text", "text": msg.content }));
                    }
                    for tc in &msg.tool_calls {
                        blocks.push(json!({
                            "type": "tool_use",
                            "id": tc.call_id,
                            "name": tc.name,
                            "input": tc.arguments,
                        }));
                    }
                    msg_values.push(json!({
                        "role": "assistant",
                        "content": blocks,
                    }));
                }
            }
        }
    }
    flush_tool_results(&mut pending_tool_results, &mut msg_values);

    obj.insert("messages".to_owned(), Value::Array(msg_values));
    if !prefix.tools.is_empty() {
        let mut tool_values: Vec<Value> = prefix
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": tool.input_schema,
                })
            })
            .collect();
        // Anthropic hashes tools before system. Keep this breakpoint even
        // when an optional schema or load_tools changes later in the list.
        if prefix.stable_tools > 0 {
            tool_values[prefix.stable_tools - 1]["cache_control"] = json!({"type":"ephemeral"});
        }
        obj.insert("tools".to_owned(), Value::Array(tool_values));
    }
    Value::Object(obj)
}

/// Marks the last two messages the provider answers to as cache breakpoints, the two that tools and instructions leave
/// of its four. Without one every round pays for the whole conversation again. The next round reads the last mark, and
/// the one before covers a batch of results longer than the 20 blocks a lookup goes back.
fn cache_anthropic_messages(body: &mut Value) {
    let Some(messages) = body["messages"].as_array_mut() else {
        return;
    };
    let asked = messages.iter_mut().rev().filter(|m| m["role"] == "user");
    for message in asked.take(2) {
        let content = &mut message["content"];
        if let Some(text) = content.as_str() {
            *content = json!([{ "type": "text", "text": text }]);
        }
        // An empty text block may carry no mark.
        if let Some(block) = content.as_array_mut().and_then(|blocks| blocks.last_mut())
            && block["text"] != ""
        {
            block["cache_control"] = json!({ "type": "ephemeral" });
        }
    }
}

fn build_openai_responses_body(
    model: &str,
    system_prompt: Option<&str>,
    messages: &[ConversationMessage],
    tools: &[ToolSchema],
    max_output_tokens: Option<u32>,
) -> Value {
    let mut obj = Map::new();
    obj.insert("model".to_owned(), Value::String(model.to_owned()));
    obj.insert("stream".to_owned(), Value::Bool(true));
    if let Some(system) = system_prompt.filter(|s| !s.is_empty()) {
        obj.insert("instructions".to_owned(), Value::String(system.to_owned()));
    }
    if let Some(max) = max_output_tokens {
        obj.insert("max_output_tokens".to_owned(), Value::from(max));
    }
    let mut input_values = Vec::new();
    for msg in messages {
        match msg.role {
            ConversationRole::User => {
                input_values.push(json!({
                    "role": "user",
                    "content": build_openai_responses_user_content(msg),
                }));
            }
            ConversationRole::Assistant => {
                if !msg.content.is_empty() || msg.tool_calls.is_empty() {
                    input_values.push(json!({
                        "role": "assistant",
                        "content": msg.content,
                    }));
                }
                for tc in &msg.tool_calls {
                    let args_str =
                        serde_json::to_string(&tc.arguments).unwrap_or_else(|_| "{}".to_owned());
                    input_values.push(json!({
                        "type": "function_call",
                        "call_id": tc.call_id,
                        "name": tc.name,
                        "arguments": args_str,
                    }));
                }
            }
            ConversationRole::Tool => {
                input_values.push(json!({
                    "type": "function_call_output",
                    "call_id": msg.tool_call_id.clone().unwrap_or_default(),
                    "output": msg.content,
                }));
            }
        }
    }
    obj.insert("input".to_owned(), Value::Array(input_values));
    if !tools.is_empty() {
        let tool_values: Vec<Value> = tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.input_schema,
                })
            })
            .collect();
        obj.insert("tools".to_owned(), Value::Array(tool_values));
    }
    Value::Object(obj)
}

fn build_chat_completions_body(
    model: Option<&str>,
    system_prompt: Option<&str>,
    messages: &[ConversationMessage],
    tools: &[ToolSchema],
    max_tokens: Option<u32>,
) -> Value {
    let mut obj = Map::new();
    if let Some(model) = model {
        obj.insert("model".to_owned(), Value::String(model.to_owned()));
    }
    obj.insert("stream".to_owned(), Value::Bool(true));
    obj.insert(
        "stream_options".to_owned(),
        json!({ "include_usage": true }),
    );
    if let Some(max) = max_tokens {
        obj.insert("max_tokens".to_owned(), Value::from(max));
    }
    let mut msg_values = Vec::with_capacity(messages.len() + 1);
    if let Some(system) = system_prompt.filter(|s| !s.is_empty()) {
        msg_values.push(json!({ "role": "system", "content": system }));
    }
    for msg in messages {
        match msg.role {
            ConversationRole::User => {
                msg_values.push(json!({
                    "role": "user",
                    "content": build_chat_completions_user_content(msg),
                }));
            }
            ConversationRole::Assistant => {
                if msg.tool_calls.is_empty() {
                    msg_values.push(json!({
                        "role": "assistant",
                        "content": msg.content,
                    }));
                } else {
                    let content_val = if msg.content.is_empty() {
                        Value::Null
                    } else {
                        Value::String(msg.content.clone())
                    };
                    let tool_calls: Vec<Value> = msg
                        .tool_calls
                        .iter()
                        .map(|tc| {
                            let args_str = serde_json::to_string(&tc.arguments)
                                .unwrap_or_else(|_| "{}".to_owned());
                            json!({
                                "id": tc.call_id,
                                "type": "function",
                                "function": {
                                    "name": tc.name,
                                    "arguments": args_str,
                                }
                            })
                        })
                        .collect();
                    msg_values.push(json!({
                        "role": "assistant",
                        "content": content_val,
                        "tool_calls": tool_calls,
                    }));
                }
            }
            ConversationRole::Tool => {
                let mut item = Map::new();
                item.insert("role".to_owned(), Value::String("tool".to_owned()));
                item.insert(
                    "tool_call_id".to_owned(),
                    Value::String(msg.tool_call_id.clone().unwrap_or_default()),
                );
                if let Some(name) = &msg.tool_name {
                    item.insert("name".to_owned(), Value::String(name.clone()));
                }
                item.insert("content".to_owned(), Value::String(msg.content.clone()));
                msg_values.push(Value::Object(item));
            }
        }
    }
    obj.insert("messages".to_owned(), Value::Array(msg_values));
    if !tools.is_empty() {
        let tool_values: Vec<Value> = tools
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.input_schema,
                    }
                })
            })
            .collect();
        obj.insert("tools".to_owned(), Value::Array(tool_values));
    }
    Value::Object(obj)
}

/// Summary of one streamed LLM round returned by [`SseTransport::stream_round`].
#[derive(Debug, Clone, PartialEq)]
pub struct RoundOutcome {
    pub assistant_text: String,
    pub tool_calls: Vec<RecordedToolCall>,
    pub usage: Vec<TokenUsage>,
    pub finish_reason: TurnFinishReason,
    pub terminal_event: Option<AgentEvent>,
}

struct PendingToolCall {
    name: String,
    raw_args: String,
    initial_args: Option<Value>,
    already_executed: bool,
}

/// Accumulates normalized events for one streaming model round, collecting tool call arguments and
/// holding back `TurnFinished` until the outer tool loop knows whether another round will run.
pub struct RoundCollector {
    round: u32,
    assistant_text: String,
    tool_order: Vec<String>,
    pending_tools: HashMap<String, PendingToolCall>,
    usage: Vec<TokenUsage>,
    finish_reason: TurnFinishReason,
    terminal_event: Option<AgentEvent>,
}

impl RoundCollector {
    pub fn new(round: u32) -> Self {
        Self {
            round,
            assistant_text: String::new(),
            tool_order: Vec::new(),
            pending_tools: HashMap::new(),
            usage: Vec::new(),
            finish_reason: TurnFinishReason::Completed,
            terminal_event: None,
        }
    }

    /// Processes one event from [`DirectSseParser`], forwarding streaming deltas to `tx` and
    /// returning `false` if the receiver has closed.
    pub async fn accept(&mut self, event: AgentEvent, tx: &mpsc::Sender<AgentEvent>) -> bool {
        match &event {
            AgentEvent::TurnStarted { .. } => {
                if self.round > 0 {
                    return true;
                }
            }
            AgentEvent::TextDelta { text, .. } => {
                self.assistant_text.push_str(text);
            }
            AgentEvent::ToolCallStarted {
                call_id,
                name,
                arguments,
            } => {
                if !self.pending_tools.contains_key(call_id) {
                    self.tool_order.push(call_id.clone());
                }
                self.pending_tools.insert(
                    call_id.clone(),
                    PendingToolCall {
                        name: name.clone(),
                        raw_args: String::new(),
                        initial_args: arguments.as_deref().cloned(),
                        already_executed: false,
                    },
                );
            }
            AgentEvent::ToolCallDelta {
                call_id,
                arguments_delta: Some(delta),
                ..
            } => {
                if let Some(pending) = self.pending_tools.get_mut(call_id) {
                    pending.raw_args.push_str(delta);
                }
            }
            AgentEvent::ToolCallFinished {
                call_id, output, ..
            } => {
                if let Some(pending) = self.pending_tools.get_mut(call_id) {
                    if output.is_some() {
                        pending.already_executed = true;
                    } else {
                        // Tool call argument assembly finished without local execution output yet:
                        // defer emitting ToolCallFinished until ToolExecutor runs.
                        return true;
                    }
                }
            }
            AgentEvent::Usage { usage } => {
                if !usage.is_empty() {
                    self.usage.push(usage.clone());
                }
            }
            AgentEvent::TurnFinished { reason, .. } => {
                self.finish_reason = *reason;
                self.terminal_event = Some(event);
                return true;
            }
            _ => {}
        }
        tx.send(event).await.is_ok()
    }

    pub fn into_outcome(mut self) -> RoundOutcome {
        let mut tool_calls = Vec::new();
        // A failed stream may have announced a tool before the provider rejected the
        // request. Never execute partial arguments or mask the failure with another round.
        if self.finish_reason == TurnFinishReason::Error {
            self.tool_order.clear();
        }
        for call_id in self.tool_order {
            let Some(pending) = self.pending_tools.remove(&call_id) else {
                continue;
            };
            if pending.already_executed {
                continue;
            }
            let arguments = if !pending.raw_args.trim().is_empty() {
                serde_json::from_str::<Value>(&pending.raw_args)
                    .unwrap_or_else(|_| json!({ "_raw": pending.raw_args }))
            } else {
                pending.initial_args.unwrap_or_else(|| json!({}))
            };
            tool_calls.push(RecordedToolCall {
                call_id,
                name: pending.name,
                arguments,
            });
        }
        RoundOutcome {
            assistant_text: self.assistant_text,
            tool_calls,
            usage: self.usage,
            finish_reason: self.finish_reason,
            terminal_event: self.terminal_event,
        }
    }
}

/// How long a provider's failed reply says to wait before trying again, in ms: its `retry-after-ms` header, else its
/// `Retry-After` (delay-seconds, or an HTTP-date counted from now). `None` when it says neither.
fn retry_after_header_ms(headers: &hyper::HeaderMap) -> Option<u64> {
    retry_after_header_ms_at(headers, now_unix_ms())
}

/// [`retry_after_header_ms`] at `now_ms`: a date already past is no wait.
fn retry_after_header_ms_at(headers: &hyper::HeaderMap, now_ms: u64) -> Option<u64> {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
    };
    let number = |value: &str| {
        value
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite() && *value >= 0.0)
    };
    header("retry-after-ms")
        .and_then(number)
        .or_else(|| {
            let value = header("retry-after")?;
            number(value)
                .map(|seconds| seconds * 1000.0)
                .or_else(|| http_date_ms(value).map(|at| at.saturating_sub(now_ms) as f64))
        })
        .map(|ms| ms.round() as u64)
}

/// The instant (Unix ms) of an RFC 7231 IMF-fixdate (`Fri, 04 Dec 2026 12:34:56 GMT`), the HTTP-date form servers
/// send; `None` for anything else.
fn http_date_ms(value: &str) -> Option<u64> {
    let (_weekday, rest) = value.split_once(", ")?;
    let fields: Vec<&str> = rest.split(' ').collect();
    let [day, month, year, clock, "GMT"] = fields.as_slice() else {
        return None;
    };
    let digits = |text: &str, len: usize| {
        (text.len() == len && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse::<i64>().ok())
            .flatten()
    };
    let (day, year) = (digits(day, 2)?, digits(year, 4)?);
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|name| name == month)? as i64
        + 1;
    let clock: Vec<&str> = clock.split(':').collect();
    let [hour, minute, second] = clock.as_slice() else {
        return None;
    };
    let (hour, minute, second) = (digits(hour, 2)?, digits(minute, 2)?, digits(second, 2)?);
    if !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    // Days since 1970-01-01 (Howard Hinnant's `days_from_civil`).
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let of_era = shifted - era * 400;
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468;
    u64::try_from(((days * 24 + hour) * 60 + minute) * 60 + second)
        .ok()
        .map(|secs| secs * 1000)
}

/// The error a provider's non-success HTTP reply becomes. A wait the reply named rides in the message as
/// `retry-after-ms=<n>`, stock's own hint (`resume::retry_after_ms` reads it back), so the tab's state can say how long the provider
/// asked to wait. Momo never retries a direct API request by itself: `retryable` says only that trying again later
/// is safe.
pub fn provider_http_error(status: u16, detail: &str, retry_after_ms: Option<u64>) -> AgentError {
    let mut message = if detail.is_empty() {
        format!("HTTP {status}")
    } else {
        detail.to_owned()
    };
    if let Some(ms) = retry_after_ms {
        message.push_str(&format!(" retry-after-ms={ms}"));
    }
    AgentError::Provider {
        status: Some(status),
        message,
        retryable: status == 429 || status >= 500,
    }
}

/// What a tool call of a turn that ended before its result was recorded says in place of a result.
pub const CANCELLED_TOOL_RESULT: &str = "Cancelled: the turn was stopped before this tool call's result was recorded. It was not run again.";
const STEERED_TOOL_RESULT: &str = "Interrupted by a new user message. This call may have had side effects. Check before retrying.";
/// What a tool call says in place of a result when its turn ended another way (an error, the round limit) first.
pub const UNANSWERED_TOOL_RESULT: &str =
    "No result: the turn ended before this tool call's result was recorded. It was not run again.";

/// The tool calls in `messages` that no later tool result answers, in the order they were made.
fn unanswered_tool_calls(messages: &[ConversationMessage]) -> Vec<(String, String)> {
    let answered: std::collections::HashSet<&str> = messages
        .iter()
        .filter(|m| m.role == ConversationRole::Tool)
        .filter_map(|m| m.tool_call_id.as_deref())
        .collect();
    let mut out: Vec<(String, String)> = Vec::new();
    for message in messages {
        if message.role != ConversationRole::Assistant {
            continue;
        }
        for call in &message.tool_calls {
            if !answered.contains(call.call_id.as_str())
                && !out.iter().any(|(id, _)| *id == call.call_id)
            {
                out.push((call.call_id.clone(), call.name.clone()));
            }
        }
    }
    out
}

/// Whether every tool call of `messages` has its result in the tool results right after its assistant message, the
/// adjacency a provider requires (`tool_use` then its `tool_result`, nothing between).
fn tool_results_adjacent(messages: &[ConversationMessage]) -> bool {
    messages.iter().enumerate().all(|(index, message)| {
        if message.role != ConversationRole::Assistant || message.tool_calls.is_empty() {
            return true;
        }
        let following: std::collections::HashSet<&str> = messages[index + 1..]
            .iter()
            .take_while(|next| next.role == ConversationRole::Tool)
            .filter_map(|next| next.tool_call_id.as_deref())
            .collect();
        message
            .tool_calls
            .iter()
            .all(|call| following.contains(call.call_id.as_str()))
    })
}

/// `messages` with every tool call answered right after its assistant message, `None` when each already is. A
/// result recorded later (a message steered in while the tool ran, then the tool's result or the stop's cancelled
/// one) moves up to its call; a call with no result at all (a journal an older Momo left) gets
/// [`UNANSWERED_TOOL_RESULT`]. A request never sends a `tool_use` without its `tool_result` right after it (a
/// provider rejects it); the messages between keep their order after the results.
fn paired_tool_history(messages: &[ConversationMessage]) -> Option<Vec<ConversationMessage>> {
    if tool_results_adjacent(messages) {
        return None;
    }
    let mut moved = vec![false; messages.len()];
    let mut out = Vec::with_capacity(messages.len() + 1);
    for (index, message) in messages.iter().enumerate() {
        if moved[index] {
            continue;
        }
        out.push(message.clone());
        if message.role != ConversationRole::Assistant {
            continue;
        }
        for call in &message.tool_calls {
            let result = (index + 1..messages.len()).find(|&at| {
                !moved[at]
                    && messages[at].role == ConversationRole::Tool
                    && messages[at].tool_call_id.as_deref() == Some(call.call_id.as_str())
            });
            match result {
                Some(at) => {
                    moved[at] = true;
                    out.push(messages[at].clone());
                }
                None => out.push(ConversationMessage::tool_result(
                    call.call_id.clone(),
                    call.name.clone(),
                    UNANSWERED_TOOL_RESULT,
                    true,
                )),
            }
        }
    }
    Some(out)
}

/// Pluggable SSE round transport used by [`DirectApiAdapter`] (defaults to [`HyperSseTransport`]).
pub trait SseTransport: Send + Sync {
    fn stream_round<'a>(
        &'a self,
        provider: DirectApiProvider,
        request: &'a DirectApiHttpRequest,
        round: u32,
        tx: &'a mpsc::Sender<AgentEvent>,
    ) -> BoxFuture<'a, Result<RoundOutcome, AgentError>>;
}

/// Production [`SseTransport`] backed by `momo-core`'s `hyper` 1 + `tokio-rustls` client.
#[derive(Debug, Default)]
pub struct HyperSseTransport;

impl SseTransport for HyperSseTransport {
    fn stream_round<'a>(
        &'a self,
        provider: DirectApiProvider,
        request: &'a DirectApiHttpRequest,
        round: u32,
        tx: &'a mpsc::Sender<AgentEvent>,
    ) -> BoxFuture<'a, Result<RoundOutcome, AgentError>> {
        Box::pin(async move {
            let mut parser = DirectSseParser::new(provider);
            stream_http_sse(request, &mut parser, round, tx).await
        })
    }
}

/// A response being read. Its provider bills the prompt from the first event on, while the parser holds the count until
/// the response settles it. A Stop, a steer or a lost connection drops the read wherever it waits, so what is held then
/// goes out here, into a place in the queue that was kept from the start.
struct MeteredStream<'p> {
    parser: &'p mut DirectSseParser,
    slot: Option<mpsc::OwnedPermit<AgentEvent>>,
}

impl<'p> MeteredStream<'p> {
    async fn new(parser: &'p mut DirectSseParser, tx: &mpsc::Sender<AgentEvent>) -> Self {
        let slot = tx.clone().reserve_owned().await.ok();
        Self { parser, slot }
    }
}

impl Drop for MeteredStream<'_> {
    fn drop(&mut self) {
        if let Some(usage) = self.parser.take_held_usage()
            && let Some(slot) = self.slot.take()
        {
            slot.send(AgentEvent::Usage { usage });
        }
    }
}

/// Drives raw SSE byte chunks through [`DirectSseParser`] and [`RoundCollector`], returning the
/// full [`RoundOutcome`] including assembled tool calls.
pub async fn drive_sse_round<I>(
    chunks: I,
    parser: &mut DirectSseParser,
    round: u32,
    tx: &mpsc::Sender<AgentEvent>,
) -> Result<RoundOutcome, AgentError>
where
    I: IntoIterator<Item = Vec<u8>>,
{
    let stream = MeteredStream::new(parser, tx).await;
    let mut collector = RoundCollector::new(round);
    for chunk in chunks {
        for event in stream.parser.feed_bytes(&chunk)? {
            if !collector.accept(event, tx).await {
                return Ok(collector.into_outcome());
            }
        }
    }
    for event in stream.parser.finish()? {
        if !collector.accept(event, tx).await {
            break;
        }
    }
    Ok(collector.into_outcome())
}

/// Feeds an iterator of raw SSE byte chunks through [`DirectSseParser`] into `tx`, returning the
/// concatenated assistant text emitted during the turn.
pub async fn drive_sse_byte_chunks<I>(
    chunks: I,
    parser: &mut DirectSseParser,
    tx: &mpsc::Sender<AgentEvent>,
) -> Result<String, AgentError>
where
    I: IntoIterator<Item = Vec<u8>>,
{
    let mut assistant_text = String::new();
    for chunk in chunks {
        let events = parser.feed_bytes(&chunk)?;
        for event in events {
            if let AgentEvent::TextDelta { text, .. } = &event {
                assistant_text.push_str(text);
            }
            if tx.send(event).await.is_err() {
                return Ok(assistant_text);
            }
        }
    }
    for event in parser.finish()? {
        if let AgentEvent::TextDelta { text, .. } = &event {
            assistant_text.push_str(text);
        }
        if tx.send(event).await.is_err() {
            break;
        }
    }
    Ok(assistant_text)
}

trait StreamIo: AsyncRead + AsyncWrite + Send + Unpin + 'static {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin + 'static> StreamIo for T {}

async fn stream_http_sse(
    request: &DirectApiHttpRequest,
    parser: &mut DirectSseParser,
    round: u32,
    tx: &mpsc::Sender<AgentEvent>,
) -> Result<RoundOutcome, AgentError> {
    let response = post_json(request).await?;
    let status = response.status();
    let retry_after = retry_after_header_ms(response.headers());
    let mut body = response.into_body();
    if !status.is_success() {
        let mut raw_err = Vec::new();
        while let Some(frame_result) = body.frame().await {
            let Ok(frame) = frame_result else {
                break;
            };
            if let Ok(chunk) = frame.into_data() {
                let remaining = MAX_ERROR_BODY_BYTES.saturating_sub(raw_err.len());
                if remaining == 0 {
                    break;
                }
                let take = chunk.len().min(remaining);
                raw_err.extend_from_slice(&chunk[..take]);
            }
        }
        let detail = String::from_utf8_lossy(&raw_err).trim().to_owned();
        return Err(provider_http_error(status.as_u16(), &detail, retry_after));
    }

    let stream = MeteredStream::new(parser, tx).await;
    let mut collector = RoundCollector::new(round);
    while let Some(frame_result) = body.frame().await {
        let frame = frame_result.map_err(|error| AgentError::Transport {
            message: format!("SSE stream read failed: {error}"),
        })?;
        let Ok(chunk) = frame.into_data() else {
            continue;
        };
        for event in stream.parser.feed_bytes(&chunk)? {
            if !collector.accept(event, tx).await {
                return Ok(collector.into_outcome());
            }
        }
    }
    for event in stream.parser.finish()? {
        if !collector.accept(event, tx).await {
            break;
        }
    }
    Ok(collector.into_outcome())
}

/// One POST, never following a redirect with the caller's credentials. Shared with
/// the streamable HTTP MCP client, whose headers are independent of the provider.
pub(crate) async fn post_json(
    request: &DirectApiHttpRequest,
) -> Result<hyper::Response<hyper::body::Incoming>, AgentError> {
    send_http(request, hyper::Method::POST).await
}

/// Legacy MCP SSE transport opens its response stream before sending any JSON.
pub(crate) async fn mcp_event_stream(
    url: &str,
    headers: &std::collections::BTreeMap<String, String>,
) -> Result<hyper::Response<hyper::body::Incoming>, AgentError> {
    let mut request = DirectApiHttpRequest::mcp(url, headers, Value::Null);
    request.headers = vec![("accept".into(), "text/event-stream".into())];
    send_http(&request, hyper::Method::GET).await
}

async fn send_http(
    request: &DirectApiHttpRequest,
    method: hyper::Method,
) -> Result<hyper::Response<hyper::body::Incoming>, AgentError> {
    let (url, tls, host) = validate_direct_api_url(&request.url, request.carries_credentials())?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| AgentError::InvalidSpec {
            message: "Direct API URL is missing port".to_owned(),
        })?;
    let authority = url[Position::BeforeHost..Position::AfterPort].to_owned();
    let path = url[Position::BeforePath..Position::AfterQuery].to_owned();

    let body_bytes = if method == hyper::Method::GET {
        Vec::new()
    } else {
        request.body_bytes()?
    };
    let mut builder = hyper::Request::builder()
        .method(method)
        .uri(path.as_str())
        .header("host", authority.as_str())
        .header("connection", "close");

    for (name, value) in request.all_header_pairs() {
        if !value
            .bytes()
            .all(|byte| byte == b'\t' || (0x20..0x7f).contains(&byte))
        {
            return Err(AgentError::InvalidSpec {
                message: format!("header `{name}` contains invalid HTTP characters"),
            });
        }
        builder = builder.header(name, value);
    }

    let http_req = builder
        .body(Full::new(Bytes::from(body_bytes)))
        .map_err(|error| AgentError::InvalidSpec {
            message: format!("failed to build HTTP request: {error}"),
        })?;

    let tcp = match &host {
        Host::Domain(name) => TcpStream::connect((name.as_str(), port)).await,
        Host::Ipv4(addr) => TcpStream::connect((*addr, port)).await,
        Host::Ipv6(addr) => TcpStream::connect((*addr, port)).await,
    }
    .map_err(|error| AgentError::Transport {
        message: format!("failed to connect to {authority}: {error}"),
    })?;
    let _ = tcp.set_nodelay(true);

    let stream: Box<dyn StreamIo> = if tls {
        let tls_cfg = machine_tls().map_err(|failure| AgentError::Transport {
            message: format!("TLS setup failed: {failure:?}"),
        })?;
        let server_name = match &host {
            Host::Domain(name) => {
                ServerName::try_from(name.clone()).map_err(|_| AgentError::InvalidSpec {
                    message: format!("invalid TLS server name: {name}"),
                })?
            }
            Host::Ipv4(addr) => ServerName::from(IpAddr::V4(*addr)),
            Host::Ipv6(addr) => ServerName::from(IpAddr::V6(*addr)),
        };
        let tls_stream = TlsConnector::from(tls_cfg)
            .connect(server_name, tcp)
            .await
            .map_err(|error| AgentError::Transport {
                message: format!("TLS handshake failed: {error}"),
            })?;
        Box::new(tls_stream)
    } else {
        Box::new(tcp)
    };

    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|error| AgentError::Transport {
            message: format!("HTTP/1.1 handshake failed: {error}"),
        })?;
    tokio::spawn(async move {
        let _ = connection.await;
    });

    let response = sender
        .send_request(http_req)
        .await
        .map_err(|error| AgentError::Transport {
            message: format!("HTTP request failed: {error}"),
        })?;

    Ok(response)
}

fn is_read_only_tool(name: &str) -> bool {
    matches!(name, "read_file" | "list_dir" | "grep" | "glob")
}

fn classify_tool_approval_kind(name: &str) -> ApprovalKind {
    match name {
        "run_command" | "bash" | "shell" | "exec" => ApprovalKind::CommandExecution,
        "write_file" | "edit_file" | "apply_patch" | "delete_file" | "patch_file" => {
            ApprovalKind::FileEdit
        }
        _ => ApprovalKind::ToolExecution,
    }
}

fn policy_denied_tool_result(policy: &str, code: &str, tool: &str, message: String) -> String {
    json!({
        "error": code,
        "policy": policy,
        "tool": tool,
        "message": message,
    })
    .to_string()
}

// Only retry a rejected HTTP request, before *any* stream event. Replaying an
// interrupted stream could duplicate output or repeat a tool with side effects.
fn retry_delay(error: &AgentError, attempt: u32) -> Option<u64> {
    let AgentError::Provider {
        status: Some(429 | 500..=599),
        message,
        retryable: true,
    } = error
    else {
        return None;
    };
    if attempt >= 3 || direct_turn_error_code(error) == "account_quota_exhausted" {
        return None;
    }
    let delay = message
        .rsplit_once("retry-after-ms=")
        .and_then(|(_, n)| n.parse().ok())
        .unwrap_or(1000_u64 << attempt);
    // A longer hold belongs to the outer scheduler. Never retry earlier than requested.
    (delay <= 120_000).then_some(delay)
}

struct RoundBudget {
    limit: u32,
    adaptive: bool,
    progress: std::collections::HashSet<u64>,
    last_failure: Option<u64>,
    repeats: u32,
}

impl RoundBudget {
    fn new(limit: Option<u32>) -> Self {
        Self {
            limit: limit.unwrap_or(DEFAULT_MAX_TOOL_ROUNDS).max(1),
            adaptive: limit.is_none(),
            progress: Default::default(),
            last_failure: None,
            repeats: 0,
        }
    }

    fn observe(&mut self, call: &RecordedToolCall, output: &str, failed: bool) {
        use std::hash::{Hash, Hasher};
        let mut hash = std::hash::DefaultHasher::new();
        call.name.hash(&mut hash);
        output.hash(&mut hash);
        if failed {
            let key = hash.finish();
            self.repeats = if self.last_failure == Some(key) {
                self.repeats + 1
            } else {
                1
            };
            self.last_failure = Some(key);
        } else {
            self.last_failure = None;
            self.repeats = 0;
            call.arguments.hash(&mut hash);
            if self.adaptive && self.progress.insert(hash.finish()) {
                self.limit = (self.limit + 1).min(128);
            }
        }
    }
}

// Only adjacent local reads overlap. Hold results in provider order so journal
// replay and every tool_use/tool_result pair are independent of task timing.
#[derive(Default)]
struct ReadBatch {
    tasks: tokio::task::JoinSet<(usize, Result<ToolExecutionResult, AgentError>)>,
    calls: Vec<(RecordedToolCall, Option<ToolExecutionResult>)>,
}

impl ReadBatch {
    fn start(&mut self, executor: Arc<dyn ToolExecutor>, invocation: ToolInvocation) {
        let index = self.calls.len();
        self.tasks
            .spawn(async move { (index, executor.execute(invocation).await) });
    }

    async fn finish(&mut self) {
        while let Some(result) = self.tasks.join_next().await {
            if let Ok((index, result)) = result {
                self.calls[index].1 = Some(result.unwrap_or_else(|err| ToolExecutionResult {
                    output: err.to_string(),
                    is_error: true,
                }));
            }
        }
    }
}

type TaggedEvent = (Option<u64>, AgentEvent);

#[derive(Clone)]
struct DirectEvents {
    tx: mpsc::Sender<TaggedEvent>,
    draining: watch::Sender<bool>,
}

impl DirectEvents {
    /// Preserve backpressure during a live turn. A retiring lane can already have stopped
    /// reading, so a full queue must release the producer before shutdown joins the turn.
    async fn reserve(&self) -> Result<mpsc::Permit<'_, TaggedEvent>, ()> {
        match self.tx.try_reserve() {
            Ok(slot) => return Ok(slot),
            Err(mpsc::error::TrySendError::Closed(_)) => return Err(()),
            Err(mpsc::error::TrySendError::Full(_)) => {}
        }
        let mut draining = self.draining.subscribe();
        tokio::select! {
            biased;
            result = self.tx.reserve() => result.map_err(|_| ()),
            _ = draining.wait_for(|draining| *draining) => Err(()),
        }
    }

    async fn send(&self, event: TaggedEvent) -> Result<(), ()> {
        self.reserve().await?.send(event);
        Ok(())
    }
}

async fn report_state(tx: &DirectEvents, turn_gen: Option<u64>, detail: Option<&str>) {
    let _ = tx
        .send((
            turn_gen,
            AgentEvent::SessionStateChanged {
                state: SessionLifecycleState::Running,
                detail: detail.map(str::to_owned),
            },
        ))
        .await;
}

/// A compaction that is worked out and not yet done.
struct Shortened<'a> {
    next: ContextProjection,
    /// What it leaves, where that is less than before.
    left: Option<u64>,
    /// Where its news goes. `None` once nobody listens.
    slots: Option<mpsc::PermitIterator<'a, TaggedEvent>>,
}

struct RoundEffort {
    level: Option<String>,
    auto: Option<(Adaptive, Vec<String>)>,
}

impl RoundEffort {
    fn new(input: &TurnInput) -> Self {
        let auto = input
            .effort
            .as_deref()
            .filter(|_| !input.auto_levels.is_empty())
            .map(|initial| (Adaptive::new(initial), input.auto_levels.clone()));
        Self {
            level: input.effort.clone(),
            auto,
        }
    }
}

#[derive(Default)]
struct Steering {
    active: Option<u64>,
    pending_effort: Option<RoundEffort>,
}

/// Serialize allocation of sequence numbers with the write. Keep output the
/// viewer has already seen until a successful write, including a failed end.
/// The next input must drain it before allocating its own sequence numbers.
struct DirectWriter {
    file: JournalWriter,
    next_seq: u64,
    pending: Vec<JournalEntry>,
}

impl DirectWriter {
    fn seq(&self) -> u64 {
        self.next_seq + self.pending.len() as u64
    }

    fn usage(&mut self, usage: &[TokenUsage]) {
        for reading in usage {
            self.pending.push(JournalEntry::Usage {
                seq: self.seq(),
                timestamp_ms: now_unix_ms(),
                usage: reading.clone(),
            });
        }
    }

    fn message(&mut self, message: &ConversationMessage) {
        self.pending.push(JournalEntry::Message {
            seq: self.seq(),
            timestamp_ms: now_unix_ms(),
            message: message.clone(),
        });
    }

    fn checkpoint(
        &mut self,
        message_count: usize,
        turn: Option<TurnCheckpoint>,
        total_usage: TokenUsage,
    ) {
        self.pending.push(JournalEntry::Checkpoint {
            seq: self.seq(),
            timestamp_ms: now_unix_ms(),
            message_count,
            total_usage,
            turn,
        });
    }

    fn write(&mut self, store: &JournalStore, id: &str, durable: bool) -> Result<(), AgentError> {
        self.file.append(store, id, &self.pending, durable)?;
        self.next_seq = self.seq();
        self.pending.clear();
        Ok(())
    }

    fn retry(&mut self, store: &JournalStore, id: &str) -> Result<(), AgentError> {
        if !self.pending.is_empty() {
            self.write(store, id, true)?;
        }
        Ok(())
    }
}

// Different lanes and adapter registries can reopen the same file before the old
// AgentStarted is handled or its stop has joined. Only the file's owner may recover it.
struct JournalGate(PathBuf);

static JOURNAL_GATES: StdMutex<BTreeMap<PathBuf, Weak<AsyncMutex<JournalGate>>>> =
    StdMutex::new(BTreeMap::new());

impl JournalGate {
    async fn acquire(path: PathBuf) -> OwnedMutexGuard<Self> {
        let gate = {
            let mut gates = JOURNAL_GATES.relock();
            gates.get(&path).and_then(Weak::upgrade).unwrap_or_else(|| {
                let gate = Arc::new(AsyncMutex::new(Self(path.clone())));
                gates.insert(path, Arc::downgrade(&gate));
                gate
            })
        };
        gate.lock_owned().await
    }
}

impl Drop for JournalGate {
    fn drop(&mut self) {
        // A new owner may have registered this path since the last strong reference fell.
        let mut gates = JOURNAL_GATES.relock();
        if gates
            .get(&self.0)
            .is_some_and(|gate| gate.strong_count() == 0)
        {
            gates.remove(&self.0);
        }
    }
}

struct DirectSessionRuntime {
    spec: SessionSpec,
    loaded_tools: toolset::SessionTools,
    outputs: crate::agent::tool_output::Archive,
    event_tx: DirectEvents,
    // A slow event consumer must still see TurnFinished before Stopped or Hibernated.
    turn_end: StdMutex<Option<mpsc::OwnedPermit<TaggedEvent>>>,
    session_end: StdMutex<Option<mpsc::OwnedPermit<TaggedEvent>>>,
    // The turn owns all its background journal writes. Admission and teardown join it
    // under this lock. The turn itself only takes the independent steering lock.
    turn_task: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    history: StdMutex<Vec<ConversationMessage>>,
    projection: StdMutex<ContextProjection>,
    total_usage: StdMutex<TokenUsage>,
    resume_handle: StdMutex<ResumeHandle>,
    active_cancel: TurnCancelSlot,
    /// Serializes a lane's steer with the last check for input before the turn closes.
    steering: tokio::sync::Mutex<Steering>,
    /// History length through the latest steer. A request already containing it must not be restarted.
    steered_through: watch::Sender<usize>,
    approval_mode: StdMutex<ApprovalMode>,
    allow_session_grants: AtomicBool,
    session_approved: AtomicBool,
    /// Ask-mode tool calls held for the person's answer (`respond_approval`), by call id.
    pending_approvals: StdMutex<HashMap<String, oneshot::Sender<ApprovalDecision>>>,
    journal_store: Option<Arc<JournalStore>>,
    journal_id: String,
    writer: StdMutex<DirectWriter>,
    // Released after the writer and every outstanding journal task.
    _journal_gate: Option<OwnedMutexGuard<JournalGate>>,
}

/// A Direct API turn can await disk I/O. Keep ephemeral sessions on the calling task.
async fn journal_task<T: Send + 'static>(
    enabled: bool,
    work: impl FnOnce() -> Result<T, AgentError> + Send + 'static,
) -> Result<T, AgentError> {
    if !enabled {
        return work();
    }
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| AgentError::Transport {
            message: format!("Journal task failed: {error}"),
        })?
}

impl DirectSessionRuntime {
    fn open(
        mut spec: SessionSpec,
        backend: BackendId,
        event_tx: mpsc::Sender<(Option<u64>, AgentEvent)>,
        journal_store: Option<Arc<JournalStore>>,
        journal_id: String,
        journal_gate: Option<OwnedMutexGuard<JournalGate>>,
    ) -> Result<Self, AgentError> {
        let explicit_resume = spec.resume.is_some();
        let mut handle = spec.resume.clone().unwrap_or_else(|| {
            let mut fresh = ResumeHandle::new(backend, format_direct_resume_id(&journal_id));
            fresh.cwd = Some(spec.cwd.clone());
            fresh
        });

        let mut initial_history = Vec::new();
        let mut projection = ContextProjection::default();
        let mut initial_usage = TokenUsage::default();
        let mut next_seq: u64 = 1;

        if let Some(store) = &journal_store {
            if explicit_resume && store.exists(&journal_id)? {
                let mut snapshot = store.load_and_repair(&journal_id)?;
                if let Some(recorded_backend) = snapshot.backend
                    && recorded_backend != backend
                {
                    return Err(AgentError::InvalidResumeHandle {
                        expected: backend,
                        found: recorded_backend,
                    });
                }
                // A turn a crash left open closes as interrupted: an executed call's confirmed result stays, a
                // started one without a result is marked unconfirmed, and nothing runs or is sent again.
                store.close_interrupted_turn(&mut snapshot)?;
                if spec.effective_model(None).is_none() {
                    spec.model = snapshot.last_model().map(str::to_owned);
                }
                initial_history = snapshot.messages;
                // The summary stays in the private journal and never reaches a resume handle.
                snapshot.metadata.remove(ContextReading::JOURNAL_KEY);
                if let Some(cursor) = snapshot.metadata.remove(compaction::CURSOR) {
                    projection = ContextProjection::restore(&cursor, &initial_history);
                }
                initial_usage = snapshot.total_usage;
                next_seq = snapshot.last_seq.saturating_add(1);
                handle.checkpoint_cursor = Some(initial_history.len().to_string());
                for (k, v) in snapshot.metadata {
                    handle.metadata.entry(k).or_insert(v);
                }
            } else {
                let mut header = JournalHeader::new(&journal_id, backend);
                header.cwd = Some(spec.cwd.clone());
                header.model = spec.effective_model(None).map(str::to_owned);
                header.system_prompt = spec.system_prompt.clone();
                header.metadata = handle.metadata.clone();
                if let Some(account) = &spec.account_id {
                    header.metadata.insert("accountId".into(), account.clone());
                }
                store.create_new(&header)?;
            }
        }
        // R8 P1-6: Seed prior profile-neutral conversation turns when switching accounts/backends
        // into a fresh Direct API session with no persisted journal history yet.
        if initial_history.is_empty() && !spec.initial_history.is_empty() {
            initial_history.extend(
                spec.initial_history
                    .iter()
                    .filter_map(ConversationMessage::from_handoff),
            );
            // R15: Journaled like the session's own turns, so the session resumed from its journal (a restart,
            // a relaunch) still has the conversation from before the switch.
            if let Some(store) = &journal_store {
                let entries = initial_history
                    .iter()
                    .map(|message| {
                        let seq = next_seq;
                        next_seq += 1;
                        JournalEntry::Message {
                            seq,
                            timestamp_ms: now_unix_ms(),
                            message: message.clone(),
                        }
                    })
                    .collect::<Vec<_>>();
                JournalWriter::default().append(store, &journal_id, &entries, true)?;
            }
        }

        let initial_mode = spec.approval_mode;
        let initial_allow_session =
            spec.allow_session_grants && initial_mode != ApprovalMode::ReadOnly;
        Ok(Self {
            spec,
            loaded_tools: Default::default(),
            outputs: Default::default(),
            session_end: StdMutex::new(event_tx.clone().try_reserve_owned().ok()),
            turn_end: StdMutex::default(),
            turn_task: Default::default(),
            event_tx: DirectEvents {
                tx: event_tx,
                draining: watch::Sender::new(false),
            },
            history: StdMutex::new(initial_history),
            projection: StdMutex::new(projection),
            total_usage: StdMutex::new(initial_usage),
            resume_handle: StdMutex::new(handle),
            active_cancel: TurnCancelSlot::new(),
            steering: tokio::sync::Mutex::default(),
            steered_through: watch::Sender::new(0),
            approval_mode: StdMutex::new(initial_mode),
            allow_session_grants: AtomicBool::new(initial_allow_session),
            session_approved: AtomicBool::new(false),
            pending_approvals: StdMutex::new(HashMap::new()),
            journal_store,
            journal_id,
            _journal_gate: journal_gate,
            writer: StdMutex::new(DirectWriter {
                file: JournalWriter::default(),
                next_seq,
                pending: Vec::new(),
            }),
        })
    }

    async fn journal<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(&Self) -> Result<T, AgentError> + Send + 'static,
    ) -> Result<T, AgentError> {
        let runtime = Arc::clone(self);
        journal_task(self.journal_store.is_some(), move || work(&runtime)).await
    }

    fn current_approval_mode(&self) -> ApprovalMode {
        *self.approval_mode.relock()
    }

    fn set_approval_policy_values(&self, mode: ApprovalMode, allow_session_grants: bool) {
        let prev_mode = self.current_approval_mode();
        let prev_allow = self.allow_session_grants.load(Ordering::SeqCst);
        let effective_allow = allow_session_grants && mode != ApprovalMode::ReadOnly;
        *self.approval_mode.relock() = mode;
        self.allow_session_grants
            .store(effective_allow, Ordering::SeqCst);
        if ApprovalMode::is_downgrade(prev_mode, prev_allow, mode, effective_allow)
            || !effective_allow
        {
            self.session_approved.store(false, Ordering::SeqCst);
        }
    }

    /// Holds `request_id` until the person answers it; the receiver reads `Cancelled` when the hold is dropped.
    fn hold_approval(&self, request_id: &str) -> oneshot::Receiver<ApprovalDecision> {
        let (tx, rx) = oneshot::channel();
        self.pending_approvals
            .relock()
            .insert(request_id.to_owned(), tx);
        rx
    }

    /// Hands the person's answer to the held call; an id no longer held (answered, its turn ended) is ignored.
    fn answer_approval(&self, request_id: &str, decision: ApprovalDecision) {
        let held = self.pending_approvals.relock().remove(request_id);
        if let Some(tx) = held {
            let _ = tx.send(decision);
        }
    }

    fn holds_approval(&self, request_id: &str) -> bool {
        self.pending_approvals.relock().contains_key(request_id)
    }

    fn drop_approval(&self, request_id: &str) {
        self.pending_approvals.relock().remove(request_id);
    }

    async fn cancel_active_turn(&self) -> bool {
        let cancelled = self.active_cancel.cancel();
        self.event_tx.draining.send_replace(true);
        *self.steering.lock().await = Steering::default();
        cancelled
    }

    async fn settle_turn(
        &self,
    ) -> Result<tokio::sync::MutexGuard<'_, Option<tokio::task::JoinHandle<()>>>, AgentError> {
        let mut task = self.turn_task.lock().await;
        if let Some(previous) = task.as_mut() {
            self.cancel_active_turn().await;
            // Keep the handle in place while waiting. If this caller is dropped, the next
            // shutdown or replacement still has to wait for the journal boundary.
            let result = previous.await;
            *task = None;
            result.map_err(|error| AgentError::Transport {
                message: format!("Direct API turn failed: {error}"),
            })?;
        }
        Ok(task)
    }

    fn finish_session(&self, state: SessionLifecycleState) {
        if let Some(slot) = self.session_end.relock().take() {
            slot.send((None, AgentEvent::state(state)));
        }
    }

    /// A completed HTTP request cannot have seen messages written after its snapshot. Either take
    /// another round or close admission while still holding the same lock as `steer`.
    async fn continue_after_reply(&self, turn_gen: Option<u64>, sent: usize) -> bool {
        let mut steering = self.steering.lock().await;
        if steering.active != turn_gen {
            return false;
        }
        if self.history.relock()[sent..]
            .iter()
            .any(|message| message.role == ConversationRole::User)
        {
            return true;
        }
        steering.active = None;
        false
    }

    /// A user message is accepted only after its write succeeds. A provider
    /// reply or a tool result is already visible and must survive a failed write.
    fn record_step(
        &self,
        message: Option<ConversationMessage>,
        usage: &[TokenUsage],
        durable: bool,
        checkpoint: Option<TurnCheckpoint>,
    ) -> Result<usize, AgentError> {
        let mut writer = self.writer.relock();
        let index = self.history.relock().len();
        let mut written = Ok(());
        if let Some(store) = &self.journal_store {
            let input = message
                .as_ref()
                .is_some_and(|m| m.role == ConversationRole::User);
            if input {
                writer.retry(store, &self.journal_id)?;
            }
            writer.usage(usage);
            if let Some(message) = &message {
                writer.message(message);
            }
            if let Some(turn) = checkpoint {
                writer.checkpoint(
                    index + usize::from(message.is_some()),
                    Some(turn),
                    TokenUsage::default(),
                );
            }
            written = writer.write(store, &self.journal_id, durable);
            if input && let Err(error) = written {
                // The caller will retry rejected input. Never replay it for them.
                writer.pending.clear();
                return Err(error);
            }
        }
        if !usage.is_empty() {
            let mut total = self.total_usage.relock();
            for reading in usage {
                accumulate_usage(&mut total, reading);
            }
        }
        self.history.relock().extend(message);
        written.map(|()| index)
    }

    fn flush_checkpoint(&self) -> Result<(), AgentError> {
        let Some(store) = &self.journal_store else {
            return Ok(());
        };
        let mut writer = self.writer.relock();
        writer.retry(store, &self.journal_id)?;
        writer.checkpoint(
            self.history.relock().len(),
            None,
            self.total_usage.relock().clone(),
        );
        writer.write(store, &self.journal_id, true)
    }

    /// Complete every open tool card in the same durable batch as the terminal
    /// checkpoint so a failed save can be retried as a unit.
    fn record_end(&self, outcome: TurnCheckpointOutcome) -> Result<(), AgentError> {
        let text = if outcome == TurnCheckpointOutcome::Aborted {
            CANCELLED_TOOL_RESULT
        } else {
            UNANSWERED_TOOL_RESULT
        };
        let mut writer = self.writer.relock();
        let mut history = self.history.relock();
        for (call_id, name) in unanswered_tool_calls(&history) {
            let message =
                ConversationMessage::tool_result(call_id.clone(), name.clone(), text, true);
            if self.journal_store.is_some() {
                writer.message(&message);
                writer.checkpoint(
                    history.len() + 1,
                    Some(TurnCheckpoint::tool_result(
                        &call_id,
                        Some(&name),
                        text,
                        true,
                    )),
                    TokenUsage::default(),
                );
            }
            history.push(message);
        }
        let count = history.len();
        drop(history);
        let Some(store) = &self.journal_store else {
            return Ok(());
        };
        writer.checkpoint(
            count,
            Some(TurnCheckpoint::Finished {
                outcome,
                recovered: false,
            }),
            TokenUsage::default(),
        );
        writer.write(store, &self.journal_id, true)
    }

    fn checkpoint_turn(&self, turn: TurnCheckpoint) -> Result<(), AgentError> {
        let Some(store) = &self.journal_store else {
            return Ok(());
        };
        let mut writer = self.writer.relock();
        writer.checkpoint(
            self.history.relock().len(),
            Some(turn),
            TokenUsage::default(),
        );
        // The tool must not run if its start could not be recorded.
        let result = writer.write(store, &self.journal_id, false);
        if result.is_err() {
            writer.pending.pop();
        }
        result
    }

    async fn finish_interrupted(self: &Arc<Self>, input: &TurnInput) {
        self.finish_input(input, TurnFinishReason::Interrupted)
            .await;
    }

    /// Ends the turn of `input`. One that only compacted opened no turn in the journal, so it closes none there.
    async fn finish_input(self: &Arc<Self>, input: &TurnInput, reason: TurnFinishReason) {
        let turn_id = input.turn_id.clone();
        if input.compact.is_none() {
            return self.finish_turn(input.turn_gen, turn_id, reason).await;
        }
        self.close_turn(input.turn_gen, turn_id, reason);
    }

    /// Record the end before the lane hears it. A crash in between replays an ended turn.
    /// A failed write stays queued and must succeed before another input is accepted.
    async fn finish_turn(
        self: &Arc<Self>,
        turn_gen: Option<u64>,
        turn_id: Option<String>,
        reason: TurnFinishReason,
    ) {
        let mut steering = self.steering.lock().await;
        steering.active = None;
        let outcome = TurnCheckpointOutcome::from_finish(reason);
        let recorded = self.journal(move |rt| rt.record_end(outcome)).await;
        drop(steering);
        if let Err(error) = recorded {
            let _ = self
                .event_tx
                .send((turn_gen, AgentEvent::failed(&error)))
                .await;
        }
        self.close_turn(turn_gen, turn_id, reason);
    }

    fn close_turn(&self, turn_gen: Option<u64>, turn_id: Option<String>, reason: TurnFinishReason) {
        let event = AgentEvent::TurnFinished {
            turn_id,
            reason,
            resume_handle: Some(Box::new(self.snapshot_resume_handle())),
        };
        if let Some(slot) = self.turn_end.relock().take() {
            slot.send((turn_gen, event));
        }
    }

    /// Takes `next` as what the provider is sent from now on, with what writing its summary used and the `reading` the
    /// compaction left. All of it is one write, and only its success changes what is sent: a failed one leaves the
    /// conversation as it was, and of it only the bill stays queued.
    fn record_compaction(
        &self,
        next: ContextProjection,
        usage: &[TokenUsage],
        reading: Option<ContextReading>,
    ) -> Result<(), AgentError> {
        let entries = [
            Some((compaction::CURSOR, next.cursor())),
            reading
                .map(|reading| serde_json::to_string(&reading))
                .transpose()?
                .map(|reading| (ContextReading::JOURNAL_KEY, reading)),
        ];
        let mut written = Ok(());
        if let Some(store) = &self.journal_store {
            let mut writer = self.writer.relock();
            writer.usage(usage);
            let billed = writer.pending.len();
            for (key, value) in entries.into_iter().flatten() {
                let seq = writer.seq();
                writer.pending.push(JournalEntry::Metadata {
                    seq,
                    timestamp_ms: now_unix_ms(),
                    key: key.into(),
                    value,
                });
            }
            written = writer.write(store, &self.journal_id, true);
            if written.is_err() {
                writer.pending.truncate(billed);
            }
        }
        let mut total = self.total_usage.relock();
        for reading in usage {
            accumulate_usage(&mut total, reading);
        }
        drop(total);
        written.map(|()| *self.projection.relock() = next)
    }

    /// How to go on after the provider refused a request as too large, if there is a way: pictures from before the
    /// message in progress go first where they are the cause or part of it, then the conversation is compacted. A
    /// picture of that message itself is never dropped.
    async fn recovery(
        self: &Arc<Self>,
        why: Overflow,
        messages: &[ConversationMessage],
        strict: bool,
    ) -> Option<Need> {
        if !matches!(why, Overflow::Tokens(_)) {
            let mut next = self.projection.relock().clone();
            if next.leave_out_images(messages) {
                let kept = self.journal(move |rt| rt.record_compaction(next, &[], None));
                return kept.await.ok().map(|()| Need::Pressure);
            }
        }
        (why != Overflow::Images).then_some(Need::Refused { strict })
    }

    /// The first half of a compaction: how the conversation is to go out from now on, if `need` calls for a change.
    /// Nothing of it holds yet, so a Stop may drop it at any point. `spent` takes what it used even then.
    async fn shorten<'a>(
        &'a self,
        messages: &[ConversationMessage],
        need: Need,
        summarizer: &Summarizer<'_>,
        turn_gen: Option<u64>,
        spent: &mut Vec<TokenUsage>,
    ) -> Option<Shortened<'a>> {
        let limits = summarizer.limits;
        let current = self.projection.relock().clone();
        let plan = current.plan(messages, &self.history.relock(), limits, need);
        if matches!(plan, Plan::Fits) {
            return None;
        }
        report_state(&self.event_tx, turn_gen, Some(DETAIL_COMPACTING)).await;
        let next = match plan {
            Plan::Summarize { cut, next } => {
                summarizer
                    .summarize(&current, messages, cut, next, need, spent)
                    .await
            }
            Plan::Shorten(next) => next,
            Plan::Fits => unreachable!("returned above"),
        };
        let size = |view: &ContextProjection| view.tokens(&view.view(messages), limits);
        let left = size(&next);
        let before = size(&current);
        let smaller = left < before;
        let mut next = if smaller { next } else { current };
        next.settle(left.min(before));
        // Its place in the queue comes first, so a listener that stopped reading holds off the change, not the news.
        let slots = self.event_tx.tx.reserve_many(2).await.ok();
        Some(Shortened {
            next,
            left: smaller.then_some(left),
            slots,
        })
    }

    /// The second half: records what [`Self::shorten`] found, then takes it, then says so. Once begun it runs to its
    /// end whatever is pressed meanwhile, so the journal, the next request and what the person sees agree. `false`
    /// when nothing got smaller, which is also the answer when a summary came out no smaller than what it was to
    /// replace. What was `spent` is recorded and reported in every case.
    async fn settle_compaction(
        self: &Arc<Self>,
        found: Option<Shortened<'_>>,
        mut spent: Vec<TokenUsage>,
        limits: &Limits,
        window: Option<u64>,
        turn_gen: Option<u64>,
    ) -> Result<bool, AgentError> {
        for reading in &mut spent {
            // It is billed like any call, but the prompt it measured is the one being replaced.
            reading.context_tokens = None;
            let usage = reading.clone();
            let _ = self
                .event_tx
                .send((turn_gen, AgentEvent::Usage { usage }))
                .await;
        }
        let Some(Shortened { next, left, slots }) = found else {
            if !spent.is_empty() {
                self.journal(move |rt| rt.record_step(None, &spent, false, None))
                    .await?;
            }
            return Ok(false);
        };
        let left = left.map(|tokens| TokenUsage {
            compact_at: Some(limits.point),
            context_window: window,
            ..TokenUsage::left_by_compaction(tokens)
        });
        let reading = left.as_ref().map(ContextReading::left_by_compaction);
        self.journal(move |rt| rt.record_compaction(next, &spent, reading))
            .await?;
        let news = [
            Some(AgentEvent::SessionStateChanged {
                state: SessionLifecycleState::Running,
                detail: left.is_some().then(|| DETAIL_COMPACTED.to_owned()),
            }),
            left.clone().map(|usage| AgentEvent::Usage { usage }),
        ];
        for (slot, event) in slots.into_iter().flatten().zip(news.into_iter().flatten()) {
            slot.send((turn_gen, event));
        }
        Ok(left.is_some())
    }

    fn record_provider_response_id(&self, response_id: &str) {
        let trimmed = response_id.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut handle = self.resume_handle.relock();
        handle
            .metadata
            .insert("lastProviderResponseId".to_owned(), trimmed.to_owned());
    }

    fn snapshot_resume_handle(&self) -> ResumeHandle {
        let count = self.history.relock().len();
        let mut handle = self.resume_handle.relock().clone();
        handle.checkpoint_cursor = Some(count.to_string());
        if handle.cwd.is_none() {
            handle.cwd = Some(self.spec.cwd.clone());
        }
        handle
    }
}

fn new_journal_uuid_v4_with(
    fill: impl FnOnce(&mut [u8]) -> std::io::Result<()>,
) -> Result<String, AgentError> {
    let mut bytes = [0u8; 16];
    fill(&mut bytes).map_err(|err| AgentError::Transport {
        message: format!("failed to generate cryptographically random session id: {err}"),
    })?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    ))
}

pub fn new_journal_uuid_v4() -> Result<String, AgentError> {
    new_journal_uuid_v4_with(crate::sys::random)
}

/// Optional resolver mapping a registered `account_id` to its decrypted API key (for tests/custom vaults).
pub type AccountSecretResolver = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Concrete [`AgentAdapter`] speaking Anthropic Messages, OpenAI Responses, Google Gemini,
/// OpenRouter, and OpenAI-compatible SSE endpoints natively from Rust with zero external CLI
/// dependency and a bounded multi-round [`ToolExecutor`] loop.
pub struct DirectApiAdapter {
    provider: DirectApiProvider,
    api_key_override: Option<String>,
    secret_resolver: Option<AccountSecretResolver>,
    tool_executor: Arc<dyn ToolExecutor>,
    transport: Arc<dyn SseTransport>,
    journal_store: Option<Arc<JournalStore>>,
    sessions: Sessions<DirectSessionRuntime>,
}

impl fmt::Debug for DirectApiAdapter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectApiAdapter")
            .field("provider", &self.provider)
            .field("has_api_key_override", &self.api_key_override.is_some())
            .field("has_secret_resolver", &self.secret_resolver.is_some())
            .field("has_journal_store", &self.journal_store.is_some())
            .finish()
    }
}

impl DirectApiAdapter {
    pub fn new(provider: DirectApiProvider, tool_executor: Arc<dyn ToolExecutor>) -> Self {
        Self {
            provider,
            api_key_override: None,
            secret_resolver: None,
            tool_executor,
            transport: Arc::new(HyperSseTransport),
            journal_store: None,
            sessions: Sessions::default(),
        }
    }

    /// Injects an explicit API key (for secret-store lookup or tests; never printed by `Debug`).
    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key_override = Some(api_key.into());
        self
    }

    /// Injects a custom account secret resolver (used by unit tests with isolated vaults).
    pub fn with_secret_resolver(mut self, resolver: AccountSecretResolver) -> Self {
        self.secret_resolver = Some(resolver);
        self
    }

    /// Overrides the HTTP SSE transport (used by deterministic multi-round unit tests).
    pub fn with_transport(mut self, transport: Arc<dyn SseTransport>) -> Self {
        self.transport = transport;
        self
    }

    /// Enables atomic JSONL session persistence under `dir` for cross-restart and hibernation resume.
    pub fn with_journal_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.journal_store = Some(Arc::new(JournalStore::new(dir)));
        self
    }

    /// Attaches a shared [`JournalStore`] for Direct API session persistence and resume.
    pub fn with_journal_store(mut self, store: Arc<JournalStore>) -> Self {
        self.journal_store = Some(store);
        self
    }

    pub fn provider(&self) -> DirectApiProvider {
        self.provider
    }

    pub fn tool_executor(&self) -> &Arc<dyn ToolExecutor> {
        &self.tool_executor
    }

    pub fn journal_store(&self) -> Option<&Arc<JournalStore>> {
        self.journal_store.as_ref()
    }

    /// Returns a snapshot of the active in-memory conversation history for `session_id`.
    pub fn session_history(&self, session_id: &str) -> Option<Vec<ConversationMessage>> {
        let rt = self
            .sessions
            .relock()
            .iter()
            .filter(|(_, rt)| rt.spec.session_id == session_id)
            .max_by_key(|(id, _)| **id)
            .map(|(_, rt)| Arc::clone(rt))?;
        Some(rt.history.relock().clone())
    }

    /// Resolves the API key explicitly from the registered account's encrypted secret store
    /// (verifying enabled status, provider match, and `customBaseUrl` match). NEVER falls back
    /// to ambient process environment variables (`std::env::var`).
    fn resolve_api_key(&self, spec: &SessionSpec) -> Result<Option<String>, AgentError> {
        if let Some(key) = &self.api_key_override {
            return Ok(Some(key.clone()));
        }
        if let Some(account_id) = spec.account_id.as_deref() {
            if let Some(resolver) = &self.secret_resolver {
                return Ok(resolver(account_id).filter(|k| !k.trim().is_empty()));
            }
            let requested_base_url = spec
                .api_config
                .as_ref()
                .and_then(|cfg| cfg.base_url.as_deref());
            return crate::accounts::resolve_api_key_for(
                account_id,
                BackendId::DirectApi(self.provider),
                requested_base_url,
            )
            .map_err(|message| AgentError::InvalidSpec { message });
        }
        let env_name = spec
            .api_config
            .as_ref()
            .and_then(|cfg| cfg.api_key_env.as_deref())
            .unwrap_or_else(|| default_api_key_env(self.provider));
        Ok(spec
            .isolated_env
            .get(env_name)
            .or_else(|| spec.env.get(env_name))
            .cloned()
            .filter(|k| !k.trim().is_empty()))
    }
}

impl AgentAdapter for DirectApiAdapter {
    fn id(&self) -> BackendId {
        BackendId::DirectApi(self.provider)
    }

    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::direct_api()
    }

    fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
        let backend = self.id();
        let has_override = self
            .api_key_override
            .as_deref()
            .is_some_and(|key| !key.trim().is_empty());
        // Never auto-detect ambient process environment variables; require an explicit override
        // or an enabled registered account in AccountRegistry.
        let report = if has_override || crate::accounts::has_enabled_account_for(backend) {
            InstalledBackend::available(
                backend,
                crate::agent::types::DiscoverySource::EnvironmentCredentials,
            )
        } else {
            let mut unauth = InstalledBackend::missing(backend, "no registered account configured");
            unauth.status = crate::agent::types::InstallStatus::Unauthenticated;
            unauth
        };
        Box::pin(async move { report })
    }

    fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
        let backend = self.id();
        let caps = self.capabilities();
        let sessions = Arc::clone(&self.sessions);
        // An ephemeral session (`SessionSpec::ephemeral`) leaves no journal behind.
        let journal_store = self.journal_store.clone().filter(|_| !spec.ephemeral);
        Box::pin(async move {
            if let Some(resume) = &spec.resume
                && resume.backend != backend
            {
                return Err(AgentError::InvalidResumeHandle {
                    expected: backend,
                    found: resume.backend,
                });
            }
            let (tx, rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY + 2);
            let session_id = spec.session_id.clone();

            let journal_id = match &spec.resume {
                Some(handle) => parse_direct_journal_id(&handle.native_id).to_owned(),
                None => new_journal_uuid_v4()?,
            };
            let gate = match &journal_store {
                Some(store) => {
                    let path = std::path::absolute(store.path_for(&journal_id)?)?;
                    Some(JournalGate::acquire(path).await)
                }
                None => None,
            };
            let event_tx = tx.clone();
            let runtime = Arc::new(
                journal_task(journal_store.is_some(), move || {
                    DirectSessionRuntime::open(
                        spec,
                        backend,
                        event_tx,
                        journal_store,
                        journal_id,
                        gate,
                    )
                })
                .await?,
            );
            let handle = runtime.resume_handle.relock().clone();
            let mut session =
                AgentSession::new_tagged(session_id, backend, caps, rx).with_resume_handle(handle);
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
        let provider = self.provider;
        let tool_executor = Arc::clone(&self.tool_executor);
        let transport = Arc::clone(&self.transport);
        let api_key_res = runtime
            .as_ref()
            .ok()
            .map(|rt| self.resolve_api_key(&rt.spec));
        Box::pin(async move {
            let runtime = runtime?;
            let native_session = runtime.snapshot_resume_handle().native_id;
            let api_key = match api_key_res {
                Some(res) => res?,
                None => None,
            };
            crate::agent::attachments::validate(
                BackendId::DirectApi(provider),
                &input.attachments,
            )?;
            let message = ConversationMessage::user_input(
                input.prompt.clone(),
                input.attachments.clone(),
                input.turn_id.as_deref(),
            );
            let turn_id = input.turn_id.clone();
            let my_gen = input.turn_gen;
            let mut task = runtime.settle_turn().await?;
            // A previous TurnFinished can still occupy its reserved slot. Do not wait
            // for the consumer while the lane is holding the session lock.
            let end = match runtime.event_tx.tx.clone().try_reserve_owned() {
                Ok(slot) => Some(slot),
                Err(mpsc::error::TrySendError::Closed(_)) => None,
                Err(mpsc::error::TrySendError::Full(_)) => {
                    return Err(AgentError::SessionNotReady {
                        state: SessionLifecycleState::Running,
                    });
                }
            };
            runtime.event_tx.draining.send_replace(false);
            let (turn_gen, mut cancel_rx) = runtime.active_cancel.begin();
            let (started, ready) = oneshot::channel();
            let runtime_bg = Arc::clone(&runtime);
            let reference = super::context_compiler::TurnReference::current();
            // Own the input write from the outset. Even if this caller goes away during
            // spawn_blocking, shutdown must join the write and its matching checkpoint.
            *task = Some(tokio::spawn(async move {
                let runtime = &runtime_bg;
                let compacting = input.compact.is_some();
                let summary_model = match runtime
                    .journal(move |rt| {
                        if !compacting {
                            let message_index = rt.history.relock().len();
                            rt.record_step(
                                Some(message),
                                &[],
                                true,
                                Some(TurnCheckpoint::InputAccepted {
                                    message_index,
                                    turn_id,
                                    turn_gen: my_gen,
                                }),
                            )?;
                        }
                        // Read the same profile and in-memory store as prefs:set
                        // at each turn boundary, on the journal's blocking thread.
                        Ok(configured_summary_model(
                            provider,
                            &rt.spec,
                            std::env::var(SUMMARY_ENV).ok().as_deref(),
                            || {
                                let file = crate::accounts::shared_registry()
                                    .user_data()
                                    .join("prefs.json");
                                crate::prefs::get(file.to_str()?, SUMMARY_PREF)
                                    .ok()
                                    .flatten()
                            },
                        ))
                    })
                    .await
                {
                    Ok(model) => model,
                    Err(error) => {
                        runtime.active_cancel.finish(turn_gen);
                        let _ = started.send(Err(error));
                        return;
                    }
                };

                let effective_sub_provider = match &input.sub_provider_override {
                    Some(explicit) => explicit.clone(),
                    None => input
                        .sub_provider
                        .as_deref()
                        .or(runtime.spec.sub_provider.as_deref())
                        .map(str::to_owned),
                };
                // This turn's standing instructions go in the request's own system field, never into the history.
                let mut system_bytes = runtime.spec.system_prompt.as_ref().map_or(0, String::len);
                let mut turn_spec = Box::new({
                    let mut spec = runtime.spec.clone();
                    if let Some((system, prefix)) = super::instructions::direct_system(&input) {
                        spec.system_prompt = Some(system);
                        system_bytes = prefix;
                    }
                    spec.approval_mode = runtime.current_approval_mode();
                    spec.allow_session_grants = runtime.allow_session_grants.load(Ordering::SeqCst);
                    spec.speed = runtime.spec.effective_speed(Some(&input));
                    spec.effort.clone_from(&input.effort);
                    spec
                });
                // Snapshot only the recent pictures, including after journal resume.
                // build_request also handles new steers and standalone HTTP callers.
                let mut messages =
                    image_budget::for_request(&runtime.history.relock()).into_owned();
                let mut stage = Stage::Start;
                let backend = BackendId::DirectApi(provider);
                let local_catalog = || {
                    let spec = &runtime.spec;
                    if spec.disable_tools {
                        return (Vec::new(), None, None);
                    }
                    let mut tools = tool_executor.list_tools();
                    if !spec.hosted || spec.ephemeral {
                        return (tools, None, None);
                    }
                    let host =
                        crate::hooks::native_host(&spec.session_id, backend, &native_session);
                    if let Some((control, _)) = &host {
                        tools.extend_from_slice(control.native_tools());
                    }
                    // This tab's GUI tools are independent of the control switch.
                    let gui = crate::hooks::gui_host(&spec.session_id, backend, &native_session);
                    if let Some((control, _)) = &gui {
                        tools.extend_from_slice(control.gui_tools());
                    }
                    (tools, host, gui)
                };
                let (mut tools, _, _) = local_catalog();
                let mut local_count = tools.len();
                let mut toolset = Toolset::new(runtime.loaded_tools.clone(), &input);
                toolset.refresh(&tools, &turn_spec, &input, stage);
                let model = turn_spec
                    .effective_model(input.model_override.as_deref())
                    .or_else(|| default_model(provider))
                    .unwrap_or_default()
                    .to_owned();
                let summary_model = summary_model.filter(|id| *id != model);
                let helper_window = summary_model.as_deref().and_then(|id| {
                    context_window(
                        &crate::accounts::shared_registry(),
                        turn_spec.account_id.as_deref(),
                        backend,
                        &[id],
                    )
                });
                let published = context_window(
                    &crate::accounts::shared_registry(),
                    turn_spec.account_id.as_deref(),
                    BackendId::DirectApi(provider),
                    &[&model],
                );
                let listed = published.unwrap_or(UNKNOWN_WINDOW);
                let mut limits = request_limits(
                    provider,
                    &turn_spec,
                    &toolset.schemas,
                    runtime.projection.relock().window(&model, listed),
                );
                let (wire, used) = {
                    let projection = runtime.projection.relock();
                    let wire = projection.view(&messages);
                    let used = projection.tokens(&wire, &limits);
                    (wire, used)
                };
                let pressed = used > limits.point;
                let mut initial_req = match build_request(
                    provider,
                    &turn_spec,
                    &wire,
                    toolset.prefix(system_bytes),
                    api_key.as_deref(),
                    input.model_override.as_deref(),
                    effective_sub_provider.as_deref(),
                ) {
                    Ok(request) => request,
                    Err(error) => {
                        // Report request errors to the caller after closing the accepted input.
                        let recorded = runtime
                            .journal(move |rt| {
                                if compacting {
                                    return Ok(());
                                }
                                rt.record_end(TurnCheckpointOutcome::Error)
                            })
                            .await;
                        runtime.active_cancel.finish(turn_gen);
                        let _ = started.send(Err(recorded.err().unwrap_or(error)));
                        return;
                    }
                };
                cap_output(&mut initial_req, limits.output_beside(used));
                // What the request being sent was estimated at, for the provider's own count to correct.
                let system = turn_spec
                    .system_prompt
                    .as_deref()
                    .map_or(0, estimate_tokens);
                let mut sent_input = compaction::breakdown(&wire, &limits, system);
                drop(wire);
                let mut budget = RoundBudget::new(
                    runtime
                        .spec
                        .api_config
                        .as_ref()
                        .and_then(|cfg| cfg.max_tool_rounds),
                );

                *runtime.turn_end.relock() = end;
                let mut steers = runtime.steered_through.subscribe();
                *runtime.steering.lock().await = Steering {
                    // Nothing answers a message sent into a turn that only compacts.
                    active: my_gen.filter(|_| !compacting),
                    pending_effort: None,
                };
                // Sending readiness alone does not prove the caller received it. Only
                // begin HTTP after send_turn has acknowledged the accepted input.
                let (admit, admitted) = oneshot::channel();
                if started.send(Ok(admit)).is_err() || admitted.await.is_err() {
                    runtime.finish_interrupted(&input).await;
                    runtime.active_cancel.finish(turn_gen);
                    return;
                }
                let tx = runtime_bg.event_tx.clone();
                // Keep the wire model (including provider defaults) unless the provider names a more specific one.
                let mut reply_model = initial_req.body["model"].as_str().map(str::to_owned);
                // Shortening may take a model call, which only an accepted turn makes.
                // A private reference can be revoked while tool discovery
                // runs. Build that request at the send boundary below.
                let mut next_req =
                    (!pressed && !compacting && !reference.pending()).then_some(initial_req);
                let mut mcp = DirectMcp::default();
                let mut discovered = false;
                let mut search_hits = BTreeSet::new();
                let mut attempt = 0;
                // A request refused as too large: why, and what to say if it cannot be shortened.
                let mut refused: Option<(Need, AgentEvent)> = None;
                let mut recoveries = 0;
                let mut compacted = false;

                let mut tool_rounds = 0;
                let mut round = 0;
                let mut effort = RoundEffort::new(&input);
                loop {
                    // A retry, steer or tool round can outlast a policy, host
                    // or server change. Reuse only a verified catalog.
                    let mode = runtime.current_approval_mode();
                    let grants = runtime.allow_session_grants.load(Ordering::SeqCst);
                    if turn_spec.approval_mode != mode || turn_spec.allow_session_grants != grants {
                        turn_spec.approval_mode = mode;
                        turn_spec.allow_session_grants = grants;
                        next_req = None;
                    }
                    let (local, host, gui) = local_catalog();
                    let local_changed = local != tools[..local_count];
                    if local_changed {
                        tools = local;
                        local_count = tools.len();
                        next_req = None;
                    }
                    if turn_spec.user_mcp.is_some() && input.permission_scope.is_none() {
                        if mode == ApprovalMode::ReadOnly {
                            crate::agent::user_mcp::UserMcp::invalidate_stale(
                                &turn_spec.cwd,
                                &Default::default(),
                            );
                            tools.truncate(local_count);
                            mcp = DirectMcp::default();
                            discovered = false;
                            search_hits.clear();
                        } else if !discovered
                            || local_changed
                            || !mcp.is_current(&turn_spec, backend)
                        {
                            tools.truncate(local_count);
                            let selected = toolset.selected_servers();
                            tokio::select! {
                                biased;
                                _ = &mut cancel_rx => {
                                    runtime.finish_interrupted(&input).await;
                                    break;
                                },
                                found = DirectMcp::discover_selected(&turn_spec, backend, &mut tools, &selected, !search_hits.is_empty()) => mcp = found,
                            }
                            if mode != runtime.current_approval_mode()
                                || grants != runtime.allow_session_grants.load(Ordering::SeqCst)
                                || local_catalog().0 != tools[..local_count]
                                || !mcp.is_current(&turn_spec, backend)
                            {
                                next_req = None;
                                discovered = false;
                                continue;
                            }
                            if tools[..local_count].iter().any(|t| t.name == "momo_find") {
                                mcp.deferred.retain(|name, _| search_hits.contains(name));
                            }
                            let pruned = toolset.finish_discovery(&tools, &mcp);
                            if discovered || mcp.has_tools() || pruned {
                                next_req = None;
                            }
                            discovered = true;
                        }
                    }
                    // A resumed provider may still call the old UI name.
                    let has_ui = tools[..local_count].iter().any(|tool| tool.name == MOMO_UI);
                    let normalize_ui = move |name: &mut String| {
                        if has_ui && name == LEGACY_MOMO_UI {
                            MOMO_UI.clone_into(name);
                        }
                    };
                    let http_req = match next_req.take() {
                        Some(req) => req,
                        None => {
                            // The journal records arrival order. On the wire the reply and its tool
                            // results precede every steer that the previous request could not see.
                            let sent = messages.len();
                            {
                                // Take the latest steer and its effort in the same snapshot. It
                                // supersedes the interrupted batch, including its cancelled tools.
                                let mut steering = runtime_bg.steering.lock().await;
                                messages.extend_from_slice(&runtime_bg.history.relock()[sent..]);
                                if let Some(reset) = steering.pending_effort.take() {
                                    effort = reset;
                                    stage = Stage::Start;
                                }
                            }
                            for message in &messages[sent..] {
                                if message.role == ConversationRole::User {
                                    toolset.request_media(&message.content, &message.attachments);
                                }
                            }
                            let level_changed = turn_spec.effort != effort.level;
                            turn_spec.effort.clone_from(&effort.level);
                            toolset.refresh(&tools, &turn_spec, &input, stage);
                            messages[sent..]
                                .sort_by_key(|message| message.role == ConversationRole::User);
                            limits = request_limits(
                                provider,
                                &turn_spec,
                                &toolset.schemas,
                                runtime_bg.projection.relock().window(&model, listed),
                            );
                            // Summaries and their retries can outlive the catalog
                            // used to plan them. A summary needs no tools. The
                            // next working request must rediscover any changes.
                            let current = || {
                                mode == runtime.current_approval_mode()
                                    && grants == runtime.allow_session_grants.load(Ordering::SeqCst)
                                    && local_catalog().0 == tools[..local_count]
                                    && (!discovered || mcp.is_current(&turn_spec, backend))
                            };
                            let summary_limits = helper_window.map(|window| {
                                Limits::new(
                                    window.min(limits.window),
                                    limits.output,
                                    limits.overhead,
                                )
                            });
                            let summary_limits = summary_limits.as_ref().unwrap_or(&limits);
                            let build =
                                |wire: &[ConversationMessage],
                                 include_tools: bool,
                                 helper: Option<&str>| {
                                    let mut prefix = toolset.prefix(system_bytes);
                                    if !include_tools {
                                        prefix.tools = &[];
                                        prefix.stable_tools = 0;
                                    }
                                    let mut auxiliary;
                                    let spec = if helper.is_some() {
                                        auxiliary = turn_spec.clone();
                                        auxiliary.effort = None;
                                        auxiliary.speed = SpeedMode::Standard;
                                        &auxiliary
                                    } else {
                                        &turn_spec
                                    };
                                    let mut request = build_request(
                                        provider,
                                        spec,
                                        wire,
                                        prefix,
                                        api_key.as_deref(),
                                        helper.or(input.model_override.as_deref()),
                                        effective_sub_provider.as_deref(),
                                    )?;
                                    let limits = if helper.is_some() {
                                        summary_limits
                                    } else {
                                        &limits
                                    };
                                    let used = runtime_bg.projection.relock().tokens(wire, limits);
                                    cap_output(&mut request, limits.output_beside(used));
                                    Ok(request)
                                };
                            let summarizer = Summarizer {
                                provider,
                                transport: transport.as_ref(),
                                build: &|wire| build(wire, current(), summary_model.as_deref()),
                                summary_limits,
                                focus: input.compact.as_deref(),
                                limits: &limits,
                            };
                            let (need, refusal) = match refused.take() {
                                Some((need, event)) => (need, Some(event)),
                                None if compacting => (Need::Asked, None),
                                None => (Need::Pressure, None),
                            };
                            let mut spent = Vec::new();
                            // A Stop ends the search for a shorter form. What is found is then settled whole.
                            let found = tokio::select! {
                                biased;
                                _ = &mut cancel_rx => None,
                                found = runtime_bg.shorten(&messages, need, &summarizer, my_gen, &mut spent) => Some(found),
                            };
                            let stopped = found.is_none();
                            let did_compact = matches!(&found, Some(Some(_)));
                            let window = runtime_bg
                                .projection
                                .relock()
                                .stated_window(&model, published);
                            let settled = runtime_bg
                                .settle_compaction(found.flatten(), spent, &limits, window, my_gen)
                                .await;
                            if stopped {
                                runtime_bg.finish_interrupted(&input).await;
                                break;
                            }
                            let failure = match settled {
                                Err(error) => Some(turn_error(&error)),
                                // Refused, and nothing is left to take out of it.
                                Ok(false) if need != Need::Pressure => refusal,
                                Ok(changed) => {
                                    compacted |= changed;
                                    None
                                }
                            };
                            if let Some(event) = failure {
                                let _ = tx.send((my_gen, event)).await;
                                runtime_bg
                                    .finish_input(&input, TurnFinishReason::Error)
                                    .await;
                                break;
                            }
                            if compacting {
                                runtime_bg
                                    .finish_input(&input, TurnFinishReason::Completed)
                                    .await;
                                break;
                            }
                            if did_compact && !current() {
                                continue;
                            }
                            // Reserve a place for the effort event before checking a
                            // private reference. No await between projection and send.
                            let effort_event = if level_changed && effort.level.is_some() {
                                tx.reserve().await.ok()
                            } else {
                                None
                            };
                            let mut wire = runtime_bg.projection.relock().view(&messages);
                            let expand = compacted
                                && (input.room_roster.is_some() || input.bot_work.is_some());
                            if expand || reference.pending() {
                                // Apply to each new wire projection. The journal and the
                                // history used to align tool rounds must stay unchanged.
                                if let Some(wake) = wire.iter_mut().rev().find(|m| {
                                    m.role == ConversationRole::User && m.content == input.prompt
                                }) {
                                    if expand {
                                        wake.content = input.prompt_after_compaction().into_owned();
                                    }
                                    reference.append(&mut wake.content);
                                } else if expand && let Some(summary) = wire.first_mut() {
                                    // A later tool round can fold the wake itself.
                                    if let Some((_, roster)) = input.room_roster.as_deref() {
                                        summary.content.push_str("\n\n");
                                        summary.content.push_str(roster);
                                    }
                                    if let Some((_, work)) = input.bot_work.as_deref() {
                                        summary.content.push_str(work);
                                    }
                                }
                            }
                            sent_input = compaction::breakdown(&wire, &limits, system);
                            match build(&wire, true, None) {
                                Ok(req) => {
                                    if let (Some(slot), Some(level)) = (effort_event, &effort.level)
                                    {
                                        slot.send((
                                            my_gen,
                                            AgentEvent::EffortChanged {
                                                level: level.clone(),
                                            },
                                        ));
                                    }
                                    req
                                }
                                Err(error) => {
                                    drop(effort_event);
                                    emit_turn_error(
                                        &tx,
                                        my_gen,
                                        &error,
                                        input.turn_id.clone(),
                                        &runtime_bg,
                                    )
                                    .await;
                                    break;
                                }
                            }
                        }
                    };

                    let (round_tx, mut round_rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
                    let forward_tx = tx.clone();
                    let forward_rt = Arc::clone(&runtime_bg);
                    let requested_model = reply_model.clone();
                    let point = limits.point;
                    let window = runtime_bg
                        .projection
                        .relock()
                        .stated_window(&model, published);
                    let forward_task = tokio::spawn(async move {
                        // Dropping an in-flight SSE request loses its RoundOutcome. Keep the visible
                        // text and close any partial tool cards without ever executing their arguments.
                        let mut started = false;
                        let mut reported_model = None;
                        let mut text = String::new();
                        let mut usage = Vec::new();
                        let mut calls = Vec::new();
                        let mut emitted = false;
                        // A refusal the turn may still recover from is not the turn's error yet.
                        let mut held = None;
                        while let Some(mut event) = round_rx.recv().await {
                            emitted = true;
                            if let AgentEvent::Error { code, message, .. } = &event
                                && let Some(why) = overflow(None, &format!("{code}: {message}"))
                            {
                                held = Some((why, event));
                                continue;
                            }
                            // Stop may release a blocked send. Accumulate only deltas with
                            // a reserved place in the consumer's queue.
                            let Ok(slot) = forward_tx.reserve().await else {
                                break;
                            };
                            match &mut event {
                                AgentEvent::TurnStarted {
                                    turn_id,
                                    resume_handle,
                                    model,
                                } => {
                                    if model
                                        .as_deref()
                                        .and_then(crate::agent::concrete_model)
                                        .is_none()
                                    {
                                        model.clone_from(&requested_model);
                                    }
                                    reported_model.clone_from(model);
                                    started = true;
                                    if let Some(resp_id) = turn_id.as_deref() {
                                        forward_rt.record_provider_response_id(resp_id);
                                    }
                                    *resume_handle =
                                        Some(Box::new(forward_rt.snapshot_resume_handle()));
                                }
                                AgentEvent::TextDelta { text: delta, .. } => text.push_str(delta),
                                AgentEvent::Usage { usage: value } if !value.is_empty() => {
                                    value.model =
                                        reported_model.clone().or_else(|| requested_model.clone());
                                    value.input_breakdown = Some(sent_input);
                                    value.compact_at = Some(point);
                                    value.context_window = window;
                                    usage.push(value.clone())
                                }
                                AgentEvent::ToolCallStarted { call_id, name, .. } => {
                                    normalize_ui(name);
                                    calls.push((call_id.clone(), name.clone()))
                                }
                                AgentEvent::ToolCallFinished { call_id, name, .. } => {
                                    if let Some(name) = name {
                                        normalize_ui(name);
                                    }
                                    calls.retain(|(id, _)| id != call_id)
                                }
                                _ => {}
                            }
                            slot.send((my_gen, event));
                        }
                        (started, text, usage, calls, emitted, reported_model, held)
                    });

                    let mut redirected = false;
                    let mut round_result = tokio::select! {
                        biased;
                        _ = &mut cancel_rx => None,
                        result = transport.stream_round(provider, &http_req, round, &round_tx) => Some(result),
                        Ok(_) = steers.wait_for(|through| *through > messages.len()) => {
                            redirected = true;
                            None
                        }
                    };
                    drop(round_tx);
                    let (started, text, usage, calls, emitted, reported_model, held) =
                        forward_task.await.unwrap_or_default();
                    let refusal = match &round_result {
                        Some(Err(AgentError::Provider {
                            status, message, ..
                        })) => overflow(*status, message).map(|why| (why, too_large(why, message))),
                        Some(Ok(_)) => held.as_ref().map(|(why, event)| match event {
                            AgentEvent::Error { message, .. } => (*why, too_large(*why, message)),
                            _ => (*why, event.clone()),
                        }),
                        _ => None,
                    }
                    // Nothing was answered yet, so the same request can go again once it is shorter.
                    .filter(|_| !redirected && text.is_empty() && calls.is_empty());
                    if recoveries < MAX_RECOVERIES
                        && let Some((why, event)) = &refusal
                        && let Some(need) =
                            runtime_bg.recovery(*why, &messages, recoveries > 0).await
                    {
                        if let Overflow::Tokens(window) = why {
                            let learned = {
                                let mut projection = runtime_bg.projection.relock();
                                projection.refused(&model, *window, sent_input.total(), listed);
                                projection.clone()
                            };
                            // A reopened conversation need not be refused to learn it again. Not worth a failed turn.
                            let _ = runtime_bg
                                .journal(move |rt| rt.record_compaction(learned, &[], None))
                                .await;
                        }
                        if !usage.is_empty() {
                            // Refused in the stream, after the prompt was counted.
                            let _ = runtime_bg
                                .journal(move |rt| rt.record_step(None, &usage, false, None))
                                .await;
                        }
                        recoveries += 1;
                        refused = Some((need, event.clone()));
                        // The provider may have announced the turn before it refused.
                        round += u32::from(started);
                        continue;
                    }
                    let refusal = refusal.map(|(_, event)| event);
                    if let Some((_, event)) = held {
                        let event = refusal.clone().unwrap_or(event);
                        let _ = tx.send((my_gen, event)).await;
                    }
                    if !emitted
                        && let Some(Err(ref error)) = round_result
                        && let Some(delay) = retry_delay(error, attempt)
                    {
                        attempt += 1;
                        let _ = tx
                            .send((
                                my_gen,
                                AgentEvent::SessionStateChanged {
                                    state: SessionLifecycleState::Running,
                                    detail: Some(format!(
                                        "{} retry-after-ms={delay}",
                                        direct_turn_error_code(error)
                                    )),
                                },
                            ))
                            .await;
                        tokio::select! {
                            biased;
                            _ = &mut cancel_rx => round_result = None,
                            Ok(_) = steers.wait_for(|through| *through > messages.len()) => redirected = true,
                            _ = tokio::time::sleep(std::time::Duration::from_millis(delay)) => {
                                // A retry can outlive a Home grant or document.
                                next_req = (!reference.pending()).then_some(http_req);
                                continue;
                            }
                        }
                    }
                    attempt = 0;
                    // If the first request was interrupted before the provider announced the turn,
                    // the next request must still emit TurnStarted.
                    if started || round > 0 || !redirected {
                        round += 1;
                    }

                    // The transport has no RoundOutcome when cancelled or when its
                    // body fails. Use the forwarded text and usage in that case only.
                    // Never execute tool arguments from an incomplete stream.
                    let mut stream_error = None;
                    let cancelled = !redirected && round_result.is_none();
                    let mut outcome = match round_result {
                        Some(Ok(outcome)) if !redirected => outcome,
                        other => {
                            if redirected {
                                for (call_id, name) in calls {
                                    let _ = tx
                                        .send((
                                            my_gen,
                                            AgentEvent::ToolCallFinished {
                                                call_id,
                                                name: Some(name),
                                                output: Some(STEERED_TOOL_RESULT.to_owned()),
                                                is_error: true,
                                            },
                                        ))
                                        .await;
                                }
                            } else {
                                stream_error = other.and_then(Result::err);
                            }
                            RoundOutcome {
                                assistant_text: text,
                                usage,
                                tool_calls: Vec::new(),
                                finish_reason: TurnFinishReason::Interrupted,
                                terminal_event: None,
                            }
                        }
                    };

                    if reported_model.is_some() {
                        reply_model = reported_model;
                    }
                    for call in &mut outcome.tool_calls {
                        normalize_ui(&mut call.name);
                    }
                    for reading in &mut outcome.usage {
                        reading.input_breakdown = Some(sent_input);
                    }
                    let reply = if !outcome.assistant_text.is_empty()
                        || !outcome.tool_calls.is_empty()
                    {
                        let mut message = ConversationMessage::assistant_with_tools(
                            outcome.assistant_text,
                            outcome.tool_calls.clone(),
                        );
                        let mut meta = ReplyMeta {
                            model: reply_model.clone(),
                            thinking_level: turn_spec.effort.clone(),
                            ..Default::default()
                        };
                        for usage in &outcome.usage {
                            if let Some(fields) = crate::agent::message_usage::message_usage_json(
                                BackendId::DirectApi(provider),
                                usage,
                            ) {
                                meta.usage.extend(fields);
                            }
                        }
                        message.reply = Some(Box::new(meta));
                        Some(message)
                    } else {
                        None
                    };
                    let mut usage = outcome.usage;
                    if reply.is_some() {
                        recoveries = 0;
                    }
                    let counted = usage.iter().map(|reading| {
                        crate::agent::message_usage::prompt_tokens_of(
                            BackendId::DirectApi(provider),
                            reading,
                        )
                    });
                    let withdrawn = counted.max().and_then(|prompt| {
                        let mut projection = runtime_bg.projection.relock();
                        let withdrawn = projection.measured(prompt, sent_input.total());
                        withdrawn.then(|| projection.clone())
                    });
                    for reading in &mut usage {
                        if reading.model.is_none() {
                            reading.model.clone_from(&reply_model);
                        }
                        // As the live event said it, so a reopened conversation reads the same.
                        reading.compact_at = Some(limits.point);
                        reading.context_window = window;
                    }
                    let written = if reply.is_some() || !usage.is_empty() {
                        runtime_bg
                            .journal(move |rt| rt.record_step(reply, &usage, false, None))
                            .await
                    } else {
                        Ok(0)
                    };
                    if let Some(projection) = withdrawn {
                        // Else a reopened conversation would plan with it again. Not worth a failed turn.
                        let _ = runtime_bg
                            .journal(move |rt| rt.record_compaction(projection, &[], None))
                            .await;
                    }
                    if cancelled {
                        // record_end retries any unwritten response in its durable batch.
                        runtime_bg.finish_interrupted(&input).await;
                        break;
                    }
                    if let Some(error) = stream_error.or_else(|| written.err()) {
                        let event = refusal.unwrap_or_else(|| turn_error(&error));
                        let _ = tx.send((my_gen, event)).await;
                        runtime_bg
                            .finish_turn(my_gen, input.turn_id.clone(), TurnFinishReason::Error)
                            .await;
                        break;
                    }

                    if redirected {
                        continue;
                    }

                    if outcome.tool_calls.is_empty() || toolset.schemas.is_empty() {
                        let (terminal_turn_id, terminal_reason) = match outcome.terminal_event {
                            Some(AgentEvent::TurnFinished {
                                turn_id, reason, ..
                            }) => (turn_id, reason),
                            _ => (None, outcome.finish_reason),
                        };
                        if let Some(resp_id) = terminal_turn_id.as_deref() {
                            runtime_bg.record_provider_response_id(resp_id);
                        }
                        if terminal_reason.delivered()
                            && outcome.tool_calls.is_empty()
                            && runtime_bg
                                .continue_after_reply(my_gen, messages.len())
                                .await
                        {
                            continue;
                        }
                        if terminal_reason == TurnFinishReason::Completed
                            && outcome.tool_calls.is_empty()
                        {
                            toolset.completed();
                        }
                        runtime_bg
                            .finish_turn(
                                my_gen,
                                terminal_turn_id.or_else(|| input.turn_id.clone()),
                                terminal_reason,
                            )
                            .await;
                        break;
                    }

                    tool_rounds += 1;
                    if tool_rounds >= budget.limit {
                        let _ = tx
                            .send((
                                my_gen,
                                AgentEvent::Error {
                                    code: "max_tool_rounds".to_owned(),
                                    message: format!(
                                        "reached maximum tool rounds ({})",
                                        budget.limit
                                    ),
                                    retryable: false,
                                },
                            ))
                            .await;
                        runtime_bg
                            .finish_turn(my_gen, input.turn_id.clone(), TurnFinishReason::MaxTokens)
                            .await;
                        break;
                    }

                    let mut cancelled = false;
                    let mut journal_failed = false;
                    if stage != Stage::Delegating {
                        stage = Stage::Work;
                    }
                    let mut calls = outcome.tool_calls.into_iter().peekable();
                    let mut batch = ReadBatch::default();
                    while let Some(call) = calls.next() {
                        let read = is_read_only_tool(&call.name);
                        // Home reads must still dispatch through the live native
                        // host, never the file executor's parallel batch. An
                        // external or custom tool name alone grants no rights.
                        let home_read = super::home_read_tool(&call.name)
                            && host.as_ref().is_some_and(|(control, _)| {
                                control.native_tools().iter().any(|t| t.name == call.name)
                            });
                        // A shell command a turn scope lets run still runs with its read-only environment.
                        let mut control_env =
                            crate::agent::types::control_env(&runtime_bg.spec.env);
                        if runtime_bg.spec.hosted {
                            for key in [
                                crate::procs::SESSION_TAG_ENV,
                                crate::agent::worker_scratch::ENV,
                                crate::agent::lease::ENV,
                                crate::agent::lease::RESTART_ENV,
                            ] {
                                if let Some(value) = runtime_bg.spec.env.get(key) {
                                    control_env.insert(key.to_owned(), value.clone());
                                }
                            }
                        }
                        let approval_mode = runtime_bg.current_approval_mode();
                        let invocation = ToolInvocation {
                            approval_mode: if input.permission_scope.is_some() {
                                ApprovalMode::ReadOnly
                            } else if runtime_bg.spec.bot_coordinator
                                && matches!(
                                    call.name.as_str(),
                                    "write_file" | "edit_file" | "apply_patch"
                                )
                                && approval_mode == ApprovalMode::FullAccess
                            {
                                ApprovalMode::AutoApprove
                            } else {
                                approval_mode
                            },
                            control_env,
                            call_id: call.call_id.clone(),
                            name: call.name.clone(),
                            arguments: crate::agent::permission_scope::scoped_arguments(
                                input.permission_scope,
                                &call.name,
                                &call.arguments,
                            ),
                            cwd: runtime_bg.spec.cwd.clone(),
                        };

                        // A host-issued turn scope (a bot's memory upkeep) narrows this turn first:
                        // what it refuses never reaches the session's approval policy, whatever that allows.
                        let scope_denial = input.permission_scope.and_then(|scope| {
                            crate::agent::permission_scope::tool_refusal(
                                scope,
                                &call.name,
                                &call.arguments,
                            )
                            .map(|message| {
                                policy_denied_tool_result(
                                    scope.name(),
                                    "policy_denied",
                                    &call.name,
                                    message,
                                )
                            })
                        });
                        let scope_denial = scope_denial.or_else(|| {
                            (runtime_bg.spec.bot_coordinator
                                && crate::agent::bot_guard::refuses(
                                    &runtime_bg.spec.cwd,
                                    &runtime_bg.spec.cwd,
                                    if matches!(call.name.as_str(), "edit_file" | "apply_patch") {
                                        "write_file"
                                    } else {
                                        &call.name
                                    },
                                    &call.arguments,
                                ))
                            .then(|| {
                                policy_denied_tool_result(
                                    "bot_coordinator",
                                    "policy_denied",
                                    &call.name,
                                    crate::agent::bot_guard::policy().refusal.clone(),
                                )
                            })
                        });
                        // Only this native operation is automatic. Never pass an exempted string to a shell.
                        let cleanup = if call.name == "run_command"
                            && invocation.approval_mode != ApprovalMode::ReadOnly
                            && !runtime_bg.spec.bot_coordinator
                            && runtime_bg.spec.hosted
                            && call.arguments.get("cwd").is_none()
                            && let Some(scratch) = &runtime_bg.spec.worker_scratch
                            && let Some(command) = call.arguments["command"].as_str()
                            && let Some(target) = scratch.target(command)
                        {
                            Some((Arc::clone(scratch), target))
                        } else {
                            None
                        };
                        // Enforce session approval policy before executing any non-read-only tool.
                        let policy_denial: Option<String> = if *steers.borrow() > messages.len() {
                            // Answer the rest of the batch too, without running or asking about it.
                            Some(STEERED_TOOL_RESULT.to_owned())
                        } else if scope_denial.is_some() {
                            scope_denial
                        } else if (turn_spec.bot_coordinator || turn_spec.user_mcp.is_some())
                            && call.name.starts_with("mcp__")
                            && !toolset.schemas.iter().any(|tool| tool.name == call.name)
                        {
                            // A stale MCP call must not fall through to a custom executor or an approval card.
                            Some(policy_denied_tool_result(
                                "bot_coordinator",
                                "not_allowed",
                                &call.name,
                                "MCP tool is unavailable for this turn.".into(),
                            ))
                        } else if cleanup.is_none()
                            && call.name == "run_command"
                            && let Some(scratch) = &runtime_bg.spec.worker_scratch
                            && call.arguments["command"]
                                .as_str()
                                .is_some_and(|cmd| scratch.mentions_deletion(cmd))
                        {
                            Some(policy_denied_tool_result(
                                "worker_scratch", "policy_denied", &call.name,
                                "Use a standalone deletion of one directory directly under MOMO_SCRATCH_DIR.".into(),
                            ))
                        } else if read
                            || home_read
                            || cleanup.is_some()
                            || toolset.is_loader(&call.name)
                        {
                            None
                        } else {
                            match approval_mode {
                                ApprovalMode::FullAccess | ApprovalMode::AutoApprove => None,
                                ApprovalMode::ReadOnly => Some(policy_denied_tool_result(
                                    "read_only",
                                    "policy_denied",
                                    &call.name,
                                    format!(
                                        "Tool `{}` is blocked by ReadOnly approval policy",
                                        call.name
                                    ),
                                )),
                                ApprovalMode::Ask => {
                                    if runtime_bg.allow_session_grants.load(Ordering::SeqCst)
                                        && runtime_bg.session_approved.load(Ordering::SeqCst)
                                    {
                                        None
                                    } else {
                                        // Held before the card goes out, so an answer that comes at once finds it.
                                        let held = runtime_bg.hold_approval(&call.call_id);
                                        let _ = tx
                                            .send((
                                                my_gen,
                                                AgentEvent::ApprovalRequested {
                                                    request_id: call.call_id.clone(),
                                                    kind: classify_tool_approval_kind(&call.name),
                                                    tool_name: Some(call.name.clone()),
                                                    summary: format!(
                                                        "Approve `{}`: {}",
                                                        call.name, call.arguments
                                                    ),
                                                    payload: Some(Box::new(json!({
                                                        "tool": call.name,
                                                        "arguments": call.arguments,
                                                    }))),
                                                },
                                            ))
                                            .await;
                                        // The person's answer through the lane's approval card (`respond_approval`);
                                        // a Stop meanwhile ends the turn with the call unrun.
                                        let decision = tokio::select! {
                                            answer = held => Some(answer.unwrap_or(ApprovalDecision::Cancelled)),
                                            _ = &mut cancel_rx => None,
                                        };
                                        let Some(decision) = decision else {
                                            runtime_bg.drop_approval(&call.call_id);
                                            runtime_bg.finish_interrupted(&input).await;
                                            cancelled = true;
                                            break;
                                        };
                                        match decision {
                                            ApprovalDecision::AllowOnce => None,
                                            ApprovalDecision::AllowSession => {
                                                if runtime_bg
                                                    .allow_session_grants
                                                    .load(Ordering::SeqCst)
                                                {
                                                    runtime_bg
                                                        .session_approved
                                                        .store(true, Ordering::SeqCst);
                                                    None
                                                } else {
                                                    Some(policy_denied_tool_result(
                                                        "ask",
                                                        "approval_denied",
                                                        &call.name,
                                                        format!(
                                                            "Session approval for `{}` is not permitted under always-ask policy",
                                                            call.name
                                                        ),
                                                    ))
                                                }
                                            }
                                            ApprovalDecision::Deny { reason } => {
                                                Some(policy_denied_tool_result(
                                                    "ask",
                                                    "approval_denied",
                                                    &call.name,
                                                    reason.unwrap_or_else(|| {
                                                        format!(
                                                            "Execution of `{}` was denied by user",
                                                            call.name
                                                        )
                                                    }),
                                                ))
                                            }
                                            ApprovalDecision::Cancelled => {
                                                Some(policy_denied_tool_result(
                                                    "ask",
                                                    "approval_cancelled",
                                                    &call.name,
                                                    format!(
                                                        "Approval for `{}` was cancelled",
                                                        call.name
                                                    ),
                                                ))
                                            }
                                        }
                                    }
                                }
                            }
                        };

                        let result = if let Some(denied_json) = policy_denial {
                            Some(ToolExecutionResult {
                                output: denied_json,
                                is_error: true,
                            })
                        } else {
                            // Recorded before it runs: a crash while it runs shows it interrupted, never runs it again.
                            let started = TurnCheckpoint::tool_started(
                                &call.call_id,
                                &call.name,
                                &call.arguments,
                            );
                            if let Err(error) = runtime_bg
                                .journal(move |rt| rt.checkpoint_turn(started))
                                .await
                            {
                                emit_turn_error(
                                    &tx,
                                    my_gen,
                                    &error,
                                    input.turn_id.clone(),
                                    &runtime_bg,
                                )
                                .await;
                                journal_failed = true;
                                break;
                            }
                            // The call is whole and runs now: its card turns from streaming to running.
                            let _ = tx
                                .send((
                                    my_gen,
                                    AgentEvent::ToolCallStarted {
                                        call_id: call.call_id.clone(),
                                        name: call.name.clone(),
                                        arguments: Some(Box::new(call.arguments.clone())),
                                    },
                                ))
                                .await;
                            if toolset.is_loader(&call.name) {
                                let loaded = toolset.load(&call.arguments, &mcp);
                                if !loaded.is_error
                                    && call.arguments["names"].as_array().is_some_and(|names| {
                                        names
                                            .iter()
                                            .filter_map(Value::as_str)
                                            .any(|name| mcp.deferred.contains_key(name))
                                    })
                                {
                                    discovered = false;
                                }
                                Some(loaded)
                            } else if call.name == "read_file"
                                && input.permission_scope.is_none()
                                && let Some(id) = call.arguments["path"].as_str().and_then(|path| {
                                    path.strip_prefix(crate::agent::tool_output::PREFIX)
                                })
                            {
                                let text = runtime_bg.outputs.read(id, &call.arguments).await;
                                Some(ToolExecutionResult {
                                    is_error: text.is_none(),
                                    output: text.unwrap_or_else(|| "Output unavailable.".into()),
                                })
                            } else if read {
                                batch.start(Arc::clone(&tool_executor), invocation);
                                None
                            } else {
                                let execute = async {
                                    if let Some((scratch, target)) = cleanup {
                                        let result = tokio::task::spawn_blocking(move || {
                                            scratch.remove_copy(&target)
                                        })
                                        .await;
                                        let error = match result {
                                            Ok(Ok(())) => None,
                                            Ok(Err(e)) => Some(e.to_string()),
                                            Err(e) => Some(e.to_string()),
                                        };
                                        Ok(ToolExecutionResult {
                                            is_error: error.is_some(),
                                            output: error
                                                .unwrap_or_else(|| "Removed scratch copy.".into()),
                                        })
                                    } else if let Some((control, tab)) = &host
                                        && control
                                            .native_tools()
                                            .iter()
                                            .any(|tool| tool.name == call.name)
                                    {
                                        let result = control
                                            .native_tool(
                                                tab,
                                                &runtime_bg.spec.session_id,
                                                &native_session,
                                                &invocation,
                                            )
                                            .await;
                                        Ok(ToolExecutionResult {
                                            output: result.text,
                                            is_error: result.is_error,
                                        })
                                    } else if let Some((control, tab)) = &gui
                                        && control
                                            .gui_tools()
                                            .iter()
                                            .any(|tool| tool.name == call.name)
                                    {
                                        let result = control
                                            .gui_tool(
                                                tab,
                                                &native_session,
                                                &call.name,
                                                invocation.arguments.clone(),
                                                Some(call.call_id.as_str()),
                                            )
                                            .await;
                                        Ok(ToolExecutionResult {
                                            output: result.text,
                                            is_error: result.is_error,
                                        })
                                    } else if mcp.server_fingerprint(&call.name).is_some()
                                        && (runtime_bg.current_approval_mode() != mode
                                            || !mcp.is_current(&turn_spec, backend))
                                    {
                                        Ok(ToolExecutionResult {
                                            is_error: true,
                                            output: "not_allowed".into(),
                                        })
                                    } else if let Some(result) =
                                        mcp.call(&call.name, &invocation.arguments).await
                                    {
                                        Ok(result)
                                    } else {
                                        tool_executor.execute(invocation).await
                                    }
                                };
                                let exec_result = tokio::select! {
                                    biased;
                                    _ = &mut cancel_rx => None,
                                    Ok(_) = steers.wait_for(|through| *through > messages.len()) => Some(Ok(ToolExecutionResult {
                                        output: STEERED_TOOL_RESULT.to_owned(),
                                        is_error: true,
                                    })),
                                    res = execute => Some(res),
                                };
                                let Some(exec_result) = exec_result else {
                                    runtime_bg.finish_interrupted(&input).await;
                                    cancelled = true;
                                    break;
                                };
                                Some(exec_result.unwrap_or_else(|error| ToolExecutionResult {
                                    output: error.to_string(),
                                    is_error: true,
                                }))
                            }
                        };

                        if call.name == "momo_find"
                            && result
                                .as_ref()
                                .is_some_and(|r| remember_mcp_hits(&mut search_hits, r))
                        {
                            discovered = false;
                        }
                        batch.calls.push((call, result));
                        if read
                            && calls
                                .peek()
                                .is_some_and(|next| is_read_only_tool(&next.name))
                        {
                            continue;
                        }
                        let mut interrupted = false;
                        if !batch.tasks.is_empty() {
                            tokio::select! {
                                biased;
                                _ = &mut cancel_rx => {
                                    runtime_bg.finish_interrupted(&input).await;
                                    cancelled = true;
                                    break;
                                }
                                true = async { steers.wait_for(|through| *through > messages.len()).await.is_ok() } => {
                                    batch.tasks.shutdown().await;
                                    interrupted = true;
                                }
                                () = batch.finish() => {}
                            }
                        }
                        for (call, result) in batch.calls.drain(..) {
                            let ToolExecutionResult { output, is_error } =
                                result.unwrap_or_else(|| ToolExecutionResult {
                                    output: if interrupted {
                                        STEERED_TOOL_RESULT.into()
                                    } else {
                                        "Read task failed".into()
                                    },
                                    is_error: true,
                                });
                            let _ = tx
                                .send((
                                    my_gen,
                                    AgentEvent::ToolCallFinished {
                                        call_id: call.call_id.clone(),
                                        name: Some(call.name.clone()),
                                        output: Some(output.clone()),
                                        is_error,
                                    },
                                ))
                                .await;
                            budget.observe(&call, &output, is_error);
                            if is_error {
                                stage = Stage::Recovery;
                            } else if stage != Stage::Recovery && call.name == "momo_session_open" {
                                stage = Stage::Delegating;
                            }
                            if let Some((adaptive, _)) = &mut effort.auto {
                                let command =
                                    call.arguments["command"].as_str().unwrap_or_default();
                                adaptive.observe(&call.name, command, &output, is_error);
                            }
                            // Never journal an expiring archive link in place of the result.
                            let preview = if !is_error
                                && call.name == "run_command"
                                && output.starts_with("exit_code: 0\n")
                                && tools.iter().any(|t| t.name == "read_file")
                                && let Some(command) = call.arguments["command"].as_str()
                            {
                                runtime_bg.outputs.preview(command, &output).await
                            } else {
                                None
                            };
                            let confirmed = TurnCheckpoint::tool_result(
                                &call.call_id,
                                Some(&call.name),
                                &output,
                                is_error,
                            );
                            let mut message = ConversationMessage::tool_result(
                                call.call_id,
                                call.name,
                                output,
                                is_error,
                            );
                            message.preview = preview;
                            if let Err(error) = runtime_bg
                                .journal(move |rt| {
                                    rt.record_step(Some(message), &[], false, Some(confirmed))
                                })
                                .await
                            {
                                emit_turn_error(
                                    &tx,
                                    my_gen,
                                    &error,
                                    input.turn_id.clone(),
                                    &runtime_bg,
                                )
                                .await;
                                journal_failed = true;
                                break;
                            }
                        }
                        if journal_failed || budget.repeats >= 3 {
                            break;
                        }
                    }
                    if cancelled || journal_failed {
                        break;
                    }
                    if budget.repeats >= 3 {
                        let _ = tx
                            .send((
                                my_gen,
                                AgentEvent::Error {
                                    code: "repeated_tool_error".into(),
                                    message:
                                        "Stopped after three consecutive identical tool errors"
                                            .into(),
                                    retryable: false,
                                },
                            ))
                            .await;
                        runtime_bg
                            .finish_turn(my_gen, input.turn_id.clone(), TurnFinishReason::Error)
                            .await;
                        break;
                    }
                    if let Some((adaptive, levels)) = &mut effort.auto
                        && let Some(next) = adaptive.next_round(levels)
                    {
                        effort.level = Some(next);
                    }
                }

                runtime_bg.active_cancel.finish(turn_gen);
            }));

            let admit = ready.await.map_err(|error| AgentError::Transport {
                message: format!("Direct API turn startup failed: {error}"),
            })??;
            let _ = admit.send(());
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
            let runtime = runtime?;
            crate::agent::attachments::validate(backend, &input.attachments)?;
            let _task = runtime.turn_task.lock().await;
            let mut steering = runtime.steering.lock().await;
            // Untagged callers also use this method to seed a session's history while idle.
            if input.turn_gen.is_some() && input.turn_gen != steering.active {
                return Err(AgentError::UnsupportedCapability {
                    backend,
                    capability: "mid_turn_steer".to_owned(),
                });
            }
            let effort = RoundEffort::new(&input);
            let idle = steering.active.is_none();
            let message = ConversationMessage::user_input(
                input.prompt,
                input.attachments,
                input.turn_id.as_deref(),
            );
            let index = runtime
                .journal(move |rt| rt.record_step(Some(message), &[], idle, None))
                .await?;
            steering.pending_effort = Some(effort);
            runtime.steered_through.send_replace(index + 1);
            Ok(())
        })
    }

    fn interrupt<'a>(&'a self, session: &'a AgentSession) -> BoxFuture<'a, Result<(), AgentError>> {
        let runtime = lookup_session(&self.sessions, session);
        Box::pin(async move {
            let runtime = runtime?;
            let _task = runtime.turn_task.lock().await;
            let _ = runtime.cancel_active_turn().await;
            Ok(())
        })
    }

    /// Ask mode holds a tool call until the person answers its card (`respond_approval`).
    fn answers_approvals(&self) -> bool {
        true
    }

    fn offers_session_approval(&self, session_id: &str, request_id: &str) -> bool {
        // Sessions are keyed by instance: the newest one of this session id is the live one.
        self.sessions
            .relock()
            .iter()
            .filter(|(_, runtime)| runtime.spec.session_id == session_id)
            .max_by_key(|(instance, _)| **instance)
            .is_some_and(|(_, runtime)| {
                runtime.allow_session_grants.load(Ordering::SeqCst)
                    && runtime.current_approval_mode() != ApprovalMode::ReadOnly
                    && runtime.holds_approval(request_id)
            })
    }

    fn respond_approval<'a>(
        &'a self,
        session: &'a AgentSession,
        request_id: &'a str,
        decision: ApprovalDecision,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        // A session that is gone has no turn left to run the call.
        let runtime = lookup_session(&self.sessions, session).ok();
        Box::pin(async move {
            if let Some(runtime) = runtime {
                runtime.answer_approval(request_id, decision);
            }
            Ok(())
        })
    }

    fn hibernate<'a>(
        &'a self,
        session: &'a mut AgentSession,
    ) -> BoxFuture<'a, Result<ResumeHandle, AgentError>> {
        let instance_id = session.instance_id();
        let session_id = session.id().to_owned();
        let backend = self.id();
        let sessions = Arc::clone(&self.sessions);
        let runtime = sessions.relock().get(&instance_id).cloned();
        Box::pin(async move {
            let handle = if let Some(rt) = runtime {
                let _task = rt.settle_turn().await?;
                rt.journal(DirectSessionRuntime::flush_checkpoint).await?;
                sessions.relock().remove(&instance_id);
                rt.finish_session(SessionLifecycleState::Hibernated);
                rt.snapshot_resume_handle()
            } else {
                session.resume_handle().cloned().unwrap_or_else(|| {
                    ResumeHandle::new(
                        backend,
                        format_direct_resume_id(&sanitize_journal_id(&session_id)),
                    )
                })
            };
            Ok(session.mark_hibernated(handle))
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
        Box::pin(async move {
            let runtime = runtime?;
            runtime.set_approval_policy_values(mode, allow_session_grants);
            Ok(())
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
        let runtime = lookup_session(&self.sessions, session);
        Box::pin(async move {
            let Ok(runtime) = runtime else {
                return Vec::new();
            };
            let history = runtime.history.relock().clone();
            let count = history.len();
            let timestamps = runtime
                .journal(move |rt| {
                    Ok(rt
                        .journal_store
                        .as_ref()
                        .and_then(|store| store.load(&rt.journal_id).ok())
                        .map(|snap| snap.message_timestamps)
                        .filter(|ts| ts.len() == count)
                        .unwrap_or_default())
                })
                .await
                .unwrap_or_default();
            crate::agent::journal::conversation_messages_to_omp_transcript_with_timestamps(
                history,
                &timestamps,
            )
        })
    }

    fn stop<'a>(&'a self, session: &'a mut AgentSession) -> BoxFuture<'a, Result<(), AgentError>> {
        let instance_id = session.instance_id();
        let sessions = Arc::clone(&self.sessions);
        let runtime = sessions.relock().get(&instance_id).cloned();
        Box::pin(async move {
            let result = if let Some(rt) = runtime {
                let task = rt.settle_turn().await;
                let sync = rt
                    .journal(|rt| {
                        let mut writer = rt.writer.relock();
                        if let Some(store) = &rt.journal_store {
                            writer.retry(store, &rt.journal_id)?;
                        }
                        writer.file.sync()
                    })
                    .await;
                sessions.relock().remove(&instance_id);
                rt.finish_session(SessionLifecycleState::Stopped);
                task.and(sync)
            } else {
                Ok(())
            };
            session.mark_stopped();
            result
        })
    }
}

pub fn direct_turn_error_code(error: &AgentError) -> &'static str {
    if let AgentError::Provider {
        status, message, ..
    } = error
    {
        let lower = message.to_ascii_lowercase();
        if *status == Some(402)
            || crate::usage::rotation::account_exhausted("", message)
            || lower.contains("usage_limit")
            || lower.contains("usage limit")
            || lower.contains("resource_exhausted")
        {
            return "account_quota_exhausted";
        }
        if *status == Some(429)
            || lower.contains("rate_limit_error")
            || lower.contains("rate_limit_exceeded")
            || lower.contains("too many requests")
        {
            return "rate_limit_error";
        }
    }
    error.code()
}

fn turn_error(error: &AgentError) -> AgentEvent {
    AgentEvent::Error {
        code: direct_turn_error_code(error).to_owned(),
        message: error.to_string(),
        retryable: error.is_retryable(),
    }
}

async fn emit_turn_error(
    tx: &DirectEvents,
    turn_gen: Option<u64>,
    error: &AgentError,
    turn_id: Option<String>,
    runtime: &Arc<DirectSessionRuntime>,
) {
    let _ = tx.send((turn_gen, turn_error(error))).await;
    runtime
        .finish_turn(turn_gen, turn_id, TurnFinishReason::Error)
        .await;
}

/// What a request of `spec` to `provider` may carry in a `window` of tokens.
fn request_limits(
    provider: DirectApiProvider,
    spec: &SessionSpec,
    tools: &[ToolSchema],
    window: u64,
) -> Limits {
    let output = max_output(provider, spec);
    let tools = tools.iter().map(|tool| {
        16 + estimate_tokens(&tool.description) + estimate_tokens(&tool.input_schema.to_string())
    });
    let system = spec.system_prompt.as_deref().map_or(0, estimate_tokens);
    Limits::new(window, output.map(u64::from), system + tools.sum::<u64>())
}

/// The output a request of `spec` names. Anthropic takes none without one.
fn max_output(provider: DirectApiProvider, spec: &SessionSpec) -> Option<u32> {
    spec.api_config
        .as_ref()
        .and_then(|config| config.max_output_tokens)
        .or((provider == DirectApiProvider::Anthropic).then_some(DEFAULT_ANTHROPIC_MAX_TOKENS))
}

/// Lowers the output `request` asks for to `limit`, so that what the limits left room for is what is sent.
fn cap_output(request: &mut DirectApiHttpRequest, limit: Option<u64>) {
    let Some(limit) = limit else { return };
    for key in ["max_tokens", "max_output_tokens"] {
        if let Some(asked) = request.body.get_mut(key)
            && asked.as_u64().is_some_and(|asked| asked > limit)
        {
            *asked = Value::from(limit);
        }
    }
}

/// The end of a turn whose own message is refused as too large, once everything else a request can leave out is gone.
fn too_large(why: Overflow, provider: &str) -> AgentEvent {
    let advice = match why {
        Overflow::Images => {
            "The pictures in your latest message are too many or too large for this model. Attach fewer or smaller \
             ones and send it again."
        }
        Overflow::Tokens(_) | Overflow::Payload => {
            "Your latest message and its attachments do not fit this model, even with the earlier conversation \
             summarized. Shorten the message, attach less or choose a model with a larger context window."
        }
    };
    AgentEvent::Error {
        code: "input_too_large".to_owned(),
        message: format!("{advice} The provider said: {provider}"),
        retryable: false,
    }
}

/// A scripted provider stream and its turns, for this module's tests and `momo-core`'s (`test-support`).
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use std::collections::VecDeque;

    use super::*;

    /// The first event of an Anthropic answer: the prompt is counted, nothing is said yet.
    pub const COUNTED_PROMPT: &str = concat!(
        "event: message_start\n",
        r#"data: {"type":"message_start","message":{"id":"m","model":"claude-sonnet-4-6","usage":{"input_tokens":20,"cache_read_input_tokens":900,"output_tokens":1}}}"#,
        "\n\n"
    );

    /// An SSE body that stops after usage and a text delta, before message_stop.
    pub struct PartialStream {
        pub fail: bool,
    }

    impl SseTransport for PartialStream {
        fn stream_round<'a>(
            &'a self,
            provider: DirectApiProvider,
            _: &'a DirectApiHttpRequest,
            round: u32,
            tx: &'a mpsc::Sender<AgentEvent>,
        ) -> BoxFuture<'a, Result<RoundOutcome, AgentError>> {
            Box::pin(async move {
                let mut parser = DirectSseParser::new(provider);
                let mut collector = RoundCollector::new(round);
                let body = concat!(
                    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"model\":\"claude-sonnet-4-6\",\"usage\":{\"input_tokens\":9}}}\n\n",
                    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"visible\"}}\n\n",
                    "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{},\"usage\":{\"output_tokens\":2}}\n\n"
                );
                for event in parser.feed_bytes(body.as_bytes())? {
                    collector.accept(event, tx).await;
                }
                if self.fail {
                    return Err(AgentError::Transport {
                        message: "incomplete body".into(),
                    });
                }
                std::future::pending().await
            })
        }
    }

    pub struct ScriptedSseTransport {
        rounds: StdMutex<VecDeque<String>>,
        captured_requests: StdMutex<Vec<DirectApiHttpRequest>>,
    }

    impl ScriptedSseTransport {
        pub fn new(rounds: Vec<String>) -> Self {
            Self {
                rounds: StdMutex::new(rounds.into()),
                captured_requests: StdMutex::new(Vec::new()),
            }
        }

        pub fn captured(&self) -> Vec<DirectApiHttpRequest> {
            self.captured_requests.relock().clone()
        }
    }

    impl SseTransport for ScriptedSseTransport {
        fn stream_round<'a>(
            &'a self,
            provider: DirectApiProvider,
            request: &'a DirectApiHttpRequest,
            round: u32,
            tx: &'a mpsc::Sender<AgentEvent>,
        ) -> BoxFuture<'a, Result<RoundOutcome, AgentError>> {
            self.captured_requests.relock().push(request.clone());
            let sse = self.rounds.relock().pop_front().unwrap_or_default();
            Box::pin(async move {
                let mut parser = DirectSseParser::new(provider);
                let chunks: Vec<Vec<u8>> = sse.as_bytes().chunks(31).map(<[u8]>::to_vec).collect();
                drive_sse_round(chunks, &mut parser, round, tx).await
            })
        }
    }

    pub fn scripted_round(calls: &[(&str, &str, &str)]) -> String {
        let mut out = String::from(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m_s\",\"model\":\"claude-sonnet-4-6\",\"usage\":{\"input_tokens\":10}}}\n\n",
        );
        if calls.is_empty() {
            out.push_str("event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Done.\"}}\n\n");
        }
        for (index, (id, name, input)) in calls.iter().enumerate() {
            let start = json!({"type":"content_block_start","index":index,"content_block":{"type":"tool_use","id":id,"name":name}});
            let delta = json!({"type":"content_block_delta","index":index,"delta":{"type":"input_json_delta","partial_json":input}});
            out.push_str(&format!("event: content_block_start\ndata: {start}\n\nevent: content_block_delta\ndata: {delta}\n\n"));
        }
        let stop = if calls.is_empty() {
            "end_turn"
        } else {
            "tool_use"
        };
        out.push_str(&format!("event: message_delta\ndata: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"{stop}\"}},\"usage\":{{\"output_tokens\":4}}}}\n\nevent: message_stop\ndata: {{\"type\":\"message_stop\"}}\n\n"));
        out
    }

    pub async fn finished_turn(
        rx: &mut crate::agent::adapter::AgentEventStream,
    ) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        while let Some(ev) = rx.recv().await {
            let done = matches!(ev, AgentEvent::TurnFinished { .. });
            events.push(ev);
            if done {
                break;
            }
        }
        events
    }
}

#[cfg(test)]
pub mod tests {
    pub use super::test_support::{ScriptedSseTransport, finished_turn, scripted_round};
    use std::fs;

    use super::*;
    use crate::agent::backends::test_steps::{send_text, start_session};
    use crate::agent::tools::LocalToolExecutor;
    use crate::agent::types::DirectApiConfig;

    #[test]
    fn summary_model_preserves_nested_ids_and_rejects_invalid_settings() {
        let provider = DirectApiProvider::OpenRouter;
        for value in [
            " OpenRouter/vendor/model:free ",
            "openrouter:vendor/model:free",
        ] {
            assert_eq!(
                summary_model_for(provider, value),
                Some("vendor/model:free")
            );
        }
        for value in [
            "openai/model",
            "model",
            "openrouter:",
            "openrouter//model",
            "openrouter:vendor//model",
            "openrouter:vendor/",
            "openrouter::model",
            "openrouter/model:",
            "openrouter:model id",
            "openrouter:a\0b",
            "openrouter/@default",
        ] {
            assert_eq!(summary_model_for(provider, value), None, "{value:?}");
        }
    }

    #[tokio::test]
    async fn summary_model_from_preferences_reaches_an_open_chat_only_for_compaction() {
        use crate::prefs::ipc::{ipc_get, ipc_set};
        let _guard = crate::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::test_ipc_context(Some(1379), None);
        ctx.user_data = Some(dir.path().into());
        let key = "directSummaryModel";
        let set = |value: &str| ipc_set(ctx.clone(), vec![json!({"key":key,"value":value})], None);
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            scripted_round(&[]).replace("Done.", &"details ".repeat(500)),
            scripted_round(&[]),
            scripted_round(&[]).replace("Done.", "## Goal: Ship"),
            scripted_round(&[]),
        ]));
        let adapter =
            DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                .with_api_key("test")
                .with_transport(transport.clone())
                .with_journal_dir(dir.path().join("journals"));
        let mut spec = SessionSpec::new("summary-pref", dir.path());
        spec.model = Some("chat-model".into());
        let mut session = adapter.start(spec).await.unwrap();
        for text in ["the goal ".repeat(300), "next".into()] {
            send_text(&adapter, &session, text).await;
            finished_turn(session.events_mut().unwrap()).await;
        }
        set("anthropic/small-model").await.unwrap();
        crate::prefs::flush(std::time::Duration::from_secs(5));
        let disk: Value =
            serde_json::from_slice(&fs::read(dir.path().join("prefs.json")).unwrap()).unwrap();
        assert_eq!(disk[key], "anthropic/small-model");
        let previous = crate::accounts::shared_registry();
        crate::accounts::set_shared_registry_for_test(Some(crate::accounts::registry_for_dir(
            dir.path(),
        )));
        let mut compact = TurnInput::text("");
        compact.compact = Some(String::new());
        let sent = adapter.send_turn(&session, compact).await;
        crate::accounts::set_shared_registry_for_test(Some(previous));
        sent.unwrap();
        finished_turn(session.events_mut().unwrap()).await;
        send_text(&adapter, &session, "continue").await;
        finished_turn(session.events_mut().unwrap()).await;
        adapter.stop(&mut session).await.unwrap();
        let requests = transport.captured();
        assert_eq!(
            requests
                .iter()
                .map(|r| r.body["model"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["chat-model", "chat-model", "small-model", "chat-model"]
        );
        assert!(set("wrong/invalid").await.is_err());
        let get = || ipc_get(ctx.clone(), vec![json!({"key":key})]);
        assert_eq!(get().await.unwrap(), Some(json!("anthropic/small-model")));
        set("").await.unwrap();
        assert_eq!(get().await.unwrap(), Some(json!("")));
        crate::prefs::flush(std::time::Duration::from_secs(5));
    }

    #[test]
    fn summary_model_overrides_stay_with_the_current_account() {
        let mut spec = SessionSpec::new("summary", ".");
        let resolve = |spec: &SessionSpec, env| {
            configured_summary_model(DirectApiProvider::Anthropic, spec, env, || {
                Some(json!("anthropic/stored"))
            })
        };
        assert_eq!(resolve(&spec, None).as_deref(), Some("stored"));
        assert_eq!(
            resolve(&spec, Some("anthropic:from-env")).as_deref(),
            Some("from-env")
        );
        assert_eq!(resolve(&spec, Some("openai/wrong-provider")), None);
        assert_eq!(resolve(&spec, Some("bare")), None);
        spec.env.insert(SUMMARY_ENV.into(), "session".into());
        assert_eq!(
            resolve(&spec, Some("anthropic:env")).as_deref(),
            Some("session")
        );
        spec.isolated_env
            .insert(SUMMARY_ENV.into(), "anthropic/private".into());
        assert_eq!(resolve(&spec, None).as_deref(), Some("private"));
        assert_eq!(
            configured_summary_model(DirectApiProvider::OpenAi, &spec, None, || None),
            None
        );
    }

    #[tokio::test]
    async fn a_home_reference_is_user_data_only_and_rechecked_on_each_tool_round() {
        use crate::agent::backends::context_compiler::TurnReference;
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("note.txt"), "ok").unwrap();
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            tool_use_round("read"),
            scripted_round(&[]),
            scripted_round(&[]),
        ]));
        let adapter = DirectApiAdapter::new(
            DirectApiProvider::Anthropic,
            Arc::new(LocalToolExecutor::with_root(dir.path())),
        )
        .with_api_key("test")
        .with_transport(transport.clone());
        let mut session = adapter
            .start(SessionSpec::new("home-reference", dir.path()))
            .await
            .unwrap();
        let mut input = TurnInput::text("inspect");
        input.system_prompt = Some("standing rules".into());
        let allowed = std::sync::atomic::AtomicBool::new(true);
        let reference = TurnReference::new(move || {
            allowed
                .swap(false, Ordering::SeqCst)
                .then(|| "\n\nprivate-example".into())
        });
        reference
            .scope(adapter.send_turn(&session, input))
            .await
            .unwrap();
        finished_turn(session.events_mut().unwrap()).await;
        adapter
            .send_turn(&session, TurnInput::text("again"))
            .await
            .unwrap();
        finished_turn(session.events_mut().unwrap()).await;
        let requests = transport.captured();
        assert_eq!(requests.len(), 3);
        let first = &requests[0].body;
        assert_eq!(first["messages"][0]["role"], "user");
        assert!(
            first["messages"][0]["content"]
                .to_string()
                .contains("private-example")
        );
        assert_eq!(first.to_string().matches("private-example").count(), 1);
        for request in &requests[1..] {
            assert!(!request.body.to_string().contains("private-example"));
        }
        assert!(
            !json!(adapter.session_messages(&session).await)
                .to_string()
                .contains("private-example")
        );
        adapter.stop(&mut session).await.unwrap();
    }

    #[tokio::test]
    async fn low_worker_keeps_the_work_prefix_across_turns_until_permissions_change() {
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            tool_use_round("read"),
            scripted_round(&[]),
            scripted_round(&[]),
            tool_use_round("again"),
            scripted_round(&[]),
            scripted_round(&[]),
        ]));
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("note.txt"), "hello").unwrap();
        let adapter = DirectApiAdapter::new(
            DirectApiProvider::Anthropic,
            Arc::new(LocalToolExecutor::with_root(dir.path())),
        )
        .with_api_key("test")
        .with_transport(transport.clone());
        let mut session = adapter
            .start(SessionSpec::new("worker", dir.path()))
            .await
            .unwrap();
        for turn in 0..4 {
            if turn == 3 {
                adapter
                    .set_approval_mode(&session, ApprovalMode::AutoApprove)
                    .await
                    .unwrap();
            }
            let mut input = TurnInput::text(format!("inspect {turn}"));
            input.effort = Some("low".into());
            input.tool_role = crate::agent::effort::Role::Worker;
            input.system_prompt = Some("Read the files and check each result.\n".repeat(100));
            adapter.send_turn(&session, input).await.unwrap();
            finished_turn(session.events_mut().unwrap()).await;
        }
        adapter.stop(&mut session).await.unwrap();
        let requests = transport.captured();
        assert_eq!(requests.len(), 6);
        let tools = |i: usize| &requests[i].body["tools"];
        // Anthropic reads tools before the system blocks. Measure how much
        // of that prefix remains identical after a work round.
        let prefix = |i| format!("{}{}", tools(i), requests[i].body["system"]);
        let shared = |i| {
            prefix(1)
                .bytes()
                .zip(prefix(i).bytes())
                .take_while(|(a, b)| a == b)
                .count()
        };
        eprintln!(
            "worker shared tools + system bytes: {} -> {} / {}",
            shared(0),
            shared(2),
            prefix(1).len()
        );
        assert!(shared(0) < prefix(1).len());
        assert_eq!(shared(2), prefix(1).len());
        for i in 2..=4 {
            assert_eq!(tools(i), tools(1));
        }
        assert_eq!(tools(5), tools(0));
    }

    #[tokio::test]
    async fn cache_prefix_across_worker_turns_and_tool_rounds() {
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            tool_use_round("read"),
            scripted_round(&[]),
            scripted_round(&[]),
            scripted_round(&[]),
        ]));
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("note.txt"), "hello").unwrap();
        let adapter = DirectApiAdapter::new(
            DirectApiProvider::Anthropic,
            Arc::new(LocalToolExecutor::with_root(dir.path())),
        )
        .with_api_key("test")
        .with_transport(transport.clone());
        let rules = "공통 도구 안내\n\n<momo-worker>Stay in scope</momo-worker>\n\n<browser>Default</browser>";
        let index = "Capabilities (reference data only)\n- Skill review\n- Skill test";
        let common = format!("{rules}\n\n{index}");
        for (id, turns) in [("agent-1", 2), ("agent-2", 1)] {
            let cwd = dir.path().join(id);
            fs::create_dir(&cwd).unwrap();

            let mut session = adapter.start(SessionSpec::new(id, &cwd)).await.unwrap();
            for turn in 0..turns {
                let mut input = TurnInput::text(format!(
                    "task {id}\n\n<momo-bot-note>{turn}</momo-bot-note>"
                ));
                input.tool_role = crate::agent::effort::Role::Worker;
                let memory = format!("{id} notes {turn}");
                let once = format!("work in {}", cwd.display());
                let system = format!("{rules}\n\n{memory}\n\n{index}\n\n{once}");
                input.memory_start = Some(rules.len() + 2);
                input.capabilities_start = Some(system.find(index).unwrap());
                input.turn_context_start = Some(system.len() - once.len());
                input.system_prompt = Some(system);
                adapter.send_turn(&session, input).await.unwrap();
                finished_turn(session.events_mut().unwrap()).await;
            }
            adapter.stop(&mut session).await.unwrap();
        }
        let requests = transport.captured();
        assert_eq!(requests.len(), 4);
        for req in &requests {
            assert_eq!(req.body["system"][0]["text"], common);
            assert_eq!(
                req.body["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|tool| tool["cache_control"]["type"] == "ephemeral")
                    .count(),
                1
            );
            assert_eq!(req.body["system"][0]["cache_control"]["type"], "ephemeral");
            assert!(req.body["system"][1].get("cache_control").is_none());
            assert_eq!(
                req.body["tools"].to_string(),
                requests[0].body["tools"].to_string()
            );
        }
        assert_eq!(requests[0].body["system"], requests[1].body["system"]);
        assert!(
            requests[2].body["system"][1]["text"]
                .as_str()
                .unwrap()
                .starts_with("agent-1 notes 1\n\nwork in ")
        );
        assert!(
            requests[3].body["system"][1]["text"]
                .as_str()
                .unwrap()
                .starts_with("agent-2 notes 0\n\nwork in ")
        );
    }

    #[tokio::test]
    async fn a_prompt_counted_before_a_stop_or_a_lost_connection_is_billed_once() {
        use tokio::io::AsyncWriteExt;
        for lost in [true, false] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let (hang_up, hung_up) = oneshot::channel::<()>();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                crate::http::test_support::read_request(&mut socket).await;
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 9999\r\n\r\n";
                let answer = [head, test_support::COUNTED_PROMPT].concat();
                socket.write_all(answer.as_bytes()).await.unwrap();
                let _ = hung_up.await;
            });
            let dir = tempfile::tempdir().unwrap();
            let adapter =
                DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                    .with_api_key("key")
                    .with_journal_dir(dir.path().join("journals"));
            let mut spec = SessionSpec::new("cut", dir.path());
            spec.api_config = Some(DirectApiConfig {
                provider: DirectApiProvider::Anthropic,
                base_url: Some(url),
                api_key_env: None,
                max_output_tokens: None,
                max_tool_rounds: None,
            });
            let mut session = adapter.start(spec).await.unwrap();
            send_text(&adapter, &session, "go").await;
            let events = session.events_mut().unwrap();
            // Heard, so the count is in too.
            while let Some(event) = events.recv().await {
                if matches!(event, AgentEvent::TurnStarted { .. }) {
                    break;
                }
            }
            if lost {
                hang_up.send(()).unwrap();
            } else {
                adapter.interrupt(&session).await.unwrap();
            }
            let events = finished_turn(session.events_mut().unwrap()).await;
            let ended = if lost {
                TurnFinishReason::Error
            } else {
                TurnFinishReason::Interrupted
            };
            assert!(
                matches!(events.last(), Some(AgentEvent::TurnFinished { reason, .. }) if *reason == ended),
                "{events:?}"
            );
            let billed = events.iter().filter_map(|event| match event {
                AgentEvent::Usage { usage } => Some((usage.input_tokens, usage.cache_read_tokens)),
                _ => None,
            });
            assert_eq!(billed.collect::<Vec<_>>(), [(20, 900)], "lost {lost}");
            let id = session.resume_handle().unwrap().native_id.clone();
            let journal = JournalStore::new(dir.path().join("journals"))
                .load(&id)
                .unwrap();
            let kept = journal.usage_records.iter();
            let kept = kept.map(|usage| (usage.input_tokens, usage.cache_read_tokens));
            assert_eq!(kept.collect::<Vec<_>>(), [(20, 900)], "lost {lost}");
            server.abort();
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn lazy_mcp_direct_loader_only_advertises_hits_from_successful_searches() {
        use crate::agent::user_mcp::{
            UserMcp,
            tests::{LIST_NOTES, agent_dir, hosted_spec},
        };
        struct Find;
        impl ToolExecutor for Find {
            fn list_tools(&self) -> Vec<ToolSchema> {
                vec![ToolSchema {
                    name: "momo_find".into(),
                    description: "Search".into(),
                    input_schema: json!({"type":"object"}),
                }]
            }
            fn execute(
                &self,
                call: ToolInvocation,
            ) -> BoxFuture<'_, Result<ToolExecutionResult, AgentError>> {
                Box::pin(async move {
                    assert_eq!(call.name, "momo_find");
                    let output = match call.arguments["query"].as_str().unwrap() {
                        "skill" => json!({"skill":[]}),
                        _ => {
                            json!({"mcp":[{"name":"mcp__notes__find"},{"name":"mcp__fake__unknown"}]})
                        }
                    };
                    Ok(ToolExecutionResult {
                        is_error: call.arguments["query"] == "fail",
                        output: output.to_string(),
                    })
                })
            }
        }
        let dir = agent_dir(
            &json!({"mcpServers":{"notes":{"command":"/bin/sh","args":["-c",LIST_NOTES]}}}),
            &[],
        );
        let mut spec = hosted_spec(dir.path());
        spec.cwd = dir.path().into();
        spec.backend = Some(BackendId::DirectApi(DirectApiProvider::Anthropic));
        spec.approval_mode = ApprovalMode::FullAccess;
        let (_, tools, _) = UserMcp::discover_plan(&spec, &["notes".into()].into()).await;
        assert_eq!(tools.len(), 2);
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            scripted_round(&[(
                "local",
                "momo_find",
                r#"{"query":"skill","kinds":["skill"]}"#,
            )]),
            scripted_round(&[("denied", "momo_find", r#"{"query":"fail"}"#)]),
            scripted_round(&[("search", "momo_find", r#"{"query":"notes"}"#)]),
            scripted_round(&[("load", "load_tools", r#"{"names":["mcp__notes__find"]}"#)]),
            scripted_round(&[]),
        ]));
        let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(Find))
            .with_api_key("test")
            .with_transport(transport.clone());
        let mut session = adapter.start(spec).await.unwrap();
        send_text(&adapter, &session, "look up notes").await;
        finished_turn(session.events_mut().unwrap()).await;
        adapter.stop(&mut session).await.unwrap();
        let requests = transport.captured();
        for request in &requests[..3] {
            assert!(!request.body["tools"].to_string().contains("mcp__"));
        }
        let names =
            &requests[3].body["tools"][1]["input_schema"]["properties"]["names"]["items"]["enum"];
        assert_eq!(*names, json!(["mcp__notes__find"]));
        assert!(
            requests[4].body["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == "mcp__notes__find")
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("launches"))
                .unwrap()
                .lines()
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn direct_mcp_initializes_lists_then_calls_on_the_same_http_session() {
        use crate::agent::user_mcp::tests::{agent_dir, hosted_spec};
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let dir = agent_dir(
            &json!({"mcpServers":{"test":{"type":"http","url":url,
            "headers":{"Authorization":"Bearer mcp-private"}}}}),
            &[],
        );
        let server = tokio::spawn(async move {
            for method in [
                "initialize",
                "notifications/initialized",
                "tools/list",
                "tools/call",
            ] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let raw =
                    String::from_utf8(crate::http::test_support::read_request(&mut socket).await)
                        .unwrap();
                let (headers, body) = raw.split_once("\r\n\r\n").unwrap();
                let request: Value = serde_json::from_str(body).unwrap();
                assert_eq!(request["method"], method);
                assert!(headers.contains("Bearer mcp-private"));
                assert!(!headers.contains("provider-private"));
                if method != "initialize" {
                    assert!(headers.contains("mcp-session-id: one"));
                }
                let result = match method {
                    "initialize" => {
                        json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}}})
                    }
                    "notifications/initialized" => {
                        assert!(request.get("id").is_none());
                        socket
                            .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n")
                            .await
                            .unwrap();
                        continue;
                    }
                    "tools/list" => {
                        json!({"tools":[{"name":"lookup","inputSchema":{"type":"object"}}]})
                    }
                    _ => {
                        assert_eq!(
                            request["params"],
                            json!({"name":"lookup","arguments":{"key":"test"}})
                        );
                        json!({"content":[{"type":"text","text":"server answer"}]})
                    }
                };
                let reply = json!({"jsonrpc":"2.0","id":request["id"],"result":result});
                let (mime, data) = if method == "tools/call" {
                    (
                        "text/event-stream",
                        format!(": hello\r\n\r\ndata: {reply}\r\n\r\n"),
                    )
                } else {
                    ("application/json", reply.to_string())
                };
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nMcp-Session-Id: one\r\nContent-Length: {}\r\n\r\n{data}",data.len()).as_bytes()).await.unwrap();
            }
        });
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            scripted_round(&[("a", "mcp__test__lookup", r#"{"key":"test"}"#)]),
            scripted_round(&[]),
        ]));
        let adapter =
            DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                .with_api_key("provider-private")
                .with_transport(transport.clone());
        let mut spec = hosted_spec(dir.path());
        spec.approval_mode = ApprovalMode::AutoApprove;
        let mut session = adapter.start(spec).await.unwrap();
        send_text(&adapter, &session, "ask").await;
        let events = finished_turn(session.events_mut().unwrap()).await;
        let requests = transport.captured();
        assert_eq!(requests[0].body["tools"][0]["name"], "mcp__test__lookup");
        assert!(!format!("{requests:?}").contains("mcp-private"));
        assert!(events.iter().any(|ev|matches!(ev,AgentEvent::ToolCallFinished{output:Some(out),is_error:false,..} if out.contains("server answer"))));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn large_workspace_lookups_send_previews_and_support_exact_rereads() {
        let ws = tempfile::tempdir().unwrap();
        let file = format!("{}\n", "한".repeat(341)).repeat(256);
        std::fs::write(ws.path().join("large"), &file).unwrap();
        let mut hits = String::new();
        for path in ["a.txt", "b.txt"] {
            let mut contents = String::new();
            for line in 1..=128 {
                let prefix = format!("{path}:{line}:");
                let row = format!("hit {}\n", ".".repeat(1024 - prefix.len() - 5));
                contents.push_str(&row);
                hits.push_str(&prefix);
                hits.push_str(&row);
            }
            std::fs::write(ws.path().join(path), contents).unwrap();
        }
        assert_eq!((file.len(), hits.len()), (256 * 1024, 256 * 1024));
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            scripted_round(&[
                ("file", "read_file", r#"{"path":"large"}"#),
                ("search", "grep", r#"{"pattern":"^hit","glob":"*.txt"}"#),
            ]),
            scripted_round(&[
                (
                    "lines",
                    "read_file",
                    r#"{"path":"large","start_line":221,"end_line":256}"#,
                ),
                (
                    "last",
                    "grep",
                    r#"{"pattern":"^hit","glob":"*.txt","start_match":256,"max_results":1}"#,
                ),
            ]),
            scripted_round(&[]),
        ]));
        let adapter = DirectApiAdapter::new(
            DirectApiProvider::Anthropic,
            Arc::new(LocalToolExecutor::with_root(ws.path())),
        )
        .with_api_key("test")
        .with_transport(transport.clone());
        let mut spec = SessionSpec::new("previews", ws.path());
        spec.approval_mode = ApprovalMode::FullAccess;
        let mut session = adapter.start(spec).await.unwrap();
        send_text(&adapter, &session, "inspect").await;
        let events = finished_turn(session.events_mut().unwrap()).await;
        let sizes = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::ToolCallFinished {
                    output: Some(output),
                    is_error: false,
                    ..
                } => Some(output.len()),
                _ => None,
            })
            .collect::<Vec<_>>();
        eprintln!("tool bytes: {sizes:?}");
        let requests = transport.captured();
        let results = &requests[1].body["messages"][2]["content"];
        let read = results[0]["content"].as_str().unwrap();
        let grep = results[1]["content"].as_str().unwrap();
        eprintln!("model bytes: read_file={} grep={}", read.len(), grep.len());
        assert_eq!(&sizes[..2], &[read.len(), grep.len()]);
        assert!(read.len() < 2048 && read.starts_with(&file[..1024]));
        assert!(read.contains("256 lines") && read.contains("262144 bytes"));
        assert!(read.contains("start_line") && read.contains("end_line"));
        assert!(grep.len() < 2048 && grep.starts_with(&hits[..1024]));
        assert!(grep.contains("256 matches") && grep.contains("2 files"));
        assert!(grep.contains("path") && grep.contains("glob") && grep.contains("start_match"));
        let rereads = &requests[2].body["messages"][4]["content"];
        assert_eq!(rereads[0]["content"], &file[220 * 1024..]);
        assert_eq!(rereads[1]["content"], &hits[255 * 1024..]);
    }

    #[tokio::test]
    async fn local_command_json_reaches_the_model_intact_and_the_card_keeps_stdout() {
        let dir = tempfile::tempdir().unwrap();
        let rows = json!(vec![42; 900]);
        let pretty = serde_json::to_string_pretty(&rows).unwrap();
        fs::write(dir.path().join("rows.json"), &pretty).unwrap();
        let command = if cfg!(windows) {
            "type rows.json"
        } else {
            "cat rows.json"
        };
        let args = json!({"command":command}).to_string();
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            scripted_round(&[("json", "run_command", &args)]),
            scripted_round(&[]),
        ]));
        let adapter = DirectApiAdapter::new(
            DirectApiProvider::Anthropic,
            Arc::new(LocalToolExecutor::with_root(dir.path())),
        )
        .with_api_key("test")
        .with_transport(transport.clone());
        let mut spec = SessionSpec::new("json", dir.path());
        spec.approval_mode = ApprovalMode::FullAccess;
        let mut session = adapter.start(spec).await.unwrap();
        send_text(&adapter, &session, "read").await;
        let events = finished_turn(session.events_mut().unwrap()).await;
        adapter.stop(&mut session).await.unwrap();
        let report = format!("exit_code: 0\nstdout:\n{pretty}\n");
        assert!(events.iter().any(|event| {
            matches!(event, AgentEvent::ToolCallFinished {
                output: Some(text), is_error: false, ..
            } if text == &report)
        }));
        let requests = transport.captured();
        let result = requests[1].body["messages"][2]["content"][0]["content"]
            .as_str()
            .unwrap();
        let (receipt, json) = result.split_once('\n').unwrap();
        assert!(receipt.contains("read_file path=momo-output://"));
        assert_eq!(json, rows.to_string());
        assert!(result.len() < report.len());
    }

    #[tokio::test]
    async fn tool_output_only_shortens_success_in_the_model_request() {
        struct Log;
        impl ToolExecutor for Log {
            fn list_tools(&self) -> Vec<ToolSchema> {
                LocalToolExecutor::new().list_tools()
            }
            fn execute(
                &self,
                call: ToolInvocation,
            ) -> BoxFuture<'_, Result<ToolExecutionResult, AgentError>> {
                Box::pin(async move {
                    let failed = call.call_id == "bad";
                    let (status, marker) = if failed {
                        (17, "failure-marker")
                    } else {
                        (0, "successful-marker")
                    };
                    Ok(ToolExecutionResult {
                        output: format!(
                            "exit_code: {status}\nstdout:\n{}{marker}\n{}",
                            "log line\n".repeat(500),
                            "done\n".repeat(400)
                        ),
                        is_error: failed,
                    })
                })
            }
        }
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            scripted_round(&[
                ("good", "run_command", r#"{"command":"cargo test"}"#),
                ("bad", "run_command", r#"{"command":"cargo build"}"#),
            ]),
            scripted_round(&[]),
        ]));
        let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(Log))
            .with_api_key("test")
            .with_transport(transport.clone());
        let mut spec = SessionSpec::new("outputs", "/repo");
        spec.approval_mode = ApprovalMode::FullAccess;
        let mut session = adapter.start(spec).await.unwrap();
        send_text(&adapter, &session, "test").await;
        let events = finished_turn(session.events_mut().unwrap()).await;
        assert!(events.iter().any(|event| matches!(event,AgentEvent::ToolCallFinished{output:Some(out),..} if out.contains("successful-marker"))));
        let body = transport.captured()[1].body.to_string();
        assert!(!body.contains("successful-marker"));
        assert!(body.contains("momo-output://"));
        assert!(body.contains("exit_code: 17") && body.contains("failure-marker"));
        let original = json!(adapter.session_messages(&session).await).to_string();
        assert!(original.contains("successful-marker"));
        assert!(!original.contains("momo-output://"));
    }

    #[tokio::test]
    async fn reads_overlap_but_finish_before_the_write_and_keep_wire_order() {
        struct Parallel(tokio::sync::Barrier, AtomicU64);
        impl ToolExecutor for Parallel {
            fn list_tools(&self) -> Vec<ToolSchema> {
                LocalToolExecutor::new().list_tools()
            }
            fn execute(
                &self,
                call: ToolInvocation,
            ) -> BoxFuture<'_, Result<ToolExecutionResult, AgentError>> {
                Box::pin(async move {
                    if is_read_only_tool(&call.name) {
                        self.0.wait().await;
                        self.1.fetch_add(1, Ordering::SeqCst);
                    } else {
                        assert_eq!(self.1.load(Ordering::SeqCst), 4);
                    }
                    Ok(ToolExecutionResult {
                        output: call.call_id,
                        is_error: false,
                    })
                })
            }
        }
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            scripted_round(&[
                ("a", "read_file", "{}"),
                ("b", "list_dir", "{}"),
                ("c", "glob", "{}"),
                ("d", "grep", "{}"),
                ("e", "edit_file", "{}"),
            ]),
            scripted_round(&[]),
        ]));
        let adapter = DirectApiAdapter::new(
            DirectApiProvider::Anthropic,
            Arc::new(Parallel(tokio::sync::Barrier::new(4), AtomicU64::new(0))),
        )
        .with_api_key("test")
        .with_transport(transport.clone());
        let mut spec = SessionSpec::new("batch", "/repo");
        spec.approval_mode = ApprovalMode::AutoApprove;
        let mut session = adapter.start(spec).await.unwrap();
        send_text(&adapter, &session, "inspect").await;
        let events = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            finished_turn(session.events_mut().unwrap()),
        )
        .await
        .unwrap();
        let outputs: Vec<_> = events
            .iter()
            .filter_map(|ev| match ev {
                AgentEvent::ToolCallFinished {
                    output: Some(output),
                    is_error: false,
                    ..
                } => Some(output.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(outputs, ["a", "b", "c", "d", "e"]);
        let (calls, results) = tool_pairs(&transport.captured()[1].body);
        assert_eq!(calls, results);
    }

    #[tokio::test(start_paused = true)]
    async fn retries_only_rejected_requests_and_respects_retry_after() {
        struct Busy(StdMutex<Vec<(tokio::time::Instant, u32, bool, bool)>>);
        impl SseTransport for Busy {
            fn stream_round<'a>(
                &'a self,
                provider: DirectApiProvider,
                request: &'a DirectApiHttpRequest,
                round: u32,
                tx: &'a mpsc::Sender<AgentEvent>,
            ) -> BoxFuture<'a, Result<RoundOutcome, AgentError>> {
                let mut calls = self.0.relock();
                calls.push((
                    tokio::time::Instant::now(),
                    round,
                    request.body["tools"].to_string().contains("write_file"),
                    request.body.to_string().contains("private-example"),
                ));
                let n = calls.len();
                Box::pin(async move {
                    match n {
                        1 => Err(provider_http_error(429, "", Some(3210))),
                        2 => Err(provider_http_error(503, "", None)),
                        _ => {
                            drive_sse_round(
                                [scripted_round(&[]).into_bytes()],
                                &mut DirectSseParser::new(provider),
                                round,
                                tx,
                            )
                            .await
                        }
                    }
                })
            }
        }
        let busy = Arc::new(Busy(Default::default()));
        let adapter = DirectApiAdapter::new(
            DirectApiProvider::Anthropic,
            Arc::new(LocalToolExecutor::with_root("/repo")),
        )
        .with_api_key("test")
        .with_transport(busy.clone());
        let mut session = adapter
            .start(SessionSpec::new("retry", "/repo"))
            .await
            .unwrap();
        let checks = std::sync::atomic::AtomicUsize::new(0);
        super::super::context_compiler::TurnReference::new(move || {
            (checks.fetch_add(1, Ordering::SeqCst) < 2).then(|| "\nprivate-example".into())
        })
        .scope(send_text(&adapter, &session, "try"))
        .await;
        let events = session.events_mut().unwrap();
        while let Some(event) = events.recv().await {
            if matches!(event, AgentEvent::SessionStateChanged { detail: Some(detail), .. } if detail.contains("retry-after-ms="))
            {
                break;
            }
        }
        adapter
            .set_approval_mode(&session, ApprovalMode::ReadOnly)
            .await
            .unwrap();
        let events = finished_turn(session.events_mut().unwrap()).await;
        assert!(!events.iter().any(|e| matches!(e, AgentEvent::Error { .. })));
        let times = busy.0.relock();
        assert_eq!(times.len(), 3);
        assert!(times.iter().all(|(_, round, _, _)| *round == 0));
        assert!(times[0].2 && !times[1].2 && !times[2].2);
        assert!(times[0].3 && times[1].3 && !times[2].3);
        assert_eq!((times[1].0 - times[0].0).as_millis(), 3210);
        assert_eq!((times[2].0 - times[1].0).as_millis(), 2000);
        assert_eq!(retry_delay(&provider_http_error(400, "", None), 0), None);
        assert_eq!(retry_delay(&provider_http_error(500, "", None), 3), None);
    }

    #[tokio::test]
    async fn auto_effort_adapts_between_requests_while_manual_effort_stays_fixed() {
        let ws = tempfile::tempdir().unwrap();
        fs::write(ws.path().join("note.txt"), "hello").unwrap();
        for auto in [true, false] {
            let transport = Arc::new(ScriptedSseTransport::new(vec![
                tool_use_round("read1"),
                tool_use_round("read2"),
                scripted_round(&[("fail1", "read_file", r#"{"path":"missing"}"#)]),
                scripted_round(&[("fail2", "read_file", r#"{"path":"missing"}"#)]),
                scripted_round(&[]),
            ]));
            let adapter = DirectApiAdapter::new(
                DirectApiProvider::Anthropic,
                Arc::new(LocalToolExecutor::with_root(ws.path())),
            )
            .with_api_key("test")
            .with_transport(transport.clone());
            let mut session = adapter
                .start(SessionSpec::new("round-effort", ws.path()))
                .await
                .unwrap();
            let mut input = TurnInput::text("inspect");
            input.effort = Some("medium".into());
            if auto {
                input.auto_levels = ["low", "medium", "high", "xhigh"].map(String::from).into();
            }
            adapter.send_turn(&session, input).await.unwrap();
            let events = finished_turn(session.events_mut().unwrap()).await;
            let requests = transport.captured();
            let sent: Vec<_> = requests
                .iter()
                .map(|r| r.body["output_config"]["effort"].as_str().unwrap())
                .collect();
            let history = adapter.session_messages(&session).await;
            let restored: Vec<_> = history
                .iter()
                .filter(|m| m["role"] == "assistant")
                .map(|m| m["thinkingLevel"].as_str().unwrap())
                .collect();
            assert_eq!(restored, sent);
            assert!(
                history
                    .iter()
                    .filter(|m| m["role"] == "assistant")
                    .all(|m| m["model"] == "claude-sonnet-4-6" && m["usage"]["output"].is_u64())
            );
            let changed: Vec<_> = events
                .iter()
                .filter_map(|event| match event {
                    AgentEvent::EffortChanged { level } => Some(level.as_str()),
                    _ => None,
                })
                .collect();
            if auto {
                assert_eq!(sent, ["medium", "low", "low", "high", "xhigh"]);
                assert_eq!(changed, ["low", "high", "xhigh"]);
            } else {
                assert_eq!(sent, ["medium"; 5]);
                assert!(changed.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn progress_extends_default_rounds_but_repeated_errors_stop() {
        let mut rounds: Vec<_> = (0..20).map(|n| tool_use_round(&format!("r{n}"))).collect();
        rounds.push(scripted_round(&[]));
        let transport = Arc::new(ScriptedSseTransport::new(rounds));
        let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(MockEchoTool))
            .with_api_key("test")
            .with_transport(transport.clone());
        let mut session = adapter
            .start(SessionSpec::new("long", "/repo"))
            .await
            .unwrap();
        send_text(&adapter, &session, "work").await;
        finished_turn(session.events_mut().unwrap()).await;
        assert_eq!(transport.captured().len(), 21);

        let transport = Arc::new(ScriptedSseTransport::new(
            (0..5)
                .map(|n| scripted_round(&[(&format!("e{n}"), "edit_file", "{}")]))
                .collect(),
        ));
        let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(MockEchoTool))
            .with_api_key("test")
            .with_transport(transport.clone());
        let mut spec = SessionSpec::new("fail", "/repo");
        spec.approval_mode = ApprovalMode::ReadOnly;
        let mut session = adapter.start(spec).await.unwrap();
        send_text(&adapter, &session, "work").await;
        let events = finished_turn(session.events_mut().unwrap()).await;
        assert_eq!(transport.captured().len(), 3);
        assert!(
            events
                .iter()
                .any(|e| matches!(e,AgentEvent::Error{code,..} if code=="repeated_tool_error"))
        );
    }

    struct MockEchoTool;

    impl ToolExecutor for MockEchoTool {
        fn list_tools(&self) -> Vec<ToolSchema> {
            vec![ToolSchema {
                name: "read_file".to_owned(),
                description: "Read a workspace file".to_owned(),
                input_schema: json!({
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"],
                }),
            }]
        }

        fn execute(
            &self,
            invocation: ToolInvocation,
        ) -> BoxFuture<'_, Result<ToolExecutionResult, AgentError>> {
            Box::pin(async move {
                Ok(ToolExecutionResult {
                    output: format!("executed {}:{}", invocation.name, invocation.call_id),
                    is_error: false,
                })
            })
        }
    }

    #[tokio::test]
    async fn both_ui_calls_run_under_the_one_advertised_name() {
        struct Ui;
        impl ToolExecutor for Ui {
            fn list_tools(&self) -> Vec<ToolSchema> {
                [MOMO_UI, LEGACY_MOMO_UI]
                    .map(|name| ToolSchema {
                        name: name.into(),
                        description: "Show a card".into(),
                        input_schema: json!({"type":"object"}),
                    })
                    .into()
            }
            fn execute(
                &self,
                call: ToolInvocation,
            ) -> BoxFuture<'_, Result<ToolExecutionResult, AgentError>> {
                MockEchoTool.execute(call)
            }
        }
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            scripted_round(&[("first", "momo_ui", "{}")]),
            scripted_round(&[("second", "momo_a2ui", "{}")]),
            scripted_round(&[]),
        ]));
        let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(Ui))
            .with_api_key("test")
            .with_transport(transport.clone());
        let mut spec = SessionSpec::new("ui", "/repo");
        spec.approval_mode = ApprovalMode::AutoApprove;
        let mut session = adapter.start(spec).await.unwrap();
        send_text(&adapter, &session, "show").await;
        let events = finished_turn(session.events_mut().unwrap()).await;
        adapter.stop(&mut session).await.unwrap();
        let requests = transport.captured();
        assert_eq!(requests.len(), 3);
        for request in requests {
            assert_eq!(request.body["tools"].as_array().unwrap().len(), 1);
            assert_eq!(request.body["tools"][0]["name"], "momo_ui");
            assert!(!request.body.to_string().contains("momo_a2ui"));
        }
        let mut results = Vec::new();
        for event in events {
            match event {
                AgentEvent::ToolCallStarted { name, .. } => assert_eq!(name, "momo_ui"),
                AgentEvent::ToolCallFinished {
                    output: Some(text), ..
                } => results.push(text),
                _ => {}
            }
        }
        assert_eq!(
            results,
            ["executed momo_ui:first", "executed momo_ui:second"]
        );
    }

    #[test]
    fn sends_concrete_effort_in_each_providers_field_and_omits_it_on_fallback() {
        for (provider, field) in [
            (DirectApiProvider::Anthropic, "/output_config/effort"),
            (DirectApiProvider::OpenAi, "/reasoning/effort"),
            (DirectApiProvider::Google, "/reasoning_effort"),
            (DirectApiProvider::OpenRouter, "/reasoning/effort"),
            (DirectApiProvider::OpenAiCompatible, "/reasoning_effort"),
        ] {
            let mut spec = SessionSpec::new("turn", "/repo");
            spec.api_config = Some(DirectApiConfig {
                provider,
                base_url: Some("https://api.example.com/v1".into()),
                api_key_env: None,
                max_output_tokens: None,
                max_tool_rounds: None,
            });
            for level in [None, Some("low"), Some("high")] {
                spec.effort = level.map(str::to_owned);
                let req = build_http_request(
                    provider,
                    &spec,
                    &[ConversationMessage::user("hello")],
                    &[],
                    Some("test"),
                    Some("model"),
                )
                .unwrap();
                assert_eq!(req.body.pointer(field).and_then(Value::as_str), level);
            }
        }
    }

    #[test]
    fn builds_provider_payloads_including_tool_results_and_redacts_secrets() {
        let tools = MockEchoTool.list_tools();
        let messages = [
            ConversationMessage::user("Read Cargo.toml"),
            ConversationMessage::assistant_with_tools(
                "Reading now.",
                vec![RecordedToolCall {
                    call_id: "tc_1".to_owned(),
                    name: "read_file".to_owned(),
                    arguments: json!({ "path": "Cargo.toml" }),
                }],
            ),
            ConversationMessage::tool_result("tc_1", "read_file", "[workspace]", false),
        ];
        let mut spec = SessionSpec::new("tab-api", "/repo");
        spec.system_prompt = Some("Be terse.".to_owned());

        let secret = "sk-ant-never-log-this-secret";
        let anth = build_http_request(
            DirectApiProvider::Anthropic,
            &spec,
            &messages,
            &tools,
            Some(secret),
            None,
        )
        .unwrap();
        assert_eq!(anth.url, "https://api.anthropic.com/v1/messages");
        assert!(anth.has_auth_header("x-api-key"));
        assert_eq!(anth.auth_header_names(), ["x-api-key"]);
        assert_eq!(anth.body["messages"][1]["content"][1]["type"], "tool_use");
        assert_eq!(anth.body["messages"][2]["role"], "user");
        assert_eq!(
            anth.body["messages"][2]["content"][0]["type"],
            "tool_result"
        );
        assert_eq!(
            anth.body["messages"][2]["content"][0]["tool_use_id"],
            "tc_1"
        );
        let debug_text = format!("{anth:?}");
        assert!(!debug_text.contains(secret));
        assert!(debug_text.contains("[REDACTED]"));

        let openai = build_http_request(
            DirectApiProvider::OpenAi,
            &spec,
            &messages,
            &tools,
            Some("sk-openai-secret"),
            Some("gpt-5.4"),
        )
        .unwrap();
        assert_eq!(openai.url, "https://api.openai.com/v1/responses");
        assert!(openai.has_auth_header("authorization"));
        assert_eq!(openai.body["input"][2]["type"], "function_call");
        assert_eq!(openai.body["input"][3]["type"], "function_call_output");
        assert_eq!(openai.body["input"][3]["call_id"], "tc_1");
        assert!(!format!("{openai:?}").contains("sk-openai-secret"));

        let mut compat_spec = SessionSpec::new("tab-local", "/repo");
        compat_spec.api_config = Some(DirectApiConfig {
            provider: DirectApiProvider::OpenAiCompatible,
            base_url: Some("http://127.0.0.1:11434/v1".to_owned()),
            api_key_env: None,
            max_output_tokens: Some(1024),
            max_tool_rounds: Some(4),
        });
        let local = build_http_request(
            DirectApiProvider::OpenAiCompatible,
            &compat_spec,
            &messages,
            &tools,
            None,
            Some("qwen2.5-coder"),
        )
        .unwrap();
        assert_eq!(local.url, "http://127.0.0.1:11434/v1/chat/completions");
        assert!(local.auth_header_names().is_empty());
        assert_eq!(local.body["messages"][1]["tool_calls"][0]["id"], "tc_1");
        assert_eq!(local.body["messages"][2]["role"], "tool");
        assert_eq!(local.body["messages"][2]["tool_call_id"], "tc_1");

        // Cloud provider without API key fails with NotInstalled.
        let missing = build_http_request(
            DirectApiProvider::OpenRouter,
            &spec,
            &messages,
            &[],
            None,
            None,
        )
        .unwrap_err();
        assert_eq!(missing.code(), "not_installed");
    }

    #[test]
    fn speed_reaches_each_direct_api_in_its_own_field() {
        use crate::agent::speed::SpeedMode;

        let messages = [ConversationMessage::user("hi")];
        let request = |provider, speed, model: &str| {
            let mut spec = SessionSpec::new("tab-api", "/repo");
            spec.speed = speed;
            build_http_request(
                provider,
                &spec,
                &messages,
                &[],
                Some("sk-test"),
                Some(model),
            )
            .unwrap()
        };
        let beta = |req: &DirectApiHttpRequest| {
            req.headers
                .iter()
                .find(|(name, _)| name == "anthropic-beta")
                .map(|(_, value)| value.clone())
        };

        let fast = request(
            DirectApiProvider::Anthropic,
            SpeedMode::Fast,
            "claude-opus-5-5",
        );
        assert_eq!(fast.body["speed"], "fast");
        assert_eq!(beta(&fast).as_deref(), Some("fast-mode-2026-02-01"));
        for (speed, model) in [
            (SpeedMode::Standard, "claude-opus-5-5"),
            (SpeedMode::Fast, "claude-sonnet-4-6"),
        ] {
            let req = request(DirectApiProvider::Anthropic, speed, model);
            assert!(req.body.get("speed").is_none());
            assert_eq!(beta(&req), None);
        }

        let tier = |provider, speed, model: &str| {
            request(provider, speed, model)
                .body
                .get("service_tier")
                .cloned()
        };
        assert_eq!(
            tier(DirectApiProvider::OpenAi, SpeedMode::Fast, "gpt-5.4"),
            Some(json!("priority"))
        );
        assert_eq!(
            tier(DirectApiProvider::OpenAi, SpeedMode::Ultrafast, "gpt-5.4"),
            Some(json!("ultrafast"))
        );
        assert_eq!(
            tier(DirectApiProvider::OpenAi, SpeedMode::Standard, "gpt-5.4"),
            None
        );
        assert_eq!(
            tier(
                DirectApiProvider::OpenRouter,
                SpeedMode::Fast,
                "openai/gpt-5.4"
            ),
            Some(json!("priority"))
        );
        // OpenRouter never forwards Ultrafast, and Gemini's OpenAI-compatible endpoint has no tier field.
        assert_eq!(
            tier(
                DirectApiProvider::OpenRouter,
                SpeedMode::Ultrafast,
                "openai/gpt-5.4"
            ),
            None
        );
        assert_eq!(
            tier(DirectApiProvider::Google, SpeedMode::Fast, "gemini-2.5-pro"),
            None
        );
    }

    /// A session without tools (`SessionSpec::disable_tools`, the prompt suggestion) sends no tool definition, and a tool
    /// call the model writes anyway is never run: the turn ends on it.
    #[tokio::test]
    async fn a_session_without_tools_sends_none_and_runs_no_tool_call() {
        let ws = tempfile::tempdir().unwrap();
        fs::write(ws.path().join("hello.txt"), "secret workspace text\n").unwrap();
        let round1 = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_r1\",\"model\":\"claude-haiku-4-5\",\"usage\":{\"input_tokens\":20}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_read_1\",\"name\":\"read_file\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"hello.txt\\\"}\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":10}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        )
        .to_owned();
        let transport = Arc::new(ScriptedSseTransport::new(vec![round1]));
        let executor = Arc::new(LocalToolExecutor::with_root(ws.path()));
        let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, executor)
            .with_api_key("sk-ant-no-tools")
            .with_transport(Arc::clone(&transport) as Arc<dyn SseTransport>);
        let mut spec = SessionSpec::new("momo-suggest", ws.path());
        spec.ephemeral = true;
        spec.disable_tools = true;
        spec.approval_mode = ApprovalMode::ReadOnly;
        let (session, mut rx) = start_session(&adapter, spec).await;
        send_text(&adapter, &session, "suggest").await;
        let mut events = Vec::new();
        while let Some(ev) = rx.recv().await {
            let done = matches!(ev, AgentEvent::TurnFinished { .. });
            events.push(ev);
            if done {
                break;
            }
        }
        let requests = transport.captured();
        assert_eq!(requests.len(), 1, "one request, no tool round");
        assert!(
            requests[0].body.get("tools").is_none(),
            "{}",
            requests[0].body
        );
        assert!(
            !events
                .iter()
                .any(|ev| matches!(ev, AgentEvent::ToolCallFinished { .. })),
            "no tool ran: {events:?}"
        );
        assert!(
            !format!("{events:?}").contains("secret workspace text"),
            "{events:?}"
        );
    }

    #[tokio::test]
    async fn executes_two_round_tool_loop_end_to_end_with_local_tool_executor() {
        let ws = tempfile::tempdir().unwrap();
        fs::write(ws.path().join("hello.txt"), "hello from momo workspace\n").unwrap();

        let round1 = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_r1\",\"model\":\"claude-sonnet-4-6\",\"usage\":{\"input_tokens\":20}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_read_1\",\"name\":\"read_file\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"hello.txt\\\"}\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":10}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        )
        .to_owned();

        let round2 = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_r2\",\"model\":\"claude-sonnet-4-6\",\"usage\":{\"input_tokens\":50}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"The file says: hello from momo workspace.\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":14}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        )
        .to_owned();

        let transport = Arc::new(ScriptedSseTransport::new(vec![round1, round2]));
        let executor = Arc::new(LocalToolExecutor::with_root(ws.path()));
        let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, executor)
            .with_api_key("sk-ant-loop-test")
            .with_transport(Arc::clone(&transport) as Arc<dyn SseTransport>);

        let (session, mut rx) =
            start_session(&adapter, SessionSpec::new("tab-loop", ws.path())).await;

        send_text(&adapter, &session, "Read hello.txt").await;

        let mut events = Vec::new();
        while let Some(ev) = rx.recv().await {
            let done = matches!(ev, AgentEvent::TurnFinished { .. });
            events.push(ev);
            if done {
                break;
            }
        }

        // Exactly one TurnStarted and one final TurnFinished(Completed) across the 2 rounds.
        let started_count = events
            .iter()
            .filter(|ev| matches!(ev, AgentEvent::TurnStarted { .. }))
            .count();
        assert_eq!(started_count, 1);

        assert!(events.iter().any(|ev| matches!(
            ev,
            AgentEvent::ToolCallStarted { call_id, name, .. }
                if call_id == "tu_read_1" && name == "read_file"
        )));
        assert!(events.iter().any(|ev| matches!(
            ev,
            AgentEvent::ToolCallFinished {
                call_id,
                output: Some(out),
                is_error: false,
                ..
            } if call_id == "tu_read_1" && out.contains("hello from momo workspace")
        )));
        assert!(events.iter().any(|ev| matches!(
            ev,
            AgentEvent::TextDelta { text, .. } if text.contains("hello from momo workspace")
        )));
        assert!(matches!(
            events.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed,
                ..
            })
        ));

        // Round 2 request must contain the assistant tool_use and Anthropic user tool_result block.
        let requests = transport.captured();
        assert_eq!(requests.len(), 2);
        let round2_msgs = &requests[1].body["messages"];
        assert_eq!(round2_msgs[1]["role"], "assistant");
        assert_eq!(round2_msgs[1]["content"][0]["type"], "tool_use");
        assert_eq!(round2_msgs[2]["role"], "user");
        assert_eq!(round2_msgs[2]["content"][0]["type"], "tool_result");
        assert_eq!(round2_msgs[2]["content"][0]["tool_use_id"], "tu_read_1");
        assert!(
            round2_msgs[2]["content"][0]["content"]
                .as_str()
                .unwrap()
                .contains("hello from momo workspace")
        );
    }

    /// An automatic title's throwaway session: the request carries no tool, a tool call the model makes anyway is
    /// never run (one round, the file never read), and no journal is written.
    #[tokio::test]
    async fn a_throwaway_session_sends_no_tools_and_never_runs_a_tool_call() {
        let ws = tempfile::tempdir().unwrap();
        fs::write(ws.path().join("hello.txt"), "secret\n").unwrap();
        let journals = tempfile::tempdir().unwrap();
        let round = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_t\",\"model\":\"claude-haiku-4-5\",\"usage\":{\"input_tokens\":20}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"read_file\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"hello.txt\\\"}\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":10}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        )
        .to_owned();
        let transport = Arc::new(ScriptedSseTransport::new(vec![round.clone(), round]));
        let executor = Arc::new(LocalToolExecutor::with_root(ws.path()));
        assert!(!executor.list_tools().is_empty());
        let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, executor)
            .with_api_key("sk-ant-title-test")
            .with_transport(Arc::clone(&transport) as Arc<dyn SseTransport>)
            .with_journal_store(Arc::new(JournalStore::new(journals.path())));
        let mut spec = SessionSpec::new("momo-title-1", ws.path());
        spec.approval_mode = ApprovalMode::ReadOnly;
        spec.ephemeral = true;
        spec.disable_tools = true;
        let (session, mut rx) = start_session(&adapter, spec).await;
        send_text(&adapter, &session, "Name this chat").await;
        let mut events = Vec::new();
        while let Some(ev) = rx.recv().await {
            let done = matches!(ev, AgentEvent::TurnFinished { .. });
            events.push(ev);
            if done {
                break;
            }
        }
        let requests = transport.captured();
        assert_eq!(requests.len(), 1, "no second round runs a tool's result");
        assert!(
            requests[0].body.get("tools").is_none(),
            "{}",
            requests[0].body
        );
        assert!(!events.iter().any(|ev| matches!(
            ev,
            AgentEvent::ToolCallFinished { output: Some(out), .. } if out.contains("secret")
        )));
        assert!(
            fs::read_dir(journals.path())
                .map(|entries| entries.count() == 0)
                .unwrap_or(true),
            "no journal of a throwaway session"
        );
    }

    #[tokio::test]
    async fn a_rejected_round_never_dispatches_a_partially_streamed_tool() {
        let stream = concat!(
            r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"id","name":"echo","input":{}}}"#,
            "\n\n",
            r#"data: {"type":"error","error":{"type":"insufficient_quota","message":"Add credits to continue."}}"#,
            "\n\n",
        );
        let mut parser = DirectSseParser::new(DirectApiProvider::Anthropic);
        let (tx, mut rx) = mpsc::channel(8);
        let outcome = drive_sse_round([stream.as_bytes().to_vec()], &mut parser, 0, &tx)
            .await
            .unwrap();
        assert_eq!(outcome.finish_reason, TurnFinishReason::Error);
        assert!(outcome.tool_calls.is_empty());
        drop(tx);
        let mut started = false;
        while let Some(event) = rx.recv().await {
            started |= matches!(event, AgentEvent::ToolCallStarted { .. });
        }
        assert!(started);
    }

    #[tokio::test]
    async fn drives_mock_sse_chunks_and_preserves_hibernation_cursor() {
        let sse = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m_sse\",\"model\":\"claude-sonnet-4-6\",\"usage\":{\"input_tokens\":12}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello \"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Rust!\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":4}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let chunks: Vec<Vec<u8>> = sse.as_bytes().chunks(23).map(<[u8]>::to_vec).collect();
        let (tx, mut rx) = mpsc::channel(16);
        let mut parser = DirectSseParser::new(DirectApiProvider::Anthropic);
        let reply = drive_sse_byte_chunks(chunks, &mut parser, &tx)
            .await
            .unwrap();
        assert_eq!(reply, "Hello Rust!");
        drop(tx);

        let mut events = Vec::new();
        while let Some(ev) = rx.recv().await {
            events.push(ev);
        }
        assert!(events.iter().any(|ev| matches!(
            ev,
            AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed,
                ..
            }
        )));

        let executor = Arc::new(MockEchoTool);
        let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, executor)
            .with_api_key("sk-ant-test-key");
        assert!(!format!("{adapter:?}").contains("sk-ant-test-key"));
        assert!(adapter.detect_installed().await.is_available());

        let mut session = adapter
            .start(SessionSpec::new("tab-direct-1", "/repo"))
            .await
            .unwrap();
        assert!(session.pid().is_none());
        adapter
            .steer(&session, TurnInput::text("focus on tests"))
            .await
            .unwrap();
        let handle = adapter.hibernate(&mut session).await.unwrap();
        assert_eq!(handle.checkpoint_cursor.as_deref(), Some("1"));
        assert_eq!(session.state(), SessionLifecycleState::Hibernated);

        let resumed = adapter
            .resume(handle.clone(), SessionSpec::new("tab-direct-1", "/repo"))
            .await
            .unwrap();
        assert_eq!(resumed.resume_handle(), Some(&handle));
    }

    /// Wave 1B: a Direct API turn writes its lifecycle records in order, and a crash while a tool ran reopens with that
    /// call once, marked unconfirmed, without the model being asked again.
    #[tokio::test]
    async fn direct_api_turn_checkpoints_and_a_crash_mid_tool_resumes_without_rerunning() {
        use crate::agent::journal::{
            TurnCheckpoint, TurnCheckpointOutcome, UNCONFIRMED_TOOL_RESULT,
        };

        let ws = tempfile::tempdir().unwrap();
        let journal_dir = tempfile::tempdir().unwrap();
        fs::write(ws.path().join("note.txt"), "note\n").unwrap();
        let round1 = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m_c1\",\"model\":\"claude-sonnet-4-6\",\"usage\":{\"input_tokens\":5}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_c1\",\"name\":\"read_file\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"note.txt\\\"}\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":3}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        )
        .to_owned();
        let round2 = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m_c2\",\"model\":\"claude-sonnet-4-6\",\"usage\":{\"input_tokens\":9}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Done.\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        )
        .to_owned();
        let transport = Arc::new(ScriptedSseTransport::new(vec![round1, round2]));
        let adapter = DirectApiAdapter::new(
            DirectApiProvider::Anthropic,
            Arc::new(LocalToolExecutor::with_root(ws.path())),
        )
        .with_api_key("sk-ant-ckpt-test")
        .with_journal_dir(journal_dir.path())
        .with_transport(Arc::clone(&transport) as Arc<dyn SseTransport>);
        let (mut session, mut rx) =
            start_session(&adapter, SessionSpec::new("tab-ckpt", ws.path())).await;
        let mut turn = TurnInput::text("Read note.txt");
        turn.turn_id = Some("turn-9".to_owned());
        turn.turn_gen = Some(9);
        adapter.send_turn(&session, turn).await.unwrap();
        while let Some(ev) = rx.recv().await {
            if matches!(ev, AgentEvent::TurnFinished { .. }) {
                break;
            }
        }
        let handle = adapter.hibernate(&mut session).await.unwrap();

        let store = JournalStore::new(journal_dir.path());
        let path = store.path_for(&handle.native_id).unwrap();
        let raw = fs::read_to_string(&path).unwrap();
        let records: Vec<(usize, TurnCheckpoint)> = raw
            .lines()
            .enumerate()
            .filter_map(
                |(i, line)| match serde_json::from_str::<JournalEntry>(line).ok()? {
                    JournalEntry::Checkpoint {
                        turn: Some(turn), ..
                    } => Some((i, turn)),
                    _ => None,
                },
            )
            .collect();
        assert_eq!(records.len(), 4, "{records:?}");
        assert!(
            matches!(&records[0].1, TurnCheckpoint::InputAccepted { message_index: 0, turn_id: Some(id), turn_gen: Some(9) } if id == "turn-9")
        );
        assert!(
            matches!(&records[1].1, TurnCheckpoint::ToolStarted { call_id, arguments, .. } if call_id == "tu_c1" && arguments["path"] == "note.txt")
        );
        assert!(
            matches!(&records[2].1, TurnCheckpoint::ToolResult { call_id, is_error: false, .. } if call_id == "tu_c1")
        );
        assert!(matches!(
            &records[3].1,
            TurnCheckpoint::Finished {
                outcome: TurnCheckpointOutcome::Completed,
                recovered: false
            }
        ));

        // The crash: everything after the tool's start record is lost, the last write torn.
        let lines: Vec<&str> = raw.lines().collect();
        let cut = lines[..=records[1].0].join("\n");
        fs::write(
            &path,
            format!("{cut}\n{{\"type\":\"message\",\"seq\":77,\"mess"),
        )
        .unwrap();

        let idle = Arc::new(ScriptedSseTransport::new(Vec::new()));
        let reopened = DirectApiAdapter::new(
            DirectApiProvider::Anthropic,
            Arc::new(LocalToolExecutor::with_root(ws.path())),
        )
        .with_api_key("sk-ant-ckpt-test")
        .with_journal_dir(journal_dir.path())
        .with_transport(Arc::clone(&idle) as Arc<dyn SseTransport>);
        for _ in 0..2 {
            let mut session = reopened
                .resume(handle.clone(), SessionSpec::new("tab-ckpt", ws.path()))
                .await
                .unwrap();
            let messages = reopened.session_messages(&session).await;
            let calls: Vec<&Value> = messages
                .iter()
                .flat_map(|m| m["content"].as_array().into_iter().flatten())
                .filter(|block| block["type"] == "toolCall")
                .collect();
            assert_eq!(calls.len(), 1, "{messages:?}");
            let results: Vec<&Value> = messages
                .iter()
                .filter(|m| m["role"] == "toolResult")
                .collect();
            assert_eq!(results.len(), 1);
            assert_eq!(results[0]["toolCallId"], "tu_c1");
            assert_eq!(results[0]["isError"], true);
            assert_eq!(results[0]["content"][0]["text"], UNCONFIRMED_TOOL_RESULT);
            assert_eq!(messages.last().unwrap()["stopReason"], "error");
            reopened.stop(&mut session).await.unwrap();
        }
        assert!(
            idle.captured().is_empty(),
            "nothing is sent to the provider on resume"
        );
        assert_eq!(
            fs::read_to_string(ws.path().join("note.txt")).unwrap(),
            "note\n"
        );
    }

    #[tokio::test]
    async fn persists_direct_api_session_to_journal_and_resumes_across_restart_with_corrupt_tail() {
        let ws = tempfile::tempdir().unwrap();
        let journal_dir = tempfile::tempdir().unwrap();
        fs::write(ws.path().join("note.txt"), "persisted workspace note\n").unwrap();

        let round1 = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m_j1\",\"model\":\"claude-sonnet-4-6\",\"usage\":{\"input_tokens\":25}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_j1\",\"name\":\"read_file\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"note.txt\\\"}\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":8}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        )
        .to_owned();

        let round2 = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m_j2\",\"model\":\"claude-sonnet-4-6\",\"usage\":{\"input_tokens\":60}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Note read successfully.\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":12}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        )
        .to_owned();

        let transport1 = Arc::new(ScriptedSseTransport::new(vec![round1, round2]));
        let executor1 = Arc::new(LocalToolExecutor::with_root(ws.path()));
        let adapter1 = DirectApiAdapter::new(DirectApiProvider::Anthropic, executor1)
            .with_api_key("sk-ant-journal-test")
            .with_journal_dir(journal_dir.path())
            .with_transport(Arc::clone(&transport1) as Arc<dyn SseTransport>);

        let (mut session1, mut rx1) =
            start_session(&adapter1, SessionSpec::new("tab-journal-resume", ws.path())).await;
        send_text(&adapter1, &session1, "Read note.txt").await;
        while let Some(ev) = rx1.recv().await {
            if matches!(ev, AgentEvent::TurnFinished { .. }) {
                break;
            }
        }

        let handle = adapter1.hibernate(&mut session1).await.unwrap();
        assert!(
            handle.native_id.starts_with("direct:"),
            "expected direct:<uuid> handle, got {}",
            handle.native_id
        );
        assert_eq!(handle.native_id.len(), "direct:".len() + 36);
        assert_eq!(handle.checkpoint_cursor.as_deref(), Some("4"));

        // Verify persisted journal snapshot contains messages, tool call, tool result, and usage.
        let store = JournalStore::new(journal_dir.path());
        let saved = store.load(&handle.native_id).unwrap();
        assert_eq!(saved.messages.len(), 4);
        assert_eq!(saved.total_usage.input_tokens, 85);
        assert_eq!(saved.total_usage.output_tokens, 20);

        // Append a simulated crash-truncated trailing line before resuming in a fresh adapter.
        {
            use std::io::Write as _;
            let path = store.path_for(&handle.native_id).unwrap();
            let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
            file.write_all(b"{\"type\":\"message\",\"seq\":99,\"truncated")
                .unwrap();
        }

        // Simulate app restart with a brand-new DirectApiAdapter pointing at the same journal dir.
        let round3 = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m_j3\",\"model\":\"claude-sonnet-4-6\",\"usage\":{\"input_tokens\":90}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Continuing after restart.\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":9}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        )
        .to_owned();

        let transport2 = Arc::new(ScriptedSseTransport::new(vec![round3]));
        let executor2 = Arc::new(LocalToolExecutor::with_root(ws.path()));
        let adapter2 = DirectApiAdapter::new(DirectApiProvider::Anthropic, executor2)
            .with_api_key("sk-ant-journal-test")
            .with_journal_dir(journal_dir.path())
            .with_transport(Arc::clone(&transport2) as Arc<dyn SseTransport>);

        let mut session2 = adapter2
            .resume(
                handle.clone(),
                SessionSpec::new("tab-journal-resume", ws.path()),
            )
            .await
            .unwrap();
        let mut rx2 = session2.take_events().unwrap();
        assert_eq!(
            adapter2
                .session_history("tab-journal-resume")
                .unwrap()
                .len(),
            4
        );

        send_text(&adapter2, &session2, "Summarize what you read").await;
        while let Some(ev) = rx2.recv().await {
            if matches!(ev, AgentEvent::TurnFinished { .. }) {
                break;
            }
        }

        // Resumed HTTP request must carry all 4 prior messages plus the new 5th user prompt.
        let reqs = transport2.captured();
        assert_eq!(reqs.len(), 1);
        let wire_msgs = reqs[0].body["messages"].as_array().unwrap();
        assert_eq!(wire_msgs.len(), 5);
        assert_eq!(wire_msgs[0]["content"], "Read note.txt");
        assert_eq!(wire_msgs[1]["content"][0]["type"], "tool_use");
        assert_eq!(wire_msgs[2]["content"][0]["type"], "tool_result");
        assert_eq!(wire_msgs[3]["content"], "Note read successfully.");
        assert_eq!(
            wire_msgs[4]["content"][0]["text"],
            "Summarize what you read"
        );

        // Reloading the journal after the follow-up turn shows clean, repaired JSONL with 6 messages.
        let final_snap = store.load(&handle.native_id).unwrap();
        assert!(!final_snap.recovered_corrupt_tail);
        assert_eq!(final_snap.messages.len(), 6);
        assert_eq!(final_snap.total_usage.input_tokens, 175);
        assert_eq!(final_snap.total_usage.output_tokens, 29);
    }

    #[test]
    fn enforces_https_for_authenticated_non_loopback_direct_api_endpoints() {
        let msgs = vec![ConversationMessage::user("hi")];

        // HTTPS with credentials is allowed.
        let mut https_spec = SessionSpec::new("t-https", "/repo");
        https_spec.api_config = Some(DirectApiConfig {
            provider: DirectApiProvider::OpenAiCompatible,
            base_url: Some("https://api.example.com/v1".to_owned()),
            api_key_env: None,
            max_output_tokens: None,
            max_tool_rounds: None,
        });
        assert!(
            build_http_request(
                DirectApiProvider::OpenAiCompatible,
                &https_spec,
                &msgs,
                &[],
                Some("sk-secret"),
                None,
            )
            .is_ok()
        );

        // Plaintext HTTP to loopback hosts with credentials is allowed.
        for loopback in [
            "http://127.0.0.1:11434/v1",
            "http://localhost:11434/v1",
            "http://[::1]:11434/v1",
        ] {
            let mut local_spec = SessionSpec::new("t-local", "/repo");
            local_spec.api_config = Some(DirectApiConfig {
                provider: DirectApiProvider::OpenAiCompatible,
                base_url: Some(loopback.to_owned()),
                api_key_env: None,
                max_output_tokens: None,
                max_tool_rounds: None,
            });
            assert!(
                build_http_request(
                    DirectApiProvider::OpenAiCompatible,
                    &local_spec,
                    &msgs,
                    &[],
                    Some("sk-local"),
                    None,
                )
                .is_ok(),
                "expected loopback endpoint {loopback} to be allowed"
            );
        }

        // Plaintext HTTP to a non-loopback host with credentials MUST be rejected.
        let mut insecure_spec = SessionSpec::new("t-insecure", "/repo");
        insecure_spec.api_config = Some(DirectApiConfig {
            provider: DirectApiProvider::OpenAiCompatible,
            base_url: Some("http://example.com/v1".to_owned()),
            api_key_env: None,
            max_output_tokens: None,
            max_tool_rounds: None,
        });
        let err = build_http_request(
            DirectApiProvider::OpenAiCompatible,
            &insecure_spec,
            &msgs,
            &[],
            Some("sk-secret"),
            None,
        )
        .unwrap_err();
        assert_eq!(err.code(), "invalid_spec");
        assert!(err.to_string().contains("plaintext http://"));

        // Plaintext HTTP to a non-loopback host WITHOUT credentials remains valid for unauthenticated endpoints.
        assert!(
            build_http_request(
                DirectApiProvider::OpenAiCompatible,
                &insecure_spec,
                &msgs,
                &[],
                None,
                None,
            )
            .is_ok()
        );
    }

    /// One Anthropic round asking for `calls` (`(id, tool, input JSON)`), or answering in text when empty.
    #[tokio::test]
    async fn a_memory_upkeep_turn_reads_but_never_writes_under_full_access_and_the_next_turn_is_unrestricted()
     {
        let ws = tempfile::tempdir().unwrap();
        std::fs::write(ws.path().join("notes.md"), "hello").unwrap();
        let outside = tempfile::tempdir().unwrap();
        let external = outside.path().join("outside.txt");
        std::fs::write(&external, "outside").unwrap();
        let read_external = json!({"path": &external}).to_string();
        let write_external = json!({"path": &external, "content":"updated"}).to_string();
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            scripted_round(&[
                ("w1", "write_file", r#"{"path":"owned.txt","content":"x"}"#),
                (
                    "p1",
                    "momo_ptc",
                    r#"{"steps":[{"id":"list","tool":"momo_sessions","args":{}}]}"#,
                ),
                ("c1", "run_command", r#"{"command":"touch pwned.txt"}"#),
                (
                    "c2",
                    "run_command",
                    r#"{"command":"git status; touch pwned.txt"}"#,
                ),
                ("r1", "read_file", r#"{"path":"notes.md"}"#),
                ("outside", "read_file", &read_external),
            ]),
            scripted_round(&[]),
            scripted_round(&[("r2", "read_file", &read_external)]),
            scripted_round(&[("w2", "write_file", &write_external)]),
            scripted_round(&[]),
        ]));
        let executor = Arc::new(LocalToolExecutor::with_root(ws.path()));
        let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, executor)
            .with_api_key("sk-ant-scope-test")
            .with_transport(transport);
        let mut spec = SessionSpec::new("tab-upkeep", ws.path());
        spec.approval_mode = ApprovalMode::FullAccess;
        let (session, mut rx) = start_session(&adapter, spec).await;

        let mut upkeep = TurnInput::text("memory upkeep");
        upkeep.permission_scope = Some(crate::agent::types::TurnPermissionScope::MemoryUpkeep);
        adapter.send_turn(&session, upkeep).await.unwrap();
        let events = finished_turn(&mut rx).await;
        assert!(!ws.path().join("owned.txt").exists());
        assert!(!ws.path().join("pwned.txt").exists());
        let finished: Vec<(&str, bool, &str)> = events
            .iter()
            .filter_map(|ev| match ev {
                AgentEvent::ToolCallFinished {
                    call_id,
                    is_error,
                    output,
                    ..
                } => Some((call_id.as_str(), *is_error, output.as_deref().unwrap_or(""))),
                _ => None,
            })
            .collect();
        for denied in ["w1", "p1", "c1", "c2"] {
            assert!(
                finished
                    .iter()
                    .any(|(id, err, out)| *id == denied && *err && out.contains("memory_upkeep")),
                "{denied}: {finished:?}"
            );
        }
        assert!(
            finished
                .iter()
                .any(|(id, err, out)| *id == "r1" && !*err && out.contains("hello")),
            "{finished:?}"
        );

        assert!(
            finished.iter().any(|(id, err, out)| *id == "outside"
                && *err
                && out.contains("escapes workspace root")),
            "{finished:?}"
        );

        // The scope was this turn's alone: the session's own full access applies to the next one.
        send_text(&adapter, &session, "Write it").await;
        finished_turn(&mut rx).await;
        assert_eq!(std::fs::read_to_string(external).unwrap(), "updated");
    }

    #[tokio::test]
    async fn bot_writes_only_its_own_files_and_refuses_before_approval() {
        let project = tempfile::tempdir().unwrap();
        let bot = tempfile::tempdir().unwrap();
        let file = project.path().join("project.txt");
        std::fs::write(&file, "original").unwrap();
        for mode in [ApprovalMode::FullAccess, ApprovalMode::Ask] {
            let external = json!({"path":file,"content":"modified"}).to_string();
            let read = json!({"path":file}).to_string();
            let mut calls = vec![("outside", "write_file", external.as_str())];
            if mode == ApprovalMode::FullAccess {
                calls.extend([
                    (
                        "local",
                        "write_file",
                        r#"{"path":"skills/helper/SKILL.md","content":"skill"}"#,
                    ),
                    ("query", "read_file", read.as_str()),
                    (
                        "inspect",
                        "run_command",
                        if cfg!(windows) {
                            r#"{"command":"dir && dir"}"#
                        } else {
                            r#"{"command":"pwd && ls | wc -l"}"#
                        },
                    ),
                ]);
            }
            let adapter = DirectApiAdapter::new(
                DirectApiProvider::Anthropic,
                Arc::new(LocalToolExecutor::new()),
            )
            .with_api_key("test")
            .with_transport(Arc::new(ScriptedSseTransport::new(vec![
                scripted_round(&calls),
                scripted_round(&[]),
            ])));
            let mut spec = SessionSpec::new("bot", bot.path());
            spec.bot_coordinator = true;
            spec.approval_mode = mode;
            let (session, mut rx) = start_session(&adapter, spec).await;
            send_text(&adapter, &session, "improve project").await;
            let events =
                tokio::time::timeout(std::time::Duration::from_secs(10), finished_turn(&mut rx))
                    .await
                    .unwrap();
            assert!(events.iter().any(|e| matches!(e, AgentEvent::ToolCallFinished {is_error:true,output:Some(s), ..} if s.contains(&crate::agent::bot_guard::policy().refusal))));
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, AgentEvent::ApprovalRequested { .. }))
            );
            if mode == ApprovalMode::FullAccess {
                assert!(events.iter().any(|e| matches!(e, AgentEvent::ToolCallFinished {call_id,is_error:false, ..} if call_id == "inspect")), "{events:?}");
                assert!(events.iter().any(|e| matches!(e, AgentEvent::ToolCallFinished {call_id,is_error:false,output:Some(s), ..} if call_id == "query" && s.contains("original"))));
                assert_eq!(
                    std::fs::read_to_string(bot.path().join("skills/helper/SKILL.md")).unwrap(),
                    "skill"
                );
            }
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "original");
        }
    }

    #[tokio::test]
    async fn enforces_read_only_and_ask_policies_on_mutating_tools() {
        let ws = tempfile::tempdir().unwrap();
        let target_file = ws.path().join("blocked.txt");

        let mutating_round = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m_p1\",\"model\":\"claude-sonnet-4-6\",\"usage\":{\"input_tokens\":10}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_w1\",\"name\":\"write_file\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"blocked.txt\\\",\\\"content\\\":\\\"owned\\\"}\"}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_cmd1\",\"name\":\"run_command\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"command\\\":\\\"echo should-not-run\\\"}\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":12}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        )
        .to_owned();

        let done_round = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m_p2\",\"model\":\"claude-sonnet-4-6\",\"usage\":{\"input_tokens\":15}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Understood.\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":4}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        )
        .to_owned();

        // 1. ReadOnly must block both write_file and run_command.
        let transport_ro = Arc::new(ScriptedSseTransport::new(vec![
            mutating_round.clone(),
            done_round.clone(),
        ]));
        let executor = Arc::new(LocalToolExecutor::with_root(ws.path()));
        let adapter_ro = DirectApiAdapter::new(
            DirectApiProvider::Anthropic,
            Arc::clone(&executor) as Arc<dyn ToolExecutor>,
        )
        .with_api_key("sk-ant-policy-test")
        .with_transport(transport_ro);

        let mut ro_spec = SessionSpec::new("tab-ro", ws.path());
        ro_spec.approval_mode = ApprovalMode::ReadOnly;
        let (ro_session, mut ro_rx) = start_session(&adapter_ro, ro_spec).await;
        send_text(&adapter_ro, &ro_session, "Write file and run shell").await;

        let mut ro_events = Vec::new();
        while let Some(ev) = ro_rx.recv().await {
            let done = matches!(ev, AgentEvent::TurnFinished { .. });
            ro_events.push(ev);
            if done {
                break;
            }
        }
        assert!(!target_file.exists(), "ReadOnly must NOT allow write_file");
        let denied_count = ro_events
            .iter()
            .filter(|ev| {
                matches!(
                    ev,
                    AgentEvent::ToolCallFinished {
                        is_error: true,
                        output: Some(out),
                        ..
                    } if out.contains("policy_denied") && out.contains("read_only")
                )
            })
            .count();
        assert_eq!(denied_count, 2);

        // 2. Ask holds each call until the person answers its card: the write allowed once runs, the denied
        // command does not.
        let transport_ask = Arc::new(ScriptedSseTransport::new(vec![mutating_round, done_round]));
        let adapter_ask = DirectApiAdapter::new(DirectApiProvider::Anthropic, executor)
            .with_api_key("sk-ant-policy-test")
            .with_transport(transport_ask);

        let mut ask_spec = SessionSpec::new("tab-ask", ws.path());
        ask_spec.approval_mode = ApprovalMode::Ask;
        let (ask_session, mut ask_rx) = start_session(&adapter_ask, ask_spec).await;
        adapter_ask
            .send_turn(
                &ask_session,
                TurnInput::text("Try mutating without approval"),
            )
            .await
            .unwrap();

        assert!(adapter_ask.answers_approvals());
        let mut ask_events = Vec::new();
        while let Some(ev) = ask_rx.recv().await {
            let done = matches!(ev, AgentEvent::TurnFinished { .. });
            if let AgentEvent::ApprovalRequested {
                request_id,
                tool_name,
                ..
            } = &ev
            {
                assert!(adapter_ask.offers_session_approval("tab-ask", request_id));
                let decision = if tool_name.as_deref() == Some("write_file") {
                    assert!(
                        !target_file.exists(),
                        "Ask must NOT run write_file before its answer"
                    );
                    ApprovalDecision::AllowOnce
                } else {
                    ApprovalDecision::Deny { reason: None }
                };
                adapter_ask
                    .respond_approval(&ask_session, request_id, decision)
                    .await
                    .unwrap();
            }
            ask_events.push(ev);
            if done {
                break;
            }
        }
        assert_eq!(std::fs::read_to_string(&target_file).unwrap(), "owned");
        let approval_req_count = ask_events
            .iter()
            .filter(|ev| matches!(ev, AgentEvent::ApprovalRequested { .. }))
            .count();
        assert_eq!(approval_req_count, 2);
        let ask_denied = ask_events
            .iter()
            .filter_map(|ev| match ev {
                AgentEvent::ToolCallFinished {
                    is_error: true,
                    output: Some(out),
                    name,
                    ..
                } if out.contains("approval_denied") => name.clone(),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(ask_denied, vec!["run_command".to_owned()]);
    }

    #[tokio::test]
    async fn a_stop_while_an_ask_call_waits_ends_the_turn_with_the_call_unrun() {
        let ws = tempfile::tempdir().unwrap();
        let target_file = ws.path().join("held.txt");
        let round = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m_h1\",\"model\":\"claude-sonnet-4-6\",\"usage\":{\"input_tokens\":10}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_h1\",\"name\":\"write_file\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"held.txt\\\",\\\"content\\\":\\\"x\\\"}\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":5}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        )
        .to_owned();
        let adapter = DirectApiAdapter::new(
            DirectApiProvider::Anthropic,
            Arc::new(LocalToolExecutor::with_root(ws.path())),
        )
        .with_api_key("sk-ant-held")
        .with_transport(Arc::new(ScriptedSseTransport::new(vec![round])));
        let mut spec = SessionSpec::new("tab-held", ws.path());
        spec.approval_mode = ApprovalMode::Ask;
        let (session, mut rx) = start_session(&adapter, spec).await;
        send_text(&adapter, &session, "Write it").await;
        let mut held = None;
        while let Some(ev) = rx.recv().await {
            match ev {
                AgentEvent::ApprovalRequested { request_id, .. } => {
                    held = Some(request_id);
                    adapter.interrupt(&session).await.unwrap();
                }
                AgentEvent::TurnFinished { reason, .. } => {
                    assert_eq!(reason, TurnFinishReason::Interrupted);
                    break;
                }
                _ => {}
            }
        }
        let held = held.expect("the call asked for approval");
        // A late answer to a call the stopped turn dropped runs nothing.
        adapter
            .respond_approval(&session, &held, ApprovalDecision::AllowOnce)
            .await
            .unwrap();
        assert!(!target_file.exists());
    }

    #[tokio::test]
    async fn an_ephemeral_session_writes_no_journal() {
        let dir = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let adapter =
            DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                .with_api_key("sk-ant-ephemeral")
                .with_journal_dir(dir.path());
        let mut spec = SessionSpec::new("momo-suggest", ws.path());
        spec.ephemeral = true;
        adapter.start(spec).await.unwrap();
        assert_eq!(fs::read_dir(dir.path()).map_or(0, Iterator::count), 0);
        adapter
            .start(SessionSpec::new("tab-kept", ws.path()))
            .await
            .unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn propagates_journal_write_errors_instead_of_dropping_them() {
        let dir = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let adapter =
            DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                .with_api_key("sk-ant-jerr")
                .with_journal_dir(dir.path());

        let session = adapter
            .start(SessionSpec::new("tab-jerr", ws.path()))
            .await
            .unwrap();

        // Replace the journal file with a directory so appending fails deterministically.
        let store = JournalStore::new(dir.path());
        let journal_path = store
            .path_for(&session.resume_handle().unwrap().native_id)
            .unwrap();
        fs::remove_file(&journal_path).unwrap();
        fs::create_dir(&journal_path).unwrap();

        let err = adapter
            .steer(&session, TurnInput::text("this write must fail"))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "transport");
    }

    #[tokio::test]
    async fn older_turn_cleanup_does_not_cancel_newer_overlapping_turn() {
        use std::sync::atomic::AtomicUsize;
        use std::time::Duration;

        struct DelayedTransport {
            calls: AtomicUsize,
            turn1_started: tokio::sync::Notify,
            turn2_release: tokio::sync::Notify,
        }

        impl SseTransport for DelayedTransport {
            fn stream_round<'a>(
                &'a self,
                _provider: DirectApiProvider,
                _request: &'a DirectApiHttpRequest,
                _round: u32,
                tx: &'a mpsc::Sender<AgentEvent>,
            ) -> BoxFuture<'a, Result<RoundOutcome, AgentError>> {
                let idx = self.calls.fetch_add(1, Ordering::Relaxed);
                Box::pin(async move {
                    if idx == 0 {
                        self.turn1_started.notify_one();
                        tokio::time::sleep(Duration::from_secs(30)).await;
                    } else {
                        self.turn2_release.notified().await;
                    }
                    let _ = tx
                        .send(AgentEvent::TextDelta {
                            text: format!("reply-{idx}"),
                            block_index: Some(0),
                        })
                        .await;
                    Ok(RoundOutcome {
                        assistant_text: format!("reply-{idx}"),
                        tool_calls: Vec::new(),
                        usage: Vec::new(),
                        finish_reason: TurnFinishReason::Completed,
                        terminal_event: None,
                    })
                })
            }
        }

        let ws = tempfile::tempdir().unwrap();
        let transport = Arc::new(DelayedTransport {
            calls: AtomicUsize::new(0),
            turn1_started: tokio::sync::Notify::new(),
            turn2_release: tokio::sync::Notify::new(),
        });
        let adapter =
            DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                .with_api_key("sk-ant-gen-test")
                .with_transport(Arc::clone(&transport) as Arc<dyn SseTransport>);

        let (session, mut rx) =
            start_session(&adapter, SessionSpec::new("tab-gen", ws.path())).await;

        // Start turn 1 and wait until it is blocked in transport.
        let mut t1 = TurnInput::text("turn-1");
        t1.turn_id = Some("t1".to_owned());
        adapter.send_turn(&session, t1).await.unwrap();
        transport.turn1_started.notified().await;

        // Start turn 2, cancelling turn 1; wait for turn 1's Interrupted event and cleanup.
        let mut t2 = TurnInput::text("turn-2");
        t2.turn_id = Some("t2".to_owned());
        adapter.send_turn(&session, t2).await.unwrap();

        let mut saw_t1_interrupted = false;
        while let Some(ev) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            if matches!(
                ev,
                AgentEvent::TurnFinished {
                    turn_id: Some(ref id),
                    reason: TurnFinishReason::Interrupted,
                    ..
                } if id == "t1"
            ) {
                saw_t1_interrupted = true;
                break;
            }
        }
        assert!(saw_t1_interrupted);

        // Give turn 1's cleanup task time to run, then release turn 2; turn 2 MUST finish Completed.
        tokio::time::sleep(Duration::from_millis(50)).await;
        transport.turn2_release.notify_one();

        let mut saw_t2_completed = false;
        while let Some(ev) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            if let AgentEvent::TurnFinished {
                turn_id: Some(id),
                reason,
                ..
            } = ev
                && id == "t2"
            {
                assert_eq!(reason, TurnFinishReason::Completed);
                saw_t2_completed = true;
                break;
            }
        }
        assert!(saw_t2_completed);
    }

    #[tokio::test]
    async fn turn_events_preserve_journal_handle_id_instead_of_provider_response_id() {
        let ws = tempfile::tempdir().unwrap();
        let journal_dir = tempfile::tempdir().unwrap();

        let openai_sse = concat!(
            "event: response.created\n",
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_transient_999\",\"model\":\"gpt-5.4\"}}\n\n",
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"Persisted reply\"}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_transient_999\",\"usage\":{\"input_tokens\":10,\"output_tokens\":4}}}\n\n",
        )
        .to_owned();

        let transport1 = Arc::new(ScriptedSseTransport::new(vec![openai_sse]));
        let adapter1 = DirectApiAdapter::new(DirectApiProvider::OpenAi, Arc::new(NoopToolExecutor))
            .with_api_key("sk-openai-test")
            .with_journal_dir(journal_dir.path())
            .with_transport(Arc::clone(&transport1) as Arc<dyn SseTransport>);

        let mut session1 = adapter1
            .start(SessionSpec::new("tab-r2-p0-2", ws.path()))
            .await
            .unwrap();
        let initial_handle = session1.resume_handle().cloned().expect("initial handle");
        let mut rx1 = session1.take_events().unwrap();

        send_text(&adapter1, &session1, "Remember this turn").await;

        let mut start_handle = None;
        let mut finish_handle = None;
        while let Some(ev) = tokio::time::timeout(std::time::Duration::from_secs(5), rx1.recv())
            .await
            .unwrap()
        {
            match ev {
                AgentEvent::TurnStarted { resume_handle, .. } => {
                    start_handle = resume_handle.map(|b| *b);
                }
                AgentEvent::TurnFinished { resume_handle, .. } => {
                    finish_handle = resume_handle.map(|b| *b);
                    break;
                }
                _ => {}
            }
        }

        let start_handle = start_handle.expect("TurnStarted must carry journal handle");
        let finish_handle = finish_handle.expect("TurnFinished must carry journal handle");
        assert_eq!(start_handle.native_id, initial_handle.native_id);
        assert_eq!(finish_handle.native_id, initial_handle.native_id);
        assert_ne!(finish_handle.native_id, "resp_transient_999");
        assert_eq!(
            finish_handle
                .metadata
                .get("lastProviderResponseId")
                .map(String::as_str),
            Some("resp_transient_999")
        );

        adapter1.stop(&mut session1).await.unwrap();
        // Simulate restart using the handle emitted in TurnFinished: reload must find all turns!
        let adapter2 = DirectApiAdapter::new(DirectApiProvider::OpenAi, Arc::new(NoopToolExecutor))
            .with_api_key("sk-openai-test")
            .with_journal_dir(journal_dir.path());
        let _session2 = adapter2
            .resume(
                finish_handle.clone(),
                SessionSpec::new("tab-r2-p0-2-restarted", ws.path()),
            )
            .await
            .unwrap();
        let reloaded = adapter2
            .session_history("tab-r2-p0-2-restarted")
            .expect("reloaded history");
        assert_eq!(reloaded.len(), 2);
        assert_eq!(reloaded[0].content, "Remember this turn");
        assert_eq!(reloaded[1].content, "Persisted reply");
    }

    #[tokio::test]
    async fn r15_switch_history_survives_a_resume_from_the_journal() {
        // R15: A Direct API tab opened by an account/backend switch is seeded with the previous conversation; a restart
        // resumes it from the journal with no handoff, and must still have that conversation.
        let ws = tempfile::tempdir().unwrap();
        let journal_dir = tempfile::tempdir().unwrap();
        let adapter1 = DirectApiAdapter::new(DirectApiProvider::OpenAi, Arc::new(NoopToolExecutor))
            .with_api_key("sk-openai-test")
            .with_journal_dir(journal_dir.path());
        let mut spec = SessionSpec::new("tab-r15-switch", ws.path());
        spec.initial_history = vec![
            crate::agent::types::HistoryMessage {
                attribution: Some("agent".into()),
                role: "user".into(),
                content: "Remember codename ORION".into(),
            },
            crate::agent::types::HistoryMessage {
                attribution: None,
                role: "assistant".into(),
                content: "Stored ORION.".into(),
            },
        ];
        let mut session1 = adapter1.start(spec).await.unwrap();
        let handle = session1.resume_handle().cloned().expect("journal handle");
        adapter1.stop(&mut session1).await.unwrap();

        let adapter2 = DirectApiAdapter::new(DirectApiProvider::OpenAi, Arc::new(NoopToolExecutor))
            .with_api_key("sk-openai-test")
            .with_journal_dir(journal_dir.path());
        let _session2 = adapter2
            .resume(handle, SessionSpec::new("tab-r15-restarted", ws.path()))
            .await
            .unwrap();
        let reloaded = adapter2
            .session_history("tab-r15-restarted")
            .expect("reloaded history");
        assert_eq!(reloaded.len(), 2);
        assert_eq!(reloaded[0].content, "Remember codename ORION");
        assert_eq!(reloaded[1].content, "Stored ORION.");
        let rows = crate::agent::journal::conversation_messages_to_omp_transcript_with_timestamps(
            reloaded,
            &[],
        );
        assert_eq!(rows[0]["attribution"], "agent");
        assert!(rows[1].get("attribution").is_none());
    }

    #[tokio::test]
    async fn two_new_sessions_with_same_id_never_load_each_others_history() {
        let ws = tempfile::tempdir().unwrap();
        let journal_dir = tempfile::tempdir().unwrap();

        let sse = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_s1\",\"model\":\"claude-sonnet-4-6\",\"usage\":{\"input_tokens\":10}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Secret from session A\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        )
        .to_owned();

        let adapter1 =
            DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                .with_api_key("sk-ant-test")
                .with_journal_dir(journal_dir.path())
                .with_transport(Arc::new(ScriptedSseTransport::new(vec![sse])));

        let mut session_a = adapter1
            .start(SessionSpec::new("reused-pid-123-1", ws.path()))
            .await
            .unwrap();
        let handle_a = session_a.resume_handle().cloned().unwrap();
        let mut rx_a = session_a.take_events().unwrap();
        send_text(&adapter1, &session_a, "Private prompt A").await;
        while let Some(ev) = rx_a.recv().await {
            if matches!(ev, AgentEvent::TurnFinished { .. }) {
                break;
            }
        }
        adapter1.stop(&mut session_a).await.unwrap();

        // Start a brand-new session with the exact same `session_id` (simulating PID reuse)
        // and NO explicit resume handle: it must get a distinct UUID journal and empty history.
        let adapter2 =
            DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                .with_api_key("sk-ant-test")
                .with_journal_dir(journal_dir.path());
        let session_b = adapter2
            .start(SessionSpec::new("reused-pid-123-1", ws.path()))
            .await
            .unwrap();
        let handle_b = session_b.resume_handle().cloned().unwrap();

        assert_ne!(handle_a.native_id, handle_b.native_id);
        assert!(
            adapter2
                .session_history("reused-pid-123-1")
                .unwrap()
                .is_empty(),
            "fresh session must not inherit history from an earlier session with the same session_id"
        );

        // Explicit resume with handle_a MUST still load session A's history.
        let _resumed_a = adapter2
            .resume(handle_a, SessionSpec::new("explicit-resume-a", ws.path()))
            .await
            .unwrap();
        let hist_a = adapter2.session_history("explicit-resume-a").unwrap();
        assert_eq!(hist_a.len(), 2);
        assert_eq!(hist_a[0].content, "Private prompt A");
        assert_eq!(hist_a[1].content, "Secret from session A");
    }

    #[test]
    fn execution_uses_discovered_env_base_urls_when_api_config_has_no_explicit_base_url() {
        let mut ollama_spec = SessionSpec::new("env-ollama", "/repo");
        ollama_spec
            .env
            .insert("OLLAMA_HOST".to_owned(), "127.0.0.1:11439".to_owned());
        let req = build_http_request(
            DirectApiProvider::OpenAiCompatible,
            &ollama_spec,
            &[ConversationMessage::user("hi")],
            &[],
            None,
            None,
        )
        .expect("OLLAMA_HOST request builds cleanly");
        assert_eq!(req.url, "http://127.0.0.1:11439/v1/chat/completions");

        let mut openai_compat_spec = SessionSpec::new("env-compat", "/repo");
        openai_compat_spec.env.insert(
            "OPENAI_BASE_URL".to_owned(),
            "https://litellm.example.com/v1".to_owned(),
        );
        let req2 = build_http_request(
            DirectApiProvider::OpenAiCompatible,
            &openai_compat_spec,
            &[ConversationMessage::user("hi")],
            &[],
            Some("sk-compat"),
            None,
        )
        .expect("OPENAI_BASE_URL request builds cleanly");
        assert_eq!(req2.url, "https://litellm.example.com/v1/chat/completions");
    }

    #[test]
    fn image_budget_replaces_only_old_images_in_every_wire_format() {
        let spec = SessionSpec::new("photos", "/repo");
        let mut mixed = crate::agent::attachments::pictures();
        mixed[0].mime_type = " IMAGE/PNG ".into();
        mixed[0].path = Some("private/image.png".into());
        mixed.insert(
            1,
            TurnAttachment {
                name: "note".into(),
                mime_type: "text/plain".into(),
                data_base64: Some("b2s=".into()),
                path: None,
                client_message_id: None,
            },
        );
        let history = [
            ConversationMessage::user_with_attachments("", mixed),
            ConversationMessage::user_with_attachments(
                "now",
                vec![crate::agent::attachments::pictures().remove(0); 19],
            ),
        ];
        for provider in [
            DirectApiProvider::Anthropic,
            DirectApiProvider::OpenAi,
            DirectApiProvider::Google,
            DirectApiProvider::OpenRouter,
            DirectApiProvider::OpenAiCompatible,
        ] {
            let req =
                build_http_request(provider, &spec, &history, &[], Some("test"), None).unwrap();
            let key = if provider == DirectApiProvider::OpenAi {
                "input"
            } else {
                "messages"
            };
            let earlier = &req.body[key][0]["content"];
            assert_eq!(earlier[0]["text"], "[image left out: image.png]");
            assert_eq!(earlier[0]["type"], earlier[1]["type"]);
            assert_eq!(earlier[1]["text"], "[Attachment: note]\nok");
            assert_eq!(earlier[2]["text"], "[image left out: image.png]");
            assert_eq!(req.body[key][1]["content"].as_array().unwrap().len(), 20);
        }
    }

    #[tokio::test]
    async fn image_budget_survives_resume_and_tool_rounds_without_rewriting_history() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("note.txt"), "ok").unwrap();
        let original = root.join("old.png");
        fs::write(&original, [1]).unwrap();
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            text_round("first"),
            tool_use_round("read"),
            text_round("second"),
        ]));
        let adapter = || {
            DirectApiAdapter::new(
                DirectApiProvider::Anthropic,
                Arc::new(LocalToolExecutor::with_root(root)),
            )
            .with_api_key("test")
            .with_journal_dir(root)
            .with_transport(transport.clone())
        };
        let first = adapter();
        let spec = SessionSpec::new("photos", root);
        let (mut session, mut events) = start_session(&first, spec.clone()).await;
        let mut input = TurnInput::text("earlier");
        let mut old = crate::agent::attachments::pictures().remove(0);
        old.name = "old.png".into();
        old.path = Some(original.clone());
        input.attachments = vec![old; 20];
        first.send_turn(&session, input.clone()).await.unwrap();
        finished_turn(&mut events).await;
        let handle = first.hibernate(&mut session).await.unwrap();
        let store = JournalStore::new(root);
        let path = store.path_for(&handle.native_id).unwrap();
        let before = fs::read(&path).unwrap();
        let blob = root.join("images").join(crate::sha256_hex(b"AQ=="));
        assert_eq!(fs::read(&blob).unwrap(), b"AQ==");

        let second = adapter();
        let mut resumed = second.resume(handle.clone(), spec).await.unwrap();
        let mut current = TurnInput::text("current");
        current.attachments = crate::agent::attachments::pictures();
        second.send_turn(&resumed, current).await.unwrap();
        finished_turn(resumed.events_mut().unwrap()).await;
        let requests = transport.captured();
        assert_eq!(requests.len(), 3);
        for request in &requests[1..] {
            let messages = &request.body["messages"];
            let earlier = messages[0]["content"].as_array().unwrap();
            assert_eq!(earlier[0]["text"], "earlier");
            assert_eq!(earlier.len(), 21);
            assert!(
                earlier[1..13]
                    .iter()
                    .all(|b| b["text"].as_str().unwrap().contains("old.png"))
            );
            assert!(earlier[13..].iter().all(|b| b["source"]["data"] == "AQ=="));
            assert_eq!(messages[2]["content"][1]["source"]["data"], "AQ==");
            assert_eq!(messages[2]["content"][2]["source"]["data"], "Ag==");
        }
        assert!(fs::read(path).unwrap().starts_with(&before));
        assert_eq!(fs::read(blob).unwrap(), b"AQ==");
        assert_eq!(fs::read(original).unwrap(), [1]);
        assert_eq!(
            store.load(&handle.native_id).unwrap().messages[0].attachments,
            input.attachments
        );
        assert_eq!(
            second.session_history("photos").unwrap()[0].attachments,
            input.attachments
        );
    }

    #[tokio::test]
    async fn forwards_supported_image_attachments_and_rejects_unsupported_mime_types() {
        let img = TurnAttachment {
            client_message_id: None,
            name: "shot.png".to_owned(),
            mime_type: "image/png".to_owned(),
            path: None,
            data_base64: Some("iVBORw0KGgo=".to_owned()),
        };
        let msg = ConversationMessage::user_with_attachments("describe this", vec![img.clone()]);
        let spec = SessionSpec::new("att-spec", "/repo");

        let ant_req = build_http_request(
            DirectApiProvider::Anthropic,
            &spec,
            std::slice::from_ref(&msg),
            &[],
            Some("sk-ant"),
            None,
        )
        .unwrap();
        let ant_blocks = ant_req.body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(ant_blocks[0]["type"], "text");
        assert_eq!(ant_blocks[1]["type"], "image");
        assert_eq!(ant_blocks[1]["source"]["media_type"], "image/png");

        let oa_req = build_http_request(
            DirectApiProvider::OpenAi,
            &spec,
            std::slice::from_ref(&msg),
            &[],
            Some("sk-oa"),
            None,
        )
        .unwrap();
        let oa_blocks = oa_req.body["input"][0]["content"].as_array().unwrap();
        assert_eq!(oa_blocks[1]["type"], "input_image");
        assert_eq!(
            oa_blocks[1]["image_url"],
            "data:image/png;base64,iVBORw0KGgo="
        );

        for provider in [
            DirectApiProvider::Anthropic,
            DirectApiProvider::OpenAi,
            DirectApiProvider::Google,
            DirectApiProvider::OpenRouter,
            DirectApiProvider::OpenAiCompatible,
        ] {
            let message = ConversationMessage::user_with_attachments(
                "",
                crate::agent::attachments::pictures(),
            );
            let req =
                build_http_request(provider, &spec, &[message], &[], Some("test"), None).unwrap();
            let content = req
                .body
                .pointer("/messages/0/content")
                .or_else(|| req.body.pointer("/input/0/content"))
                .unwrap()
                .as_array()
                .unwrap();
            assert_eq!(content.len(), 2);
            for (block, data) in content.iter().zip(["AQ==", "Ag=="]) {
                match provider {
                    DirectApiProvider::Anthropic => assert_eq!(block["source"]["data"], data),
                    DirectApiProvider::OpenAi => {
                        assert_eq!(block["image_url"], format!("data:image/png;base64,{data}"))
                    }
                    _ => assert_eq!(
                        block["image_url"]["url"],
                        format!("data:image/png;base64,{data}")
                    ),
                }
            }
        }
        // Unsupported attachment MIME type must fail explicitly with UnsupportedCapability.
        let ws = tempfile::tempdir().unwrap();
        let adapter =
            DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                .with_api_key("sk-ant-att");
        let session = adapter
            .start(SessionSpec::new("att-reject", ws.path()))
            .await
            .unwrap();
        let mut bad_input = TurnInput::text("parse pdf");
        bad_input.attachments.push(TurnAttachment {
            client_message_id: None,
            name: "doc.pdf".to_owned(),
            mime_type: "application/pdf".to_owned(),
            path: None,
            data_base64: Some("JVBERi0xLjQ=".to_owned()),
        });
        let err = adapter
            .send_turn(&session, bad_input)
            .await
            .expect_err("unsupported PDF attachment must fail explicitly");
        assert!(matches!(err, AgentError::UnsupportedCapability { .. }));
    }

    #[test]
    fn new_journal_uuid_fails_closed_when_csprng_errors() {
        let err = new_journal_uuid_v4_with(|_| Err(std::io::Error::other("csprng unavailable")))
            .expect_err("CSPRNG failure must return Err rather than falling back to timestamp");
        assert!(
            matches!(err, AgentError::Transport { ref message } if message.contains("csprng unavailable")),
            "unexpected error: {err:?}"
        );
    }

    #[tokio::test]
    async fn malformed_base64_text_attachment_returns_invalid_spec_error() {
        let ws = tempfile::tempdir().unwrap();
        let adapter =
            DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                .with_api_key("sk-ant-bad-b64");
        let session = adapter
            .start(SessionSpec::new("att-bad-b64", ws.path()))
            .await
            .unwrap();

        let mut bad_input = TurnInput::text("read attached notes");
        bad_input.attachments.push(TurnAttachment {
            client_message_id: None,
            name: "notes.txt".to_owned(),
            mime_type: "text/plain".to_owned(),
            path: None,
            data_base64: Some("!!!not-valid-base64!!!".to_owned()),
        });
        let err = adapter
            .send_turn(&session, bad_input)
            .await
            .expect_err("malformed base64 text attachment must return InvalidSpec");
        assert!(
            matches!(err, AgentError::InvalidSpec { ref message } if message.contains("notes.txt")),
            "expected AgentError::InvalidSpec naming attachment, got: {err:?}"
        );
    }

    #[tokio::test]
    async fn codex_r9_stopping_old_session_preserves_same_tab_replacement_session() {
        let ws = tempfile::tempdir().unwrap();
        let adapter =
            DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                .with_api_key("sk-ant-r9-p1-1");
        let mut session_a = adapter
            .start(SessionSpec::new("shared-tab-id", ws.path()))
            .await
            .unwrap();
        let mut session_b = adapter
            .start(SessionSpec::new("shared-tab-id", ws.path()))
            .await
            .unwrap();
        assert_ne!(
            session_a.instance_id(),
            session_b.instance_id(),
            "same-tab replacement session must receive a unique instance_id"
        );

        // Stopping old session A must clean up ONLY A and NEVER remove replacement session B!
        adapter.stop(&mut session_a).await.unwrap();
        assert!(
            lookup_session(&adapter.sessions, &session_a).is_err(),
            "old session A should be removed after stop"
        );
        assert!(
            lookup_session(&adapter.sessions, &session_b).is_ok(),
            "replacement session B on same tab_id must stay live after stopping A"
        );

        adapter.stop(&mut session_b).await.unwrap();
        assert!(lookup_session(&adapter.sessions, &session_b).is_err());
    }

    /// A tool that runs until the turn is stopped.
    struct HangingTool;

    impl ToolExecutor for HangingTool {
        fn list_tools(&self) -> Vec<ToolSchema> {
            MockEchoTool.list_tools()
        }

        fn execute(
            &self,
            _invocation: ToolInvocation,
        ) -> BoxFuture<'_, Result<ToolExecutionResult, AgentError>> {
            Box::pin(std::future::pending())
        }
    }

    /// One Anthropic round that asks for `read_file` as call `call_id`.
    fn tool_use_round(call_id: &str) -> String {
        format!(
            concat!(
                "event: message_start\n",
                "data: {{\"type\":\"message_start\",\"message\":{{\"id\":\"m_{id}\",\"model\":\"claude-sonnet-4-6\",\"usage\":{{\"input_tokens\":5}}}}}}\n\n",
                "event: content_block_start\n",
                "data: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"tool_use\",\"id\":\"{id}\",\"name\":\"read_file\"}}}}\n\n",
                "event: content_block_delta\n",
                "data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"input_json_delta\",\"partial_json\":\"{{\\\"path\\\":\\\"note.txt\\\"}}\"}}}}\n\n",
                "event: message_delta\n",
                "data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"tool_use\"}},\"usage\":{{\"output_tokens\":3}}}}\n\n",
                "event: message_stop\n",
                "data: {{\"type\":\"message_stop\"}}\n\n",
            ),
            id = call_id
        )
    }

    fn text_round(text: &str) -> String {
        format!(
            concat!(
                "event: message_start\n",
                "data: {{\"type\":\"message_start\",\"message\":{{\"id\":\"m_t\",\"model\":\"claude-sonnet-4-6\",\"usage\":{{\"input_tokens\":9}}}}}}\n\n",
                "event: content_block_delta\n",
                "data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":\"{text}\"}}}}\n\n",
                "event: message_delta\n",
                "data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"end_turn\"}},\"usage\":{{\"output_tokens\":2}}}}\n\n",
                "event: message_stop\n",
                "data: {{\"type\":\"message_stop\"}}\n\n",
            ),
            text = text
        )
    }

    /// The `tool_use` ids of an Anthropic request body and the `tool_result` ids answering them, in order.
    fn tool_pairs(body: &Value) -> (Vec<String>, Vec<String>) {
        let blocks: Vec<&Value> = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|m| m["content"].as_array().into_iter().flatten())
            .collect();
        let uses = blocks
            .iter()
            .filter(|b| b["type"] == "tool_use")
            .map(|b| b["id"].as_str().unwrap().to_owned())
            .collect();
        let results = blocks
            .iter()
            .filter(|b| b["type"] == "tool_result")
            .map(|b| b["tool_use_id"].as_str().unwrap().to_owned())
            .collect();
        (uses, results)
    }

    async fn wait_for_running_tool(events: &mut crate::agent::adapter::AgentEventStream) {
        while !matches!(
            events.recv().await.unwrap(),
            AgentEvent::ToolCallStarted {
                arguments: Some(_),
                ..
            }
        ) {}
    }

    #[tokio::test]
    async fn journal_boundary_preserves_visible_sse_on_abort() {
        assert_partial_saved(false).await;
    }

    #[tokio::test]
    async fn journal_boundary_preserves_visible_sse_on_body_error() {
        assert_partial_saved(true).await;
    }

    async fn assert_partial_saved(fail: bool) {
        let dir = tempfile::tempdir().unwrap();
        let adapter =
            DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                .with_api_key("test")
                .with_journal_dir(dir.path())
                .with_transport(Arc::new(test_support::PartialStream { fail }));
        let (session, mut events) =
            start_session(&adapter, SessionSpec::new("partial", dir.path())).await;
        send_text(&adapter, &session, "first").await;
        let mut usage = TokenUsage::default();
        let mut visible = String::new();
        loop {
            match events.recv().await.unwrap() {
                AgentEvent::TextDelta { text, .. } => {
                    visible.push_str(&text);
                    if !fail {
                        adapter.interrupt(&session).await.unwrap();
                    }
                }
                AgentEvent::Usage { usage: reading } => accumulate_usage(&mut usage, &reading),
                AgentEvent::TurnFinished { .. } => break,
                _ => {}
            }
        }
        assert_eq!(visible, "visible");
        let store = adapter.journal_store().unwrap();
        let snap = store
            .load(&session.resume_handle().unwrap().native_id)
            .unwrap();
        assert_eq!(snap.messages.len(), 2);
        assert_eq!(snap.messages[1].content, visible);
        assert!(!usage.is_empty());
        assert_eq!(snap.total_usage, usage);
        assert_eq!(
            snap.last_turn_outcome,
            Some(if fail {
                TurnCheckpointOutcome::Error
            } else {
                TurnCheckpointOutcome::Aborted
            })
        );
        assert!(snap.open_turn.is_none());
    }

    #[tokio::test]
    async fn journal_boundary_retries_failed_finish_before_accepting_another_input() {
        let dir = tempfile::tempdir().unwrap();
        let adapter =
            DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                .with_api_key("test")
                .with_journal_dir(dir.path())
                .with_transport(Arc::new(test_support::PartialStream { fail: false }));
        let (mut session, mut events) =
            start_session(&adapter, SessionSpec::new("retry", dir.path())).await;
        let store = adapter.journal_store().unwrap();
        let id = &session.resume_handle().unwrap().native_id;
        let path = store.path_for(id).unwrap();
        send_text(&adapter, &session, "first").await;
        while !matches!(events.recv().await.unwrap(), AgentEvent::TextDelta { .. }) {}
        // A directory in place of the file fails writes even for privileged test users.
        let backup = path.with_extension("backup");
        fs::rename(&path, &backup).unwrap();
        fs::create_dir(&path).unwrap();
        adapter.interrupt(&session).await.unwrap();
        let seen = until_finished(&mut events).await;
        assert!(seen.iter().any(|ev| matches!(ev, AgentEvent::Error { .. })));
        assert!(
            adapter
                .send_turn(&session, TurnInput::text("blocked"))
                .await
                .is_err()
        );
        fs::remove_dir(&path).unwrap();
        fs::rename(&backup, &path).unwrap();
        send_text(&adapter, &session, "second").await;
        let snap = store.load(id).unwrap();
        assert_eq!(snap.last_turn_outcome, Some(TurnCheckpointOutcome::Aborted));
        assert_eq!(
            snap.messages
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>(),
            ["first", "visible", "second"]
        );
        assert_eq!(snap.open_turn.unwrap().message_index, 2);
        let raw = fs::read_to_string(path).unwrap();
        for (i, line) in raw.lines().enumerate().skip(1) {
            assert_eq!(serde_json::from_str::<Value>(line).unwrap()["seq"], i);
        }
        adapter.stop(&mut session).await.unwrap();
    }

    #[tokio::test]
    async fn shutdown_waits_for_the_interrupted_tool_and_terminal_record() {
        for hibernate in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let adapter =
                DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(HangingTool))
                    .with_api_key("test")
                    .with_journal_dir(dir.path())
                    .with_transport(Arc::new(ScriptedSseTransport::new(vec![tool_use_round(
                        "slow",
                    )])));
            let (mut session, mut events) =
                start_session(&adapter, SessionSpec::new("shutdown", dir.path())).await;
            let id = session.resume_handle().unwrap().native_id.clone();
            send_text(&adapter, &session, "read").await;
            wait_for_running_tool(&mut events).await;

            let state = if hibernate {
                let handle = adapter.hibernate(&mut session).await.unwrap();
                assert_eq!(handle.checkpoint_cursor.as_deref(), Some("3"));
                SessionLifecycleState::Hibernated
            } else {
                adapter.stop(&mut session).await.unwrap();
                SessionLifecycleState::Stopped
            };
            // A replacement can reopen this journal immediately. Do not wait for another event.
            let snapshot = adapter.journal_store().unwrap().load(&id).unwrap();
            assert_eq!(
                snapshot.last_turn_outcome,
                Some(TurnCheckpointOutcome::Aborted)
            );
            assert!(snapshot.open_turn.is_none());
            assert_eq!(snapshot.messages.len(), 3);
            assert_eq!(snapshot.messages[2].content, CANCELLED_TOOL_RESULT);
            assert!(matches!(
                events.try_recv(),
                Ok(AgentEvent::TurnFinished {
                    reason: TurnFinishReason::Interrupted,
                    ..
                })
            ));
            assert!(
                matches!(events.try_recv(), Ok(AgentEvent::SessionStateChanged {
                state: actual, ..
            }) if actual == state)
            );
        }
    }

    #[tokio::test]
    async fn replacement_cannot_accept_input_before_the_previous_turn_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            tool_use_round("slow"),
            text_round("answer"),
        ]));
        let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(HangingTool))
            .with_api_key("test")
            .with_journal_dir(dir.path())
            .with_transport(transport);
        let (mut session, mut events) =
            start_session(&adapter, SessionSpec::new("replace", dir.path())).await;
        send_text(&adapter, &session, "first").await;
        wait_for_running_tool(&mut events).await;
        send_text(&adapter, &session, "second").await;
        until_finished(&mut events).await;
        until_finished(&mut events).await;
        let handle = adapter.hibernate(&mut session).await.unwrap();
        let snapshot = adapter
            .journal_store()
            .unwrap()
            .load(&handle.native_id)
            .unwrap();
        assert_eq!(snapshot.messages[2].content, CANCELLED_TOOL_RESULT);
        assert_eq!(snapshot.messages[3].content, "second");
        assert_eq!(snapshot.messages[4].content, "answer");
        assert_eq!(
            snapshot.last_turn_outcome,
            Some(TurnCheckpointOutcome::Completed)
        );
    }

    #[tokio::test]
    async fn full_event_queue_cannot_block_stop_or_displace_the_terminal_events() {
        struct Flood(tokio::sync::Notify);
        impl SseTransport for Flood {
            fn stream_round<'a>(
                &'a self,
                _: DirectApiProvider,
                _: &'a DirectApiHttpRequest,
                _: u32,
                tx: &'a mpsc::Sender<AgentEvent>,
            ) -> BoxFuture<'a, Result<RoundOutcome, AgentError>> {
                Box::pin(async move {
                    for _ in 0..EVENT_CHANNEL_CAPACITY + 10 {
                        tx.send(AgentEvent::TextDelta {
                            text: "x".into(),
                            block_index: None,
                        })
                        .await
                        .unwrap();
                    }
                    self.0.notify_one();
                    std::future::pending().await
                })
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let flood = Arc::new(Flood(tokio::sync::Notify::new()));
        let adapter =
            DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                .with_api_key("test")
                .with_journal_dir(dir.path())
                .with_transport(flood.clone());
        let (mut session, mut events) =
            start_session(&adapter, SessionSpec::new("full", dir.path())).await;
        let journal = session.resume_handle().unwrap().native_id.clone();
        send_text(&adapter, &session, "start").await;
        flood.0.notified().await;
        adapter.interrupt(&session).await.unwrap();
        let replacement = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            adapter.send_turn(&session, TurnInput::text("next")),
        )
        .await
        .expect("a replacement must not wait for the previous terminal event to drain");
        assert!(matches!(
            replacement,
            Err(AgentError::SessionNotReady { .. })
        ));
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            adapter.stop(&mut session),
        )
        .await
        .expect("shutdown cannot wait for the event consumer")
        .unwrap();
        let mut tail = Vec::new();
        let mut delivered = String::new();
        while let Ok(event) = events.try_recv() {
            if let AgentEvent::TextDelta { text, .. } = event {
                delivered.push_str(&text);
            } else {
                tail.push(event);
            }
        }
        let saved = adapter.journal_store().unwrap().load(&journal).unwrap();
        assert!(!delivered.is_empty());
        assert_eq!(saved.messages[1].content.len(), delivered.len());
        assert_eq!(saved.messages[1].content, delivered);
        assert!(
            matches!(
                tail.as_slice(),
                [
                    AgentEvent::SessionStateChanged {
                        state: SessionLifecycleState::Ready,
                        ..
                    },
                    AgentEvent::TurnFinished {
                        reason: TurnFinishReason::Interrupted,
                        ..
                    },
                    AgentEvent::SessionStateChanged {
                        state: SessionLifecycleState::Stopped,
                        ..
                    },
                ]
            ),
            "{tail:?}"
        );
    }

    #[tokio::test]
    async fn dropped_admission_joins_the_input_write_without_starting_http() {
        let dir = tempfile::tempdir().unwrap();
        let transport = Arc::new(ScriptedSseTransport::new(vec![text_round("unexpected")]));
        let adapter =
            DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                .with_api_key("test")
                .with_journal_dir(dir.path())
                .with_transport(transport.clone());
        let mut session = adapter
            .start(SessionSpec::new("drop", dir.path()))
            .await
            .unwrap();
        let id = session.resume_handle().unwrap().native_id.clone();
        {
            let runtime = lookup_session(&adapter.sessions, &session).unwrap();
            let _blocked = runtime.writer.relock();
            let mut sending = adapter.send_turn(&session, TurnInput::text("first"));
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(sending.as_mut().poll(&mut cx).is_pending());
        }
        adapter.stop(&mut session).await.unwrap();
        let snapshot = adapter.journal_store().unwrap().load(&id).unwrap();
        assert_eq!(snapshot.messages.len(), 1);
        assert!(snapshot.open_turn.is_none());
        assert_eq!(
            snapshot.last_turn_outcome,
            Some(TurnCheckpointOutcome::Aborted)
        );
        assert!(transport.captured().is_empty());
    }

    #[tokio::test]
    async fn failed_request_build_closes_the_accepted_turn_before_stop() {
        let dir = tempfile::tempdir().unwrap();
        let adapter =
            DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                .with_journal_dir(dir.path());
        let mut session = adapter
            .start(SessionSpec::new("error", dir.path()))
            .await
            .unwrap();
        let id = session.resume_handle().unwrap().native_id.clone();
        assert!(matches!(
            adapter.send_turn(&session, TurnInput::text("first")).await,
            Err(AgentError::NotInstalled { .. })
        ));
        adapter.stop(&mut session).await.unwrap();
        let snapshot = adapter.journal_store().unwrap().load(&id).unwrap();
        assert_eq!(
            snapshot.last_turn_outcome,
            Some(TurnCheckpointOutcome::Error)
        );
        assert!(snapshot.open_turn.is_none());
    }

    async fn until_finished(rx: &mut crate::agent::adapter::AgentEventStream) -> Vec<AgentEvent> {
        let mut seen = Vec::new();
        loop {
            let ev = tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv())
                .await
                .expect("the turn ends")
                .expect("events");
            let done = matches!(ev, AgentEvent::TurnFinished { .. });
            seen.push(ev);
            if done {
                return seen;
            }
        }
    }

    #[tokio::test]
    async fn steers_after_the_last_request_get_one_more_reply_in_the_same_turn() {
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            text_round("First reply"),
            text_round("Steered reply"),
        ]));
        let adapter =
            DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(NoopToolExecutor))
                .with_api_key("test")
                .with_transport(transport.clone());
        let mut spec = SessionSpec::new("tab-stream-steer", "/repo");
        spec.api_config = Some(DirectApiConfig {
            provider: DirectApiProvider::Anthropic,
            base_url: None,
            api_key_env: None,
            max_output_tokens: None,
            max_tool_rounds: Some(1),
        });
        let (session, mut events) = start_session(&adapter, spec).await;
        let mut input = TurnInput::text("start");
        input.turn_gen = Some(9);
        adapter.send_turn(&session, input).await.unwrap();

        // send_turn has already built the request. No yield on this single-thread runtime
        // until both messages have reached steer, so neither can be in its snapshot.
        let mut first = TurnInput::text("consider this");
        first.turn_gen = Some(9);
        first.attachments = crate::agent::attachments::pictures();
        adapter.steer(&session, first).await.unwrap();
        let mut second = TurnInput::text("and this");
        second.turn_gen = Some(9);
        adapter.steer(&session, second.clone()).await.unwrap();

        let seen = until_finished(&mut events).await;
        assert!(matches!(
            seen.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed,
                ..
            })
        ));
        assert_eq!(
            seen.iter()
                .filter(|ev| matches!(ev, AgentEvent::TurnStarted { .. }))
                .count(),
            1
        );
        assert!(
            seen.iter().any(
                |ev| matches!(ev, AgentEvent::TextDelta { text, .. } if text == "Steered reply")
            )
        );
        let requests = transport.captured();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].body["messages"].as_array().unwrap().len(), 1);
        let wire = requests[1].body["messages"].as_array().unwrap();
        assert_eq!(wire.len(), 4);
        assert_eq!(wire[1]["content"], "First reply");
        assert_eq!(wire[2]["content"][0]["text"], "consider this");
        assert_eq!(wire[2]["content"][1]["source"]["data"], "AQ==");
        assert_eq!(wire[2]["content"][2]["source"]["data"], "Ag==");
        assert_eq!(wire[3]["content"][0]["text"], "and this");

        // The lane may still believe the completed turn is running. It must start a fresh
        // turn for this message, with no stray history entry from the failed steer.
        assert!(matches!(
            adapter.steer(&session, second).await,
            Err(AgentError::UnsupportedCapability { .. })
        ));
        assert_eq!(
            adapter.session_history("tab-stream-steer").unwrap().len(),
            5
        );
    }

    #[tokio::test]
    async fn a_steer_interrupts_a_hanging_stream_and_keeps_the_partial_text() {
        struct Stalled(ScriptedSseTransport);
        impl SseTransport for Stalled {
            fn stream_round<'a>(
                &'a self,
                provider: DirectApiProvider,
                request: &'a DirectApiHttpRequest,
                round: u32,
                tx: &'a mpsc::Sender<AgentEvent>,
            ) -> BoxFuture<'a, Result<RoundOutcome, AgentError>> {
                Box::pin(async move {
                    let outcome = self.0.stream_round(provider, request, round, tx).await?;
                    if round == 0 {
                        tx.send(AgentEvent::ToolCallStarted {
                            call_id: "partial".into(),
                            name: "read_file".into(),
                            arguments: None,
                        })
                        .await
                        .unwrap();
                        return std::future::pending().await;
                    }
                    Ok(outcome)
                })
            }
        }
        let transport = Arc::new(Stalled(ScriptedSseTransport::new(vec![
            text_round("So far"),
            text_round("Redirected"),
        ])));
        let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(HangingTool))
            .with_api_key("test")
            .with_transport(transport.clone());
        let (session, mut events) =
            start_session(&adapter, SessionSpec::new("tab-stalled", "/repo")).await;
        send_text(&adapter, &session, "start").await;
        loop {
            let ev = tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
                .await
                .unwrap()
                .unwrap();
            if matches!(ev, AgentEvent::ToolCallStarted { .. }) {
                break;
            }
        }
        adapter
            .steer(&session, TurnInput::text("redirect"))
            .await
            .unwrap();
        let seen = until_finished(&mut events).await;
        assert!(
            matches!(seen.first(), Some(AgentEvent::ToolCallFinished { call_id, is_error: true, .. }) if call_id == "partial")
        );
        assert!(
            seen.iter()
                .any(|ev| matches!(ev, AgentEvent::TextDelta { text, .. } if text == "Redirected"))
        );
        assert!(
            !seen
                .iter()
                .any(|ev| matches!(ev, AgentEvent::TurnStarted { .. }))
        );
        let requests = transport.0.captured();
        assert_eq!(requests.len(), 2);
        let wire = requests[1].body["messages"].as_array().unwrap();
        assert_eq!(wire.len(), 3);
        assert_eq!(wire[0]["content"][0]["text"], "start");
        assert_eq!(wire[1]["content"], "So far");
        assert_eq!(wire[2]["content"][0]["text"], "redirect");
    }

    #[tokio::test]
    async fn a_steer_interrupts_a_hanging_tool_and_skips_the_rest_of_the_batch() {
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            scripted_round(&[
                ("tu_live", "read_file", "{}"),
                ("tu_next", "write_file", "{}"),
            ]),
            text_round("Done"),
        ]));
        let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(HangingTool))
            .with_api_key("test")
            .with_transport(transport.clone());
        let (session, mut events) =
            start_session(&adapter, SessionSpec::new("tab-tool-steer", "/repo")).await;
        let mut input = TurnInput::text("read");
        input.turn_gen = Some(5);
        input.effort = Some("low".into());
        input.auto_levels = ["low", "medium", "high"].map(String::from).into();
        adapter.send_turn(&session, input).await.unwrap();
        loop {
            let ev = tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
                .await
                .unwrap()
                .unwrap();
            if matches!(
                ev,
                AgentEvent::ToolCallStarted {
                    arguments: Some(_),
                    ..
                }
            ) {
                break;
            }
        }
        let mut steer = TurnInput::text("also check");
        steer.turn_gen = Some(4);
        steer.effort = Some("medium".into());
        steer.auto_levels = ["low", "medium", "high"].map(String::from).into();
        assert!(matches!(
            adapter.steer(&session, steer.clone()).await,
            Err(AgentError::UnsupportedCapability { .. })
        ));
        steer.turn_gen = Some(5);
        adapter.steer(&session, steer).await.unwrap();
        let seen = until_finished(&mut events).await;
        assert!(!seen.iter().any(|ev| matches!(
            ev,
            AgentEvent::ApprovalRequested { .. }
                | AgentEvent::ToolCallStarted {
                    arguments: Some(_),
                    ..
                }
        )));
        assert!(
            seen.iter()
                .any(|ev| matches!(ev, AgentEvent::TextDelta { text, .. } if text == "Done"))
        );
        let requests = transport.captured();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].body["output_config"]["effort"], "low");
        assert_eq!(requests[1].body["output_config"]["effort"], "medium");
        assert!(seen.iter().any(|event| matches!(
            event, AgentEvent::EffortChanged { level } if level == "medium"
        )));
        let wire = requests[1].body["messages"].as_array().unwrap();
        assert_eq!(wire.len(), 4);
        for (index, id) in ["tu_live", "tu_next"].into_iter().enumerate() {
            assert!(seen.iter().any(|ev| matches!(ev, AgentEvent::ToolCallFinished { call_id, is_error: true, .. } if call_id == id)));
            let result = &wire[2]["content"][index];
            assert_eq!(result["tool_use_id"], id);
            assert_eq!(result["content"], STEERED_TOOL_RESULT);
            assert_eq!(result["is_error"], true);
        }
        assert_eq!(wire[3]["content"][0]["text"], "also check");
    }

    /// B2: a stop while a tool runs answers the call (cancelled) in the history and the journal, so the next message's
    /// request pairs every `tool_use` with its `tool_result`, and a reopened tab shows the call answered.
    #[tokio::test]
    async fn a_stop_mid_tool_answers_the_call_and_the_next_request_pairs_every_tool_use() {
        let ws = tempfile::tempdir().unwrap();
        let journal_dir = tempfile::tempdir().unwrap();
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            tool_use_round("tu_stop"),
            text_round("Fine."),
        ]));
        let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(HangingTool))
            .with_api_key("sk-ant-stop-test")
            .with_journal_dir(journal_dir.path())
            .with_transport(Arc::clone(&transport) as Arc<dyn SseTransport>);
        let (mut session, mut events) =
            start_session(&adapter, SessionSpec::new("tab-stop", ws.path())).await;
        send_text(&adapter, &session, "read it").await;
        loop {
            let ev = tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
                .await
                .unwrap()
                .unwrap();
            if matches!(&ev, AgentEvent::ToolCallStarted { call_id, arguments: Some(_), .. } if call_id == "tu_stop")
            {
                break;
            }
        }
        adapter.interrupt(&session).await.unwrap();
        let stopped = until_finished(&mut events).await;
        assert!(matches!(
            stopped.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnFinishReason::Interrupted,
                ..
            })
        ));

        send_text(&adapter, &session, "next").await;
        until_finished(&mut events).await;
        let requests = transport.captured();
        assert_eq!(requests.len(), 2);
        let (uses, results) = tool_pairs(&requests[1].body);
        assert_eq!(uses, vec!["tu_stop".to_owned()]);
        assert_eq!(results, uses, "every tool_use has its tool_result");

        let handle = adapter.hibernate(&mut session).await.unwrap();
        let reopened = DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(HangingTool))
            .with_api_key("sk-ant-stop-test")
            .with_journal_dir(journal_dir.path())
            .with_transport(
                Arc::new(ScriptedSseTransport::new(Vec::new())) as Arc<dyn SseTransport>
            );
        let resumed = reopened
            .resume(handle, SessionSpec::new("tab-stop", ws.path()))
            .await
            .unwrap();
        let shown = reopened.session_messages(&resumed).await;
        let results: Vec<&Value> = shown.iter().filter(|m| m["role"] == "toolResult").collect();
        assert_eq!(results.len(), 1, "{shown:?}");
        assert_eq!(results[0]["toolCallId"], "tu_stop");
        assert_eq!(results[0]["content"][0]["text"], CANCELLED_TOOL_RESULT);
        assert_eq!(results[0]["isError"], true);
    }

    /// B2: a message steered in while a tool runs, then a stop, leaves `tool_use -> steer -> cancelled result` in the
    /// history; the next request still sends the call's result right after the call, before the steered message.
    #[tokio::test]
    async fn a_steer_mid_tool_then_a_stop_keeps_the_result_right_after_its_call() {
        let ws = tempfile::tempdir().unwrap();
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            tool_use_round("tu_steer"),
            text_round("Fine."),
        ]));
        let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(HangingTool))
            .with_api_key("sk-ant-steer-test")
            .with_transport(Arc::clone(&transport) as Arc<dyn SseTransport>);
        let (session, mut events) =
            start_session(&adapter, SessionSpec::new("tab-steer", ws.path())).await;
        send_text(&adapter, &session, "read it").await;
        loop {
            let ev = tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
                .await
                .unwrap()
                .unwrap();
            if matches!(&ev, AgentEvent::ToolCallStarted { call_id, arguments: Some(_), .. } if call_id == "tu_steer")
            {
                break;
            }
        }
        adapter
            .steer(&session, TurnInput::text("also check the tests"))
            .await
            .unwrap();
        adapter.interrupt(&session).await.unwrap();
        until_finished(&mut events).await;
        send_text(&adapter, &session, "next").await;
        until_finished(&mut events).await;

        let requests = transport.captured();
        assert_eq!(requests.len(), 2);
        let wire = requests[1].body["messages"].as_array().unwrap();
        let call_at = wire
            .iter()
            .position(|m| m.to_string().contains("\"tool_use\""))
            .expect("the call is sent");
        let answer = &wire[call_at + 1];
        assert_eq!(answer["role"], "user");
        assert_eq!(answer["content"][0]["type"], "tool_result", "{wire:?}");
        assert_eq!(answer["content"][0]["tool_use_id"], "tu_steer");
        assert_eq!(answer["content"][0]["content"], CANCELLED_TOOL_RESULT);
        let rest: Vec<String> = wire[call_at + 2..].iter().map(Value::to_string).collect();
        assert_eq!(rest.len(), 2, "{wire:?}");
        assert!(rest[0].contains("also check the tests"), "{rest:?}");
        assert!(rest[1].contains("next"), "{rest:?}");
        assert!(
            !rest.iter().any(|m| m.contains("tool_result")),
            "the result is never sent again after the steer: {rest:?}"
        );
    }

    /// B2: a turn that reaches its tool-round limit answers the calls it never ran, so the next request is valid.
    #[tokio::test]
    async fn the_tool_round_cap_answers_the_calls_it_never_ran() {
        let ws = tempfile::tempdir().unwrap();
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            tool_use_round("tu_cap"),
            text_round("Fine."),
        ]));
        let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(MockEchoTool))
            .with_api_key("sk-ant-cap-test")
            .with_transport(Arc::clone(&transport) as Arc<dyn SseTransport>);
        let mut spec = SessionSpec::new("tab-cap", ws.path());
        spec.api_config = Some(DirectApiConfig {
            provider: DirectApiProvider::Anthropic,
            base_url: None,
            api_key_env: None,
            max_output_tokens: None,
            max_tool_rounds: Some(1),
        });
        let (session, mut events) = start_session(&adapter, spec).await;
        send_text(&adapter, &session, "loop").await;
        let capped = until_finished(&mut events).await;
        assert!(
            capped.iter().any(
                |ev| matches!(ev, AgentEvent::Error { code, .. } if code == "max_tool_rounds")
            )
        );
        assert!(
            !capped
                .iter()
                .any(|ev| matches!(ev, AgentEvent::ToolCallFinished { .. })),
            "the capped call never ran"
        );
        send_text(&adapter, &session, "go on").await;
        until_finished(&mut events).await;
        let requests = transport.captured();
        let (uses, results) = tool_pairs(&requests[1].body);
        assert_eq!(uses, vec!["tu_cap".to_owned()]);
        assert_eq!(results, uses);
        let answer = requests[1].body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|m| m["content"].as_array().into_iter().flatten())
            .find(|b| b["type"] == "tool_result")
            .unwrap()
            .to_string();
        assert!(answer.contains("No result"), "{answer}");
    }

    /// B2: a conversation an older Momo left with a `tool_use` and no result (a stop mid-tool, the turn closed) never
    /// sends it unpaired: the request answers it right after its assistant message.
    #[test]
    fn a_request_never_sends_a_tool_use_without_its_result() {
        let spec = SessionSpec::new("tab-old", "/repo");
        let messages = vec![
            ConversationMessage::user_with_attachments("read".to_owned(), Vec::new()),
            ConversationMessage::assistant_with_tools(
                String::new(),
                vec![
                    RecordedToolCall {
                        call_id: "tu_a".to_owned(),
                        name: "read_file".to_owned(),
                        arguments: json!({"path": "a"}),
                    },
                    RecordedToolCall {
                        call_id: "tu_b".to_owned(),
                        name: "read_file".to_owned(),
                        arguments: json!({"path": "b"}),
                    },
                ],
            ),
            ConversationMessage::tool_result("tu_a", "read_file", "a", false),
            ConversationMessage::user_with_attachments("next".to_owned(), Vec::new()),
        ];
        let request = build_http_request(
            DirectApiProvider::Anthropic,
            &spec,
            &messages,
            &MockEchoTool.list_tools(),
            Some("sk-ant-pair-test"),
            None,
        )
        .unwrap();
        let (uses, results) = tool_pairs(&request.body);
        assert_eq!(uses, vec!["tu_a".to_owned(), "tu_b".to_owned()]);
        assert_eq!(results, uses);
        let wire = request.body["messages"].as_array().unwrap();
        let last = wire.last().unwrap();
        assert!(
            last.to_string().contains("next"),
            "the next message stays after the answers: {wire:?}"
        );
        assert!(paired_tool_history(&messages[..3]).is_some());
        assert!(paired_tool_history(&messages[..1]).is_none());

        // A result present but after another message is not adjacent: it moves up to its call.
        let steered = vec![
            messages[0].clone(),
            ConversationMessage::assistant_with_tools(
                String::new(),
                vec![RecordedToolCall {
                    call_id: "tu_c".to_owned(),
                    name: "read_file".to_owned(),
                    arguments: json!({"path": "c"}),
                }],
            ),
            ConversationMessage::user_with_attachments("steer".to_owned(), Vec::new()),
            ConversationMessage::tool_result("tu_c", "read_file", "c", false),
        ];
        let fixed = paired_tool_history(&steered).expect("a result after the steer is repaired");
        let roles: Vec<ConversationRole> = fixed.iter().map(|m| m.role).collect();
        assert_eq!(
            roles,
            vec![
                ConversationRole::User,
                ConversationRole::Assistant,
                ConversationRole::Tool,
                ConversationRole::User,
            ]
        );
        assert_eq!(fixed[2].content, "c");
        assert_eq!(fixed[3].content, "steer");
        assert!(paired_tool_history(&fixed).is_none());
    }

    /// B8: a provider's 429 says how long to wait (`retry-after-ms`, or `Retry-After` seconds): the error carries it,
    /// for the tab's state to read back.
    #[test]
    fn a_429_carries_the_providers_retry_after_into_the_error() {
        let mut headers = hyper::HeaderMap::new();
        assert_eq!(retry_after_header_ms(&headers), None);
        headers.insert("retry-after", "30".parse().unwrap());
        assert_eq!(retry_after_header_ms(&headers), Some(30_000));
        headers.insert("retry-after-ms", "1500".parse().unwrap());
        assert_eq!(
            retry_after_header_ms(&headers),
            Some(1_500),
            "the finer one wins"
        );
        let mut dated = hyper::HeaderMap::new();
        dated.insert(
            "retry-after",
            "Wed, 21 Oct 2015 07:28:00 GMT".parse().unwrap(),
        );
        let then = http_date_ms("Wed, 21 Oct 2015 07:28:00 GMT").unwrap();
        assert_eq!(then, 1_445_412_480_000);
        assert_eq!(
            retry_after_header_ms_at(&dated, then - 90_000),
            Some(90_000),
            "an HTTP-date counts from now"
        );
        assert_eq!(
            retry_after_header_ms_at(&dated, then + 5_000),
            Some(0),
            "a date already past is no wait"
        );
        assert_eq!(
            http_date_ms("Fri, 04 Dec 2026 12:34:56 GMT"),
            Some(1_796_387_696_000)
        );
        let mut garbled = hyper::HeaderMap::new();
        garbled.insert("retry-after", "soon".parse().unwrap());
        assert_eq!(retry_after_header_ms(&garbled), None);
        assert_eq!(http_date_ms("Fri, 04 Dec 2026 12:34:56 PST"), None);

        let error = provider_http_error(429, "rate_limit_error", Some(30_000));
        assert!(error.is_retryable());
        let message = error.to_string();
        assert_eq!(
            crate::resume::retry_after_ms(Some(&message)),
            Some(30_000.0),
            "{message}"
        );
        assert!(crate::resume::is_limit_error(Some(&message)));
        let plain = provider_http_error(429, "", None).to_string();
        assert_eq!(crate::resume::retry_after_ms(Some(&plain)), None);
        assert_eq!(
            direct_turn_error_code(&provider_http_error(429, "Too many requests", Some(5_000))),
            "rate_limit_error"
        );
        assert_eq!(
            direct_turn_error_code(&provider_http_error(
                429,
                r#"{"error":{"code":"insufficient_quota","message":"quota exceeded"}}"#,
                None,
            )),
            "account_quota_exhausted"
        );
        assert_eq!(
            direct_turn_error_code(&provider_http_error(500, "internal error", None)),
            "provider"
        );
    }
}
