//! Pure-Rust streaming protocol parsers normalizing backend wire output into [`crate::agent::AgentEvent`].

pub mod claude_stream;
pub mod codex_stream;
pub mod direct_sse;

use serde_json::{Map, Value};

use super::types::{TokenUsage, TurnFinishReason, UsageScope};

/// Reads a non-empty string field from a JSON object.
pub fn non_empty_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// A provider error can be the text itself or a structured rejection. Never stringify the
/// entire frame (it may carry the request as well). Code-only rejections still have a reason.
pub(super) fn error_fields(error: Option<&Value>) -> (Option<&str>, Option<&str>) {
    let Some(error) = error else {
        return (None, None);
    };
    let field = |key: &str| {
        error
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let code = field("code")
        .or_else(|| field("status"))
        .or_else(|| field("type"));
    let text = error
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| field("message"));
    (code, text)
}

/// Reads an optional JSON unsigned integer, defaulting to `0`.
pub fn value_as_u64(value: Option<&Value>) -> u64 {
    value.and_then(Value::as_u64).unwrap_or(0)
}

/// Reads an optional JSON unsigned integer that fits in `u32`.
pub fn value_as_u32(value: Option<&Value>) -> Option<u32> {
    value
        .and_then(Value::as_u64)
        .and_then(|number| u32::try_from(number).ok())
}

/// Extracts plain text from a string, a structured content block (`{"type":"text","text":...}` /
/// `{"type":"content","content":...}`), or an array of content blocks.
pub fn extract_text_content(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => (!text.is_empty()).then(|| text.clone()),
        Value::Object(map) => non_empty_str(map, "text")
            .map(str::to_owned)
            .or_else(|| map.get("content").and_then(extract_text_content)),
        Value::Array(items) => {
            let mut parts = Vec::new();
            for item in items {
                if let Some(text) = extract_text_content(item) {
                    parts.push(text);
                }
            }
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        _ => None,
    }
}

/// Parses Anthropic Messages `usage` objects shared by Claude Code `stream-json` and Direct SSE, each one call's.
pub fn parse_anthropic_usage(usage: &Map<String, Value>) -> TokenUsage {
    TokenUsage {
        scope: Some(UsageScope::Request),
        model: None,
        input_tokens: value_as_u64(usage.get("input_tokens")),
        output_tokens: value_as_u64(usage.get("output_tokens")),
        cache_read_tokens: value_as_u64(usage.get("cache_read_input_tokens")),
        cache_write_tokens: value_as_u64(usage.get("cache_creation_input_tokens")),
        reasoning_tokens: 0,
        cost_usd: None,
        context_tokens: None,
        input_breakdown: None,
        context_estimated: false,
        compact_at: None,
        context_window: None,
    }
}

/// Maps Anthropic `stop_reason` strings onto [`TurnFinishReason`].
pub fn map_anthropic_stop_reason(reason: Option<&str>) -> TurnFinishReason {
    match reason {
        Some("end_turn" | "stop_sequence") => TurnFinishReason::Completed,
        // The second is the model's own: its window filled up before `max_tokens` did.
        Some("max_tokens" | "model_context_window_exceeded") => TurnFinishReason::MaxTokens,
        Some("tool_use") => TurnFinishReason::ToolUse,
        Some("aborted" | "interrupted" | "cancelled") => TurnFinishReason::Interrupted,
        Some("refusal" | "error") => TurnFinishReason::Error,
        _ => TurnFinishReason::Unknown,
    }
}
