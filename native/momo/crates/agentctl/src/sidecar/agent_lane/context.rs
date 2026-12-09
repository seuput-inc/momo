//! Native context usage, report, and inspector accounting for non-OMP backends
//! (`antigravity`, `claude_code`, `codex`, `direct_api`).
//!
//! Mirrors OMP's `composer.context_report` and `context.inspect` / `context.entry`
//! contracts (`src/shared/rpc-types.ts`) so the composer context ring, popover,
//! Session Insights breakdown, and Context Inspector work identically across all
//! backends.

use serde_json::{Value, json};

use crate::agent::types::{BackendId, DirectApiProvider, ProviderCliKind, TokenUsage};

/// Matches `resources/gui-bridge/context-inspect-core.ts` `PREVIEW_MAX_CHARS`.
pub(super) const PREVIEW_MAX_CHARS: usize = 32_000;

/// One standing instruction block sent to the backend (Momo's prompt sections).
#[derive(Clone, Debug)]
pub(super) struct InstructionSection {
    pub label: &'static str,
    pub category: &'static str,
    pub text: String,
}

/// Per-session token & context occupancy tracker held on [`super::AgentBackend`].
#[derive(Clone, Debug, Default)]
pub(super) struct ContextUsageTracker {
    /// Latest runtime-reported model context window (e.g. Claude `modelUsage.contextWindow`,
    /// Codex `modelContextWindow`).
    runtime_context_window: Option<u64>,
    /// Anchored context occupancy (prompt + output tokens) from the latest single model call.
    last_anchored_tokens: Option<u64>,
    /// Latest single-request usage (merged across Anthropic `message_start` + `message_delta`).
    last_request_usage: Option<TokenUsage>,
    /// Cumulative token breakdown across the session for `get_session_stats`.
    cumulative: TokenUsage,
}

impl ContextUsageTracker {
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Drops the cached runtime context window when the active model changes.
    pub(super) fn clear_runtime_context_window(&mut self) {
        self.runtime_context_window = None;
    }

    /// Drops backend-specific runtime context readings when switching to another backend/account
    /// while preserving cumulative session stats.
    pub(super) fn on_backend_switched(&mut self) {
        self.runtime_context_window = None;
        self.last_anchored_tokens = None;
        self.last_request_usage = None;
    }

    pub(super) fn runtime_context_window(&self) -> Option<u64> {
        self.runtime_context_window
    }

    pub(super) fn cumulative(&self) -> &TokenUsage {
        &self.cumulative
    }

    /// Records one [`TokenUsage`] event from `backend`.
    pub(super) fn observe(&mut self, backend: BackendId, usage: &TokenUsage) {
        self.cumulative.input_tokens = self
            .cumulative
            .input_tokens
            .saturating_add(usage.input_tokens);
        self.cumulative.output_tokens = self
            .cumulative
            .output_tokens
            .saturating_add(usage.output_tokens);
        self.cumulative.cache_read_tokens = self
            .cumulative
            .cache_read_tokens
            .saturating_add(usage.cache_read_tokens);
        self.cumulative.cache_write_tokens = self
            .cumulative
            .cache_write_tokens
            .saturating_add(usage.cache_write_tokens);
        self.cumulative.reasoning_tokens = self
            .cumulative
            .reasoning_tokens
            .saturating_add(usage.reasoning_tokens);
        if let Some(cost) = usage.cost_usd
            && cost.is_finite()
            && cost > 0.0
        {
            self.cumulative.cost_usd = Some(self.cumulative.cost_usd.unwrap_or(0.0) + cost);
        }

        if let Some(cw) = usage.context_window.filter(|&w| w > 0) {
            self.runtime_context_window = Some(cw);
        }

        let prompt = prompt_tokens_of(backend, usage);
        if prompt > 0 {
            self.last_request_usage = Some(usage.clone());
        } else if usage.output_tokens > 0 || usage.reasoning_tokens > 0 {
            let slot = self
                .last_request_usage
                .get_or_insert_with(TokenUsage::default);
            slot.output_tokens = usage.output_tokens;
            if usage.reasoning_tokens > 0 {
                slot.reasoning_tokens = usage.reasoning_tokens;
            }
            if let Some(cost) = usage.cost_usd {
                slot.cost_usd = Some(cost);
            }
        } else if let Some(cost) = usage.cost_usd
            && let Some(slot) = self.last_request_usage.as_mut()
        {
            slot.cost_usd = Some(cost);
        }

        if let Some(ctx) = usage.context_tokens.filter(|&n| n > 0) {
            self.last_anchored_tokens = Some(ctx);
        } else if let Some(last) = self.last_request_usage.as_ref() {
            let ctx = prompt_tokens_of(backend, last).saturating_add(last.output_tokens);
            if ctx > 0 {
                self.last_anchored_tokens = Some(ctx);
            }
        }
    }

