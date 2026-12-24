//! The registered backends of this process, their display names and the scrubbing of secrets from text.

use std::sync::Arc;

use super::registry::AdapterRegistry;
use super::types::{BackendId, DirectApiProvider, ProviderCliKind};

/// Human-friendly display label for each concrete [`BackendId`].
pub const fn backend_display_name(backend: BackendId) -> &'static str {
    match backend {
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode) => "Claude Code",
        BackendId::ProviderCli(ProviderCliKind::Codex) => "Codex CLI",
        BackendId::ProviderCli(ProviderCliKind::Antigravity) => "Antigravity CLI",
        BackendId::ProviderCli(ProviderCliKind::GenericPty) => "Generic PTY",
        BackendId::Omp => "OMP",
        BackendId::DirectApi(DirectApiProvider::Anthropic) => "Anthropic API",
        BackendId::DirectApi(DirectApiProvider::OpenAi) => "OpenAI API",
        BackendId::DirectApi(DirectApiProvider::Google) => "Google Gemini API",
        BackendId::DirectApi(DirectApiProvider::OpenRouter) => "OpenRouter API",
        BackendId::DirectApi(DirectApiProvider::OpenAiCompatible) => "OpenAI-Compatible API",
    }
}

/// Scrubs secret tokens and credential assignments from diagnostic strings before serialization.
pub fn redact_secrets(input: &str) -> String {
    let mut out = redact_key_value_secrets(input);
    out = redact_prefixed_tokens(&out);
    out
}

/// Holds the adapters every session, schedule and account check of this process shares.
pub struct AgentBackendService {
    registry: Arc<AdapterRegistry>,
}

impl AgentBackendService {
    pub fn new(registry: Arc<AdapterRegistry>) -> Self {
        Self { registry }
    }

    pub fn registry(&self) -> &Arc<AdapterRegistry> {
        &self.registry
    }
}

fn redact_key_value_secrets(input: &str) -> String {
    const MARKERS: &[&str] = &[
        "bearer ",
        "x-api-key:",
        "x-api-key=",
        "x-goog-api-key:",
        "x-goog-api-key=",
        "authorization:",
        "anthropic_api_key=",
        "openai_api_key=",
        "google_api_key=",
        "gemini_api_key=",
        "openrouter_api_key=",
        "openai_compatible_api_key=",
        "api_key=",
        "api-key=",
        "token=",
        "secret=",
    ];

    let mut result = String::with_capacity(input.len());
    let mut cursor = 0;
    let bytes = input.as_bytes();

    while cursor < input.len() {
        let rest = &input[cursor..];
        let matched = MARKERS.iter().find(|marker| {
            rest.len() >= marker.len()
                && rest.is_char_boundary(marker.len())
                && rest[..marker.len()].eq_ignore_ascii_case(marker)
        });

        if let Some(marker) = matched {
            let prefix_end = cursor + marker.len();
            result.push_str(&input[cursor..prefix_end]);

            // Preserve whitespace immediately following `:` or `=` markers.
            let mut val_start = prefix_end;
            while val_start < bytes.len() && bytes[val_start] == b' ' {
                result.push(' ');
                val_start += 1;
            }
            // If `authorization:` is followed by `Bearer `, preserve `Bearer ` too.
            if marker.eq_ignore_ascii_case("authorization:") {
                let after = &input[val_start..];
                if after.len() >= 7
                    && after.is_char_boundary(7)
                    && after[..7].eq_ignore_ascii_case("bearer ")
                {
                    result.push_str(&input[val_start..val_start + 7]);
                    val_start += 7;
                }
            }
            let mut val_end = val_start;
            while val_end < bytes.len()
                && !matches!(
                    bytes[val_end],
                    b' ' | b'\t' | b'\r' | b'\n' | b',' | b';' | b'"' | b'\'' | b')' | b']' | b'}'
                )
            {
                val_end += 1;
            }
            if val_end > val_start {
                result.push_str("[REDACTED]");
                cursor = val_end;
            } else {
                cursor = val_start;
            }
        } else {
            let ch = rest.chars().next().unwrap();
            result.push(ch);
            cursor += ch.len_utf8();
        }
    }
    result
}

fn redact_prefixed_tokens(input: &str) -> String {
    const PREFIXES: &[&str] = &[
        "sk-ant-", "sk-proj-", "sk-or-", "sk-", "ghp_", "gho_", "AIza",
    ];
    const MIN_SUFFIX_LEN: usize = 8;

    let mut result = String::with_capacity(input.len());
    let mut cursor = 0;
    let bytes = input.as_bytes();

    while cursor < input.len() {
        let rest = &input[cursor..];
        let at_word_boundary =
            cursor == 0 || !bytes[cursor - 1].is_ascii_alphanumeric() && bytes[cursor - 1] != b'_';

        let matched = if at_word_boundary {
            PREFIXES.iter().find(|prefix| rest.starts_with(**prefix))
        } else {
            None
        };

        if let Some(prefix) = matched {
            let mut end = cursor + prefix.len();
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'-' | b'_' | b'.'))
            {
                end += 1;
            }
            if end - (cursor + prefix.len()) >= MIN_SUFFIX_LEN {
                result.push_str("[REDACTED]");
                cursor = end;
                continue;
            }
        }

        let ch = rest.chars().next().unwrap();
        result.push(ch);
        cursor += ch.len_utf8();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_scrubbed_and_safe_text_stays() {
        let dirty = "auth failed: Authorization: Bearer sk-proj-abcd1234567890, x-api-key: sk-ant-xyz987654321, OPENAI_API_KEY=mysecretvalue123, ANTHROPIC_API_KEY not set";
        let clean = redact_secrets(dirty);
        assert!(!clean.contains("sk-proj-"));
        assert!(!clean.contains("sk-ant-"));
        assert!(!clean.contains("mysecretvalue123"));
        assert!(clean.contains("[REDACTED]"));
        assert!(clean.contains("ANTHROPIC_API_KEY not set"));
    }
}
