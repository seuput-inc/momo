//! Shared billing projection for live assistant events and persisted replies.
mod pricing;
mod replay;
pub use pricing::cost_usd;
pub use replay::BillingReplay;

use super::types::{BackendId, DirectApiProvider, ProviderCliKind, TokenUsage};
use serde_json::{Value, json};

/// The billing fields this event contributes to one assistant message. ACP window occupancy
/// has none. A CLI's final cost-only event supplements the tokens already on that step.
pub fn message_usage_json(
    backend: BackendId,
    usage: &TokenUsage,
) -> Option<serde_json::Map<String, Value>> {
    let mut obj = serde_json::Map::new();
    if total_tokens(backend, usage) > 0 {
        obj.insert(
            "input".to_owned(),
            json!(uncached_input_tokens(backend, usage)),
        );
        obj.insert("output".to_owned(), json!(usage.output_tokens));
        obj.insert("cacheRead".to_owned(), json!(usage.cache_read_tokens));
        obj.insert("cacheWrite".to_owned(), json!(usage.cache_write_tokens));
        if usage.reasoning_tokens > 0 {
            obj.insert("reasoning".to_owned(), json!(usage.reasoning_tokens));
        }
    }
    if let Some(cost) = usage.cost_usd.filter(|c| c.is_finite() && *c > 0.0) {
        obj.insert("cost".to_owned(), json!({ "total": cost }));
    }
    (!obj.is_empty()).then_some(obj)
}

/// Whether `usage.input_tokens` already includes `usage.cache_read_tokens` for `backend`.
///
/// OpenAI / Codex / Google Direct / OpenRouter report total prompt tokens in `input_tokens`
/// (with cached tokens as a subset), whereas Anthropic / Claude Code / Antigravity report
/// uncached input tokens separately from `cache_read_tokens` and `cache_write_tokens`.
pub fn input_includes_cache(backend: BackendId) -> bool {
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

/// `usage.input_tokens` without the cached tokens it may include ([`input_includes_cache`]).
pub fn uncached_input_tokens(backend: BackendId, usage: &TokenUsage) -> u64 {
    if input_includes_cache(backend) {
        usage.input_tokens.saturating_sub(usage.cache_read_tokens)
    } else {
        usage.input_tokens
    }
}

/// Whether `usage.output_tokens` already includes `usage.reasoning_tokens` for `backend`: OpenAI's and Codex's
/// reasoning is a part of their output (`output_tokens_details.reasoning_tokens`, `reasoning_output_tokens`), and so
/// is OpenRouter's and an OpenAI-compatible gateway's (`completion_tokens_details`). Gemini (`thoughtsTokenCount`
/// beside `candidatesTokenCount`) and agy count it apart.
pub fn output_includes_reasoning(backend: BackendId) -> bool {
    matches!(
        backend,
        BackendId::ProviderCli(ProviderCliKind::Codex)
            | BackendId::DirectApi(
                DirectApiProvider::OpenAi
                    | DirectApiProvider::OpenAiCompatible
                    | DirectApiProvider::OpenRouter
            )
    )
}

/// The tokens one usage reading spent, each counted once: the prompt (cached tokens once, whichever way the backend
/// reports them), the output, and reasoning where the output does not already hold it.
pub fn total_tokens(backend: BackendId, usage: &TokenUsage) -> u64 {
    let reasoning = if output_includes_reasoning(backend) {
        0
    } else {
        usage.reasoning_tokens
    };
    prompt_tokens_of(backend, usage)
        .saturating_add(usage.output_tokens)
        .saturating_add(reasoning)
}

pub fn prompt_tokens_of(backend: BackendId, usage: &TokenUsage) -> u64 {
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