    /// Formats the latest request's usage into the pi-ai / renderer `message.usage` shape
    /// expected by `UsageRow.tsx` (`readUsage`) and `ContextUsageDetails.tsx`.
    pub(super) fn last_message_usage_json(&self, backend: BackendId) -> Option<Value> {
        let usage = self.last_request_usage.as_ref()?;
        let uncached_input = if input_includes_cache(backend) {
            usage.input_tokens.saturating_sub(usage.cache_read_tokens)
        } else {
            usage.input_tokens
        };
        let total = uncached_input
            .saturating_add(usage.output_tokens)
            .saturating_add(usage.cache_read_tokens)
            .saturating_add(usage.cache_write_tokens);
        let cost = usage.cost_usd.filter(|c| c.is_finite() && *c > 0.0);
        if total == 0 && cost.is_none() {
            return None;
        }
        let mut obj = serde_json::Map::new();
        obj.insert("input".to_owned(), json!(uncached_input));
        obj.insert("output".to_owned(), json!(usage.output_tokens));
        obj.insert("cacheRead".to_owned(), json!(usage.cache_read_tokens));
        obj.insert("cacheWrite".to_owned(), json!(usage.cache_write_tokens));
        if usage.reasoning_tokens > 0 {
            obj.insert("reasoning".to_owned(), json!(usage.reasoning_tokens));
        }
        if let Some(total_cost) = cost {
            obj.insert("cost".to_owned(), json!({ "total": total_cost }));
        }
        Some(Value::Object(obj))
    }
}

/// Whether `usage.input_tokens` already includes `usage.cache_read_tokens` for `backend`.
///
/// OpenAI / Codex / Google Direct / OpenRouter report total prompt tokens in `input_tokens`
/// (with cached tokens as a subset), whereas Anthropic / Claude Code / Antigravity report
/// uncached input tokens separately from `cache_read_tokens` and `cache_write_tokens`.
pub(super) fn input_includes_cache(backend: BackendId) -> bool {
    matches!(
        backend,
        BackendId::ProviderCli(ProviderCliKind::Codex)
            | BackendId::DirectApi(
                DirectApiProvider::OpenAi
                    | DirectApiProvider::OpenAiCompatible
                    | DirectApiProvider::OpenRouter
                    | DirectApiProvider::Google
            )
    )
}

pub(super) fn prompt_tokens_of(backend: BackendId, usage: &TokenUsage) -> u64 {
    if input_includes_cache(backend) {
        usage
            .input_tokens
            .max(usage.cache_read_tokens)
            .saturating_add(usage.cache_write_tokens)
    } else {
        usage
            .input_tokens
            .saturating_add(usage.cache_read_tokens)
            .saturating_add(usage.cache_write_tokens)
    }
}

