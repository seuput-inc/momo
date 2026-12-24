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
/// sum's cache reads pass what the window ever held: 227.6k over a turn whose conversation holds 77.6k. One call's
/// reading names the occupancy it measured, and its own prompt always fits in it.
pub fn sums_requests(backend: BackendId, usage: &TokenUsage) -> bool {
    let prompt = prompt_tokens_of(backend, usage);
    prompt > 0 && usage.context_tokens.is_none_or(|held| prompt > held)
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

    #[test]
    fn only_a_reading_of_several_calls_is_marked_as_a_sum() {
        const AGY: BackendId = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        const CODEX: BackendId = BackendId::ProviderCli(ProviderCliKind::Codex);
        let reading = |input, cached, output, held| TokenUsage {
            input_tokens: input,
            cache_read_tokens: cached,
            output_tokens: output,
            context_tokens: held,
            ..TokenUsage::default()
        };
        // The owner's popover: a turn's 12.5k + 215.1k beside a conversation of 77.6k (#1012).
        let turn = reading(12_500, 215_100, 2_700, None);
        assert!(sums_requests(AGY, &turn));
        assert_eq!(message_usage_json(AGY, &turn).unwrap()["aggregate"], true);
        assert!(sums_requests(
            AGY,
            &reading(12_500, 215_100, 2_700, Some(77_600))
        ));
        // One agy step, and one Codex call, whose input already holds its cached tokens.
        let step = reading(2_307, 17_369, 52, Some(19_728));
        assert!(!sums_requests(AGY, &step));
        assert!(
            message_usage_json(AGY, &step)
                .unwrap()
                .get("aggregate")
                .is_none()
        );
        assert!(!sums_requests(
            CODEX,
            &reading(61_000, 50_000, 800, Some(61_800))
        ));
        // Output that came late sums nothing, and an occupancy alone bills nothing.
        assert!(!sums_requests(AGY, &reading(0, 0, 12, None)));
        assert!(!sums_requests(AGY, &reading(0, 0, 0, Some(53_000))));
    }
}
