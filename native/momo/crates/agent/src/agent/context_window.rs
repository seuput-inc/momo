//! How much a model's context holds, when a conversation in it is compacted, and what a provider's refusal of one
//! that no longer fits looks like. The composer's context ring and Direct API's own compaction read the window and
//! the estimate here, so the point the ring shows is the point the compaction runs at.

use std::sync::LazyLock;

use regex::Regex;

use crate::accounts::{AccountRegistry, RegisteredAccount};
use crate::agent::types::{BackendId, ProviderCliKind};

/// What a model with no published window is taken to hold.
pub const UNKNOWN_WINDOW: u64 = 128_000;

/// The window of the model `ids` name: the account's own catalog, any other enabled account's, then
/// [`known_context_window`].
pub fn context_window(
    registry: &AccountRegistry,
    account_id: Option<&str>,
    backend: BackendId,
    ids: &[&str],
) -> Option<u64> {
    let listed = |account: RegisteredAccount| {
        account.cached_models.into_iter().find_map(|model| {
            ids.iter()
                .any(|id| model.answers_to(id))
                .then_some(model.context_window)
                .flatten()
                .filter(|&window| window > 0)
        })
    };
    account_id
        .and_then(|id| registry.get_account(id))
        .and_then(listed)
        .or_else(|| {
            registry
                .list()
                .ok()?
                .accounts
                .into_iter()
                .filter(|account| account.enabled && Some(account.id.as_str()) != account_id)
                .find_map(listed)
        })
        .or_else(|| ids.iter().find_map(|id| known_context_window(backend, id)))
}

/// The occupancy past which a conversation is compacted before its next request: the window less room for the answer
/// and the summary, at most 690k tokens. Stock's `resolveThresholdTokens` with nothing configured
/// (`pi-agent-core/src/compaction/compaction.ts`), written again because no omp runs under a Direct API tab;
/// `max_output` is what the request itself reserves ([`output_cap`]), which Anthropic counts against the window.
pub fn compaction_point(window: u64, max_output: u64) -> u64 {
    const RESERVE: u64 = 16_384;
    const CEILING: u64 = 690_000;
    let share = (window.saturating_mul(15) / 100).max(1);
    let reserve = share.max(RESERVE);
    let reserve = if reserve >= window.saturating_sub(share) {
        share
    } else {
        reserve
    };
    window
        .saturating_sub(reserve.max(output_cap(window, max_output)))
        .clamp(1, CEILING)
}

/// The output a request in `window` may ask for: `asked`, at most half the window, so the prompt always has the rest.
pub fn output_cap(window: u64, asked: u64) -> u64 {
    asked.min((window / 2).max(1))
}

/// Fallback context window sizes for well-known model families when neither the backend
/// runtime nor the account model catalog published `contextWindow`.
///
/// Unknown/custom model IDs return `None` so the UI honestly reports unknown capacity.
pub fn known_context_window(backend: BackendId, model_id: &str) -> Option<u64> {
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
pub fn estimate_tokens(text: &str) -> u64 {
    if text.is_empty() {
        return 0;
    }
    let mut quarters: u64 = 0;
    for ch in text.chars() {
        quarters = quarters.saturating_add(if (ch as u32) < 0x80 { 1 } else { 3 });
    }
    quarters.div_ceil(4)
}

/// Why a provider refused a request that no longer fits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overflow {
    /// More tokens than the window holds, with the window the refusal names.
    Tokens(Option<u64>),
    /// A request body over the provider's size limit.
    Payload,
    /// Its images: too many, or too large together.
    Images,
}

/// Reads a refusal. `None` for anything else, a rate or usage limit above all: shortening the conversation cannot
/// help there, and a retry would only spend more. The token patterns are stock's `CONTEXT_OVERFLOW_EVIDENCE_PATTERNS`
/// (`pi-ai/src/error/flags.ts`), written again because no omp runs under a Direct API tab.
pub fn overflow(status: Option<u16>, message: &str) -> Option<Overflow> {
    static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)prompt (?:is )?too long|prompt_too_long|input is too long for requested model|exceeds? the context window",
            r"|input token count.*exceeds the maximum|maximum prompt length is \d+",
            r"|reduce the length of the messages|maximum context length is \d+ tokens",
            r"|exceeds the available context size|requested tokens?.*(?:exceed|greater than).*(?:context|n_ctx)",
            r"|(?:exceeds?|exceeding) (?:the )?context limit",
            r"|context (?:window|length|size).*(?:exceeded|overflow|too small)",
            r"|(?:prompt|input).*(?:too long|too large).*(?:context|n_ctx)|greater than the context length",
            r"|context window exceeds limit|exceeded model token limit|context[_ ](?:length|window)[_ ]exceeded",
            r"|token limit exceeded|exceeds the limit of \d+ tokens?\b",
        ))
        .expect("valid token overflow pattern")
    });
    static WINDOW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)(?:maximum (?:context|prompt) length is|maximum number of tokens allowed|limit of|>)",
            r"\s*\(?\s*(\d[\d,]*)",
        ))
        .expect("valid window pattern")
    });
    if status == Some(429) || crate::usage::rotation::account_exhausted("", message) {
        return None;
    }
    if image_limit(message) {
        return Some(Overflow::Images);
    }
    if TOKENS.is_match(message) {
        let window = WINDOW
            .captures(message)
            .and_then(|found| found[1].replace(',', "").parse().ok())
            .filter(|&window| window >= 1_000);
        return Some(Overflow::Tokens(window));
    }
    (status == Some(413) || message.contains("request_too_large")).then_some(Overflow::Payload)
}