/// Fallback context window sizes for well-known model families when neither the backend
/// runtime nor the account model catalog published `contextWindow`.
///
/// Unknown/custom model IDs return `None` so the UI honestly reports unknown capacity.
pub(super) fn known_context_window(
    backend: BackendId,
    _provider: Option<&str>,
    model_id: &str,
) -> Option<u64> {
    let raw = model_id.trim().to_ascii_lowercase();
    if raw.is_empty() {
        return None;
    }
    if raw.contains("[1m]") {
        return Some(1_000_000);
    }
    // Strip OpenRouter-style `vendor/` prefix if present.
    let id = raw.rsplit_once('/').map_or(raw.as_str(), |(_, rest)| rest);

    if id.starts_with("gemini-1.5-pro") {
        return Some(2_000_000);
    }
    if id.starts_with("gemini-") {
        return Some(1_000_000);
    }

    if id.starts_with("claude-") {
        let is_claude_5 = [
            "claude-opus-5",
            "claude-sonnet-5",
            "claude-haiku-5",
            "claude-fable-5",
            "claude-5",
        ]
        .iter()
        .any(|prefix| id.starts_with(prefix));
        if is_claude_5 {
            return Some(1_000_000);
        }
        if matches!(backend, BackendId::ProviderCli(ProviderCliKind::ClaudeCode))
            && (id.contains("4-6") || id.contains("4.6"))
        {
            return Some(1_000_000);
        }
        return Some(200_000);
    }
    if matches!(backend, BackendId::ProviderCli(ProviderCliKind::ClaudeCode))
        && matches!(id, "opus" | "sonnet" | "haiku" | "fable" | "default")
    {
        return Some(1_000_000);
    }

    if id.starts_with("gpt-4.1") {
        return Some(1_047_576);
    }
    if id.starts_with("gpt-4o") {
        return Some(128_000);
    }
    if id.starts_with("gpt-5") || id.starts_with("gpt-6") || id.starts_with("codex-") {
        return Some(272_000);
    }
    if id.starts_with("o1") || id.starts_with("o3") || id.starts_with("o4") {
        return Some(200_000);
    }

    None
}

/// Lightweight UTF-8 / CJK-aware token estimator:
/// ASCII characters average ~4 chars/token; non-ASCII (Korean, CJK, symbols) average ~1.33 chars/token.
pub(super) fn estimate_tokens(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    let mut quarters: u64 = 0;
    for ch in text.chars() {
        quarters = quarters.saturating_add(if (ch as u32) < 0x80 { 1 } else { 3 });
    }
    quarters.div_ceil(4)
}

#[derive(Clone, Debug)]
pub(super) struct ContextEntryRecord {
    pub id: String,
    pub category: &'static str,
    pub label: String,
    pub role: Option<String>,
    pub tokens: u64,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub(super) struct ContextCategoryTotals {
    pub system_prompt: u64,
    pub system_context: u64,
    pub memory_files: u64,
    pub builtin_tools: u64,
    pub mcp_tools: u64,
    pub extension_tools: u64,
    pub skills: u64,
    pub messages: u64,
}

impl ContextCategoryTotals {
    fn add(&mut self, category: &str, tokens: u64) {
        match category {
            "systemPrompt" => self.system_prompt = self.system_prompt.saturating_add(tokens),
            "systemContext" => self.system_context = self.system_context.saturating_add(tokens),
            "memoryFiles" => self.memory_files = self.memory_files.saturating_add(tokens),
            "builtinTools" => self.builtin_tools = self.builtin_tools.saturating_add(tokens),
            "mcpTools" => self.mcp_tools = self.mcp_tools.saturating_add(tokens),
            "extensionTools" => {
                self.extension_tools = self.extension_tools.saturating_add(tokens);
            }
            "skills" => self.skills = self.skills.saturating_add(tokens),
            "messages" => self.messages = self.messages.saturating_add(tokens),
            _ => {}
        }
    }

    fn sum(&self) -> u64 {
        self.system_prompt
            .saturating_add(self.system_context)
            .saturating_add(self.memory_files)
            .saturating_add(self.builtin_tools)
            .saturating_add(self.mcp_tools)
            .saturating_add(self.extension_tools)
            .saturating_add(self.skills)
            .saturating_add(self.messages)
    }

