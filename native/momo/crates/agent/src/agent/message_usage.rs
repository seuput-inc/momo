//! Shared billing projection for live assistant events and persisted replies.
mod pricing;
mod replay;
pub use pricing::cost_usd;
pub use replay::BillingReplay;

use super::types::{BackendId, DirectApiProvider, ProviderCliKind, TokenUsage, UsageScope};
use serde_json::{Value, json};

/// The billing fields this event contributes to one assistant message. ACP window occupancy has none, and neither has
/// a subagent's call, which wrote no message here: it counts in the totals alone. A CLI's final cost-only event
/// supplements the tokens already on that step.
pub fn message_usage_json(
    backend: BackendId,
    usage: &TokenUsage,
) -> Option<serde_json::Map<String, Value>> {
    if usage.scope == Some(UsageScope::Subagent) {
        return None;
    }
    let mut obj = serde_json::Map::new();
    if total_tokens(backend, usage) > 0 {
        obj.insert(
            "input".to_owned(),
            json!(uncached_input_tokens(backend, usage)),
        );
        obj.insert("output".to_owned(), json!(usage.output_tokens));
        obj.insert("cacheRead".to_owned(), json!(usage.cache_read_tokens));
        obj.insert("cacheWrite".to_owned(), json!(usage.cache_write_tokens));
        if let Some(parts) = usage.input_breakdown {
            obj.insert("inputBreakdown".to_owned(), json!(parts));
        }
        if usage.reasoning_tokens > 0 {
            obj.insert("reasoning".to_owned(), json!(usage.reasoning_tokens));
        }
        if sums_requests(backend, usage) {
            obj.insert("aggregate".to_owned(), json!(true));
        }
    }
    if let Some(cost) = usage.cost_usd.filter(|c| c.is_finite() && *c > 0.0) {
        obj.insert("cost".to_owned(), json!({ "total": cost }));
    }
    (!obj.is_empty()).then_some(obj)
}

/// Whether a billing reading adds up several model calls (agy's ACP `session/prompt` answer, `codex exec`'s
/// `turn.completed`, an unstreamed Claude Code `result`) instead of measuring one. Every call resends the prompt, so a
/// sum's cache reads pass what the window ever held: 227.6k over a turn whose conversation holds 77.6k. The parser says
/// which it read. A record from before it did is one call's where it names the occupancy it measured.
pub fn sums_requests(backend: BackendId, usage: &TokenUsage) -> bool {
    match usage.scope {
        Some(scope) => scope == UsageScope::Turn,
        None => prompt_tokens_of(backend, usage) > 0 && usage.context_tokens.is_none(),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The counts and what they cover are two facts: neither the occupancy beside them nor their size tells which.
    #[test]
    fn what_a_reading_covers_is_what_its_parser_said() {
        const AGY: BackendId = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        const CLAUDE: BackendId = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let reading = |scope, input, cached, held| TokenUsage {
            scope,
            input_tokens: input,
            cache_read_tokens: cached,
            output_tokens: 90,
            context_tokens: held,
            ..TokenUsage::default()
        };
        let marked = |backend, usage: &TokenUsage| {
            message_usage_json(backend, usage).map(|fields| fields.contains_key("aggregate"))
        };
        let turn = Some(UsageScope::Turn);
        let request = Some(UsageScope::Request);
        // The owner's popover: a turn's 12.5k + 215.1k beside a conversation of 77.6k (#1012).
        assert_eq!(
            marked(AGY, &reading(turn, 12_500, 215_100, None)),
            Some(true)
        );
        // Two short calls add up to less than the window holds, and are two calls all the same.
        assert_eq!(
            marked(AGY, &reading(turn, 9_000, 20_000, Some(77_600))),
            Some(true)
        );
        // One call stays one where its occupancy is unknown or, after a compaction, smaller than its prompt.
        assert_eq!(
            marked(CLAUDE, &reading(request, 3_000, 0, None)),
            Some(false)
        );
        assert_eq!(
            marked(CLAUDE, &reading(request, 80_000, 0, Some(9_000))),
            Some(false)
        );
        // A subagent's call is billed and is no request of this conversation.
        let subagent = reading(Some(UsageScope::Subagent), 3_000, 0, None);
        assert_eq!(marked(CLAUDE, &subagent), None);
        assert_eq!(total_tokens(CLAUDE, &subagent), 3_090);
        // An older record says nothing: a sum never named an occupancy then, a call always did.
        let old: TokenUsage =
            serde_json::from_value(json!({"inputTokens": 12_500, "cacheReadTokens": 215_100}))
                .unwrap();
        assert_eq!(marked(AGY, &old), Some(true));
        assert_eq!(
            marked(AGY, &reading(None, 2_307, 17_369, Some(19_766))),
            Some(false)
        );
    }
}