/// Whether a refusal is about the request's images. A bare 400, a quota or a generic overflow says nothing about them.
pub fn image_limit(message: &str) -> bool {
    static IMAGES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"too many (?:input |inline )?(?:images|media (?:parts|items|files))\b",
            r"|more images than (?:are )?(?:allowed|supported)",
            r"|(?:at most|more than|maximum of|up to|limit of|only) \d+ (?:input )?images\b",
            r"|(?:maximum|max) number of (?:input )?images",
            r"|(?:number of (?:input )?images|image count|inline[ _]?media|inline[ _]?data|total image size)",
            r"[^\n.]{0,100}(?:exceed|too large|at most|must be (?:less than|below)|over the limit)",
            r"|(?:exceed\w*|above) (?:the )?(?:maximum )?(?:image count|image|inline media) limit",
            r"|image (?:dimensions )?exceeds? (?:max|\d)|\bimage_limit_exceeded\b",
        ))
        .expect("valid image limit pattern")
    });
    let message = message.to_ascii_lowercase();
    let quota = [
        "quota",
        "rate limit",
        "rate_limit",
        "per minute",
        "per day",
        "image generation",
    ];
    !quota.iter().any(|word| message.contains(word)) && IMAGES.is_match(&message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::backends::direct_api::provider_http_error;
    use crate::agent::types::DirectApiProvider;

    #[test]
    fn the_point_leaves_room_for_the_answer_at_every_window() {
        assert_eq!(compaction_point(200_000, 4_096), 170_000);
        assert_eq!(compaction_point(1_048_576, 4_096), 690_000);
        assert_eq!(compaction_point(64_000, 4_096), 47_616);
        // The fixed reserve would leave a small window nothing, and a request may reserve more than either.
        assert_eq!(compaction_point(16_384, 1_000), 13_927);
        assert_eq!(compaction_point(200_000, 64_000), 136_000);
        assert_eq!(compaction_point(8_192, 32_000), 4_096);
        assert_eq!(compaction_point(0, 0), 1);
        assert_eq!(output_cap(8_192, 6_000), 4_096);
        assert_eq!(output_cap(200_000, 6_000), 6_000);
    }

    #[test]
    fn every_providers_refusal_names_its_cause_and_its_window() {
        let tokens = |text: &str| overflow(Some(400), text);
        for (text, window) in [
            (
                "prompt is too long: 215000 tokens > 200000 maximum",
                Some(200_000),
            ),
            (
                "input length and `max_tokens` exceed context limit: 190000 + 21333 > 200000, decrease input length",
                Some(200_000),
            ),
            (
                "This model's maximum context length is 128000 tokens. However, your messages resulted in 130112 tokens.",
                Some(128_000),
            ),
            (
                "The input token count (1200000) exceeds the maximum number of tokens allowed (1048576).",
                Some(1_048_576),
            ),
            (
                "Your input exceeds the context window of this model. Please adjust your input and try again.",
                None,
            ),
            ("context_length_exceeded", None),
            ("prompt_too_long", None),
            (r#"{"error":{"type":"prompt_too_long"}}"#, None),
        ] {
            assert_eq!(tokens(text), Some(Overflow::Tokens(window)), "{text}");
        }
        assert_eq!(overflow(Some(413), "HTTP 413"), Some(Overflow::Payload));
        for text in [
            "messages.0.content.1.image.source.base64: image exceeds 5 MB maximum: 6291456 bytes > 5242880 bytes",
            "At least one of the image dimensions exceed max allowed size for many-image requests: 2000 pixels",
            "Too many images in request",
            "image_limit_exceeded",
            r#"{"error":{"code":"image_limit_exceeded"}}"#,
        ] {
            assert_eq!(tokens(text), Some(Overflow::Images), "{text}");
        }
    }

    #[test]
    fn a_limit_a_shorter_conversation_cannot_lift_is_no_overflow() {
        for (status, text) in [
            (Some(429), "prompt is too long for your rate limit tier"),
            (Some(429), "Too many tokens per minute"),
            (Some(400), "messages: at least one message is required"),
            (Some(401), "invalid x-api-key"),
            (
                Some(400),
                "max_tokens: 128000 > 64000, which is the maximum allowed number of output tokens",
            ),
            (None, "SSE stream read failed: connection reset"),
            (None, "rate_limit_exceeded"),
            (None, "insufficient_quota"),
            (Some(403), "quota_exceeded: monthly image quota reached"),
            (
                Some(400),
                "rate_limit_exceeded: image_limit_exceeded for this minute",
            ),
            (Some(400), "image generation: image_limit_exceeded"),
            (Some(400), "prompt_too_short"),
        ] {
            assert_eq!(overflow(status, text), None, "{text}");
        }
        let held = provider_http_error(429, "context window", Some(10));
        assert!(held.is_retryable());
    }

    #[test]
    fn a_model_no_catalog_lists_falls_back_to_its_family() {
        let api = BackendId::DirectApi(DirectApiProvider::Anthropic);
        assert_eq!(
            known_context_window(api, "claude-opus-5-6"),
            Some(1_000_000)
        );
        assert_eq!(
            known_context_window(api, "vendor/claude-3-5"),
            Some(200_000)
        );
        assert_eq!(known_context_window(api, "my-model"), None);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("한국어"), 3);
        assert_eq!(estimate_tokens(""), 0);
    }
}