    fn tools_sum(&self) -> u64 {
        self.builtin_tools
            .saturating_add(self.mcp_tools)
            .saturating_add(self.extension_tools)
    }

    fn scale_to(&mut self, target: u64) {
        let total = self.sum();
        if total == 0 || total == target {
            return;
        }
        let scale =
            |v: u64| -> u64 { ((u128::from(v) * u128::from(target)) / u128::from(total)) as u64 };
        self.system_prompt = scale(self.system_prompt);
        self.system_context = scale(self.system_context);
        self.memory_files = scale(self.memory_files);
        self.builtin_tools = scale(self.builtin_tools);
        self.mcp_tools = scale(self.mcp_tools);
        self.extension_tools = scale(self.extension_tools);
        self.skills = scale(self.skills);
        self.messages = scale(self.messages);

        let scaled_sum = self.sum();
        if let Some(diff) = target.checked_sub(scaled_sum)
            && diff > 0
        {
            if self.messages > 0 {
                self.messages = self.messages.saturating_add(diff);
            } else {
                self.system_prompt = self.system_prompt.saturating_add(diff);
            }
        }
    }
}

/// Complete computed context snapshot for a non-OMP lane.
#[derive(Clone, Debug)]
pub(super) struct ContextSnapshot {
    pub model: String,
    pub context_window: u64,
    pub used_tokens: u64,
    pub anchored: bool,
    pub categories: ContextCategoryTotals,
    pub entries: Vec<ContextEntryRecord>,
}

impl ContextSnapshot {
    /// `get_state.contextUsage` (`ContextUsage | null`).
    /// Returns `None` before any token usage or prompt/message content has been observed,
    /// matching stock's rule ("never claim 0% before a measurement").
    pub(super) fn context_usage_json(&self) -> Option<Value> {
        if self.used_tokens == 0 && !self.anchored {
            return None;
        }
        let percent = if self.context_window > 0 {
            ((self.used_tokens as f64 / self.context_window as f64) * 100.0).min(100.0)
        } else {
            0.0
        };
        Some(json!({
            "tokens": self.used_tokens,
            "contextWindow": self.context_window,
            "percent": percent,
        }))
    }

    /// `get_context_report` (`RpcContextReportResult`).
    /// Omits `breakdown` before any measurement/content exists so the UI shows `– / <window>`
    /// rather than claiming 0 tokens.
    pub(super) fn report_json(&self) -> Value {
        if self.used_tokens == 0 && !self.anchored {
            return json!({
                "model": self.model,
                "contextWindow": self.context_window,
            });
        }
        json!({
            "model": self.model,
            "contextWindow": self.context_window,
            "breakdown": {
                "contextWindow": self.context_window,
                "anchored": self.anchored,
                "usedTokens": self.used_tokens,
                "systemPromptTokens": self.categories.system_prompt,
                "systemToolsTokens": self.categories.tools_sum(),
                "systemContextTokens": self.categories.system_context,
                "instructionFilesTokens": self.categories.memory_files,
                "skillsTokens": self.categories.skills,
                "messagesTokens": self.categories.messages,
            },
        })
    }

    /// `get_context_inspect` (`RpcContextInspectResult`).
    pub(super) fn inspect_json(&self, with_entries: bool) -> Value {
        let entries: Vec<Value> = if with_entries {
            self.entries
                .iter()
                .map(|entry| {
                    let mut obj = serde_json::Map::new();
                    obj.insert("id".to_owned(), json!(entry.id));
                    obj.insert("category".to_owned(), json!(entry.category));
                    obj.insert("label".to_owned(), json!(entry.label));
                    if let Some(role) = &entry.role {
                        obj.insert("role".to_owned(), json!(role));
                    }
                    obj.insert("tokens".to_owned(), json!(entry.tokens));
                    Value::Object(obj)
                })
                .collect()
        } else {
            Vec::new()
        };
        json!({
            "model": self.model,
            "contextWindow": self.context_window,
            "usedTokens": self.used_tokens,
            "anchored": self.anchored,
            "categories": {
                "systemPrompt": self.categories.system_prompt,
                "systemContext": self.categories.system_context,
                "memoryFiles": self.categories.memory_files,
                "builtinTools": self.categories.builtin_tools,
                "mcpTools": self.categories.mcp_tools,
                "extensionTools": self.categories.extension_tools,
                "skills": self.categories.skills,
                "messages": self.categories.messages,
            },
            "entries": entries,
        })
    }

    /// `get_context_entry` (`RpcContextEntryPreview`).
    pub(super) fn entry_preview_json(&self, id: &str) -> Option<Value> {
        let entry = self.entries.iter().find(|candidate| candidate.id == id)?;
        Some(cap_preview(&entry.text))
    }
}

/// Builds the full context snapshot from live usage, model capacity, standing sections, and transcript history.
pub(super) fn build_context_snapshot(
    backend: BackendId,
    model: String,
    context_window: u64,
    tracker: &ContextUsageTracker,
    sections: &[InstructionSection],
    history: &[Value],
) -> ContextSnapshot {
    let mut entries = Vec::new();
    let mut categories = ContextCategoryTotals::default();

    let has_explicit_system_prompt = sections.iter().any(|s| s.category == "systemPrompt");
    for (index, section) in sections.iter().enumerate() {
        let category = if !has_explicit_system_prompt && index == 0 {
            "systemPrompt"
        } else {
            section.category
        };
        let tokens = estimate_tokens(&section.text);
        if tokens == 0 {
            continue;
        }
        categories.add(category, tokens);
        entries.push(ContextEntryRecord {
            id: format!("prompt:{index}"),
            category,
            label: section.label.to_owned(),
            role: None,
            tokens,
            text: section.text.clone(),
        });
    }

    for (index, msg) in history.iter().enumerate() {
        let Some(role) = msg.get("role").and_then(Value::as_str) else {
            continue;
        };
        let text = message_preview_text(msg);
        let content_tokens = estimate_tokens(&text);
        let tokens = if content_tokens > 0 {
            content_tokens.saturating_add(4)
        } else {
            0
        };
        if tokens == 0 {
            continue;
        }
        let timestamp = msg.get("timestamp").and_then(Value::as_u64).unwrap_or(0);
        categories.add("messages", tokens);
        entries.push(ContextEntryRecord {
            id: format!("msg:{index}:{timestamp}"),
            category: "messages",
            label: snippet(&text),
            role: Some(role.to_owned()),
            tokens,
            text,
        });
    }

    let estimated_total = categories.sum();
    let (used_tokens, anchored) = match tracker.last_anchored_tokens {
        Some(actual) if actual > 0 => {
            if actual > estimated_total {
                let overhead = actual.saturating_sub(estimated_total);
                let backend_name = crate::agent::backend_display_name(backend);
                if matches!(backend, BackendId::ProviderCli(_)) {
                    let tools_overhead = (overhead.saturating_mul(45)) / 100;
                    let sys_overhead = overhead.saturating_sub(tools_overhead);
                    if sys_overhead > 0 {
                        categories.add("systemPrompt", sys_overhead);
                        entries.push(ContextEntryRecord {
                            id: "prompt:backend".to_owned(),
                            category: "systemPrompt",
                            label: format!("{backend_name} system prompt"),
                            role: None,
                            tokens: sys_overhead,
                            text: format!(
                                "{backend_name} manages its own built-in system prompt and workspace instructions (~{sys_overhead} tokens measured from provider usage)."
                            ),
                        });
                    }
                    if tools_overhead > 0 {
                        categories.add("builtinTools", tools_overhead);
                        entries.push(ContextEntryRecord {
                            id: "tool:backend-builtin".to_owned(),
                            category: "builtinTools",
                            label: format!("{backend_name} built-in tools"),
                            role: None,
                            tokens: tools_overhead,
                            text: format!(
                                "{backend_name} supplies its built-in tool schemas directly to the model (~{tools_overhead} tokens measured from provider usage)."
                            ),
                        });
                    }
                } else if overhead > 0 {
                    categories.add("systemPrompt", overhead);
                    entries.push(ContextEntryRecord {
                        id: "prompt:backend".to_owned(),
                        category: "systemPrompt",
                        label: format!("{backend_name} prompt overhead"),
                        role: None,
                        tokens: overhead,
                        text: format!(
                            "{backend_name} provider prompt & schema framing (~{overhead} tokens measured from provider usage)."
                        ),
                    });
                }
            } else if actual < estimated_total {
                categories.scale_to(actual);
            }
            (actual, true)
        }
        _ => (estimated_total, false),
    };

    ContextSnapshot {
        model,
        context_window,
        used_tokens,
        anchored,
        categories,
        entries,
    }
}

/// Formats one transcript message into the provider-facing preview text (mirrors `context-inspect-core.ts`).
fn message_preview_text(msg: &Value) -> String {
    let role = msg.get("role").and_then(Value::as_str).unwrap_or("message");
    let head = if role == "toolResult" {
        let name = msg
            .get("toolName")
            .and_then(Value::as_str)
            .unwrap_or("tool");
        format!("[toolResult · {name}]")
    } else {
        format!("[{role}]")
    };
    let body = match msg.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => {
            let mut parts = Vec::new();
            for block in blocks {
                let text = block_text(block);
                if !text.is_empty() {
                    parts.push(text);
                }
            }
            parts.join("\n\n")
        }
        _ => String::new(),
    };
    if body.is_empty() {
        String::new()
    } else {
        format!("{head}\n{body}")
    }
}

fn block_text(block: &Value) -> String {
    let Some(obj) = block.as_object() else {
        return String::new();
    };
    match obj.get("type").and_then(Value::as_str) {
        Some("text") => obj
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        Some("thinking") => match obj.get("thinking").and_then(Value::as_str) {
            Some(thinking) if !thinking.is_empty() => format!("[thinking]\n{thinking}"),
            _ => String::new(),
        },
        Some("toolCall") => {
            let name = obj.get("name").and_then(Value::as_str).unwrap_or("tool");
            let args = obj.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let formatted = serde_json::to_string_pretty(&args).unwrap_or_else(|_| "{}".to_owned());
            format!("[tool call] {name} {formatted}")
        }
        Some("image") => match obj.get("mimeType").and_then(Value::as_str) {
            Some(mime) => format!("[image {mime}]"),
            None => "[image]".to_owned(),
        },
        Some(other) => format!("[{other}]"),
        None => String::new(),
    }
}

/// First non-marker line, truncated to 120 characters (mirrors `context-inspect-core.ts` `snippet`).
fn snippet(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|part| !part.is_empty() && !is_marker_line(part))
        .unwrap_or("");
    let mut chars = line.chars();
    let head: String = chars.by_ref().take(120).collect();
    if chars.next().is_some() {
        let shortened: String = head.chars().take(119).collect();
        format!("{shortened}…")
    } else {
        head
    }
}

fn is_marker_line(line: &str) -> bool {
    if line.starts_with('[') && line.ends_with(']') {
        return true;
    }
    if let Some(inner) = line.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
        let tag = inner.strip_prefix('/').unwrap_or(inner);
        return !tag.is_empty()
            && tag
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    }
    false
}

/// Caps preview text at `PREVIEW_MAX_CHARS` characters (matching `capPreview` in `context-inspect-core.ts`).
pub(super) fn cap_preview(text: &str) -> Value {
    let total_chars = text.chars().count();
    if total_chars > PREVIEW_MAX_CHARS {
        let shown: String = text.chars().take(PREVIEW_MAX_CHARS).collect();
        json!({
            "text": shown,
            "totalChars": total_chars,
            "truncated": true,
        })
    } else {
        json!({
            "text": text,
            "totalChars": total_chars,
            "truncated": false,
        })
    }
}
