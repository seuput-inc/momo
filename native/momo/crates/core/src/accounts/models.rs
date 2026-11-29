//! Curated model catalogs seeded onto newly registered accounts per [`BackendId`].

use crate::agent::types::{BackendId, DirectApiProvider, ProviderCliKind};

use super::types::AccountModelDescriptor;

/// Returns curated models for `backend` so newly added accounts immediately expose selectable models.
pub fn curated_models_for(backend: BackendId) -> Vec<AccountModelDescriptor> {
    match backend {
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode) => vec![
            model(
                "claude-opus-4-6",
                "Claude Opus 4.6",
                "anthropic",
                None,
                true,
                Some(1_000_000),
            ),
            model(
                "claude-sonnet-4-6",
                "Claude Sonnet 4.6",
                "anthropic",
                None,
                true,
                Some(1_000_000),
            ),
            model(
                "claude-haiku-4-5",
                "Claude Haiku 4.5",
                "anthropic",
                None,
                true,
                Some(200_000),
            ),
        ],
        BackendId::ProviderCli(ProviderCliKind::Codex) => vec![
            model(
                "gpt-5.4",
                "GPT-5.4",
                "openai-codex",
                None,
                true,
                Some(272_000),
            ),
            model(
                "gpt-5.3-codex",
                "GPT-5.3 Codex",
                "openai-codex",
                None,
                true,
                Some(272_000),
            ),
            model("o3", "o3", "openai-codex", None, true, Some(200_000)),
        ],
        BackendId::ProviderCli(ProviderCliKind::Antigravity) => vec![
            model(
                "gemini-2.5-pro",
                "Gemini 2.5 Pro",
                "google",
                None,
                true,
                Some(1_048_576),
            ),
            model(
                "gemini-2.5-flash",
                "Gemini 2.5 Flash",
                "google",
                None,
                true,
                Some(1_048_576),
            ),
        ],
        BackendId::ProviderCli(ProviderCliKind::GenericPty) => Vec::new(),
        BackendId::DirectApi(DirectApiProvider::Anthropic) => vec![
            model(
                "claude-opus-4-6",
                "Claude Opus 4.6",
                "anthropic",
                None,
                true,
                Some(1_000_000),
            ),
            model(
                "claude-sonnet-4-6",
                "Claude Sonnet 4.6",
                "anthropic",
                None,
                true,
                Some(1_000_000),
            ),
            model(
                "claude-haiku-4-5",
                "Claude Haiku 4.5",
                "anthropic",
                None,
                true,
                Some(200_000),
            ),
        ],
        BackendId::DirectApi(DirectApiProvider::OpenAi) => vec![
            model("gpt-5.4", "GPT-5.4", "openai", None, true, Some(272_000)),
            model("gpt-4.1", "GPT-4.1", "openai", None, false, Some(1_047_576)),
            model("o3", "o3", "openai", None, true, Some(200_000)),
            model("o4-mini", "o4-mini", "openai", None, true, Some(200_000)),
        ],
        BackendId::DirectApi(DirectApiProvider::Google) => vec![
            model(
                "gemini-2.5-pro",
                "Gemini 2.5 Pro",
                "google",
                None,
                true,
                Some(1_048_576),
            ),
            model(
                "gemini-2.5-flash",
                "Gemini 2.5 Flash",
                "google",
                None,
                true,
                Some(1_048_576),
            ),
            model(
                "gemini-2.5-flash-lite",
                "Gemini 2.5 Flash-Lite",
                "google",
                None,
                false,
                Some(1_048_576),
            ),
        ],
        BackendId::DirectApi(DirectApiProvider::OpenRouter) => vec![
            model(
                "anthropic/claude-sonnet-4.6",
                "Claude Sonnet 4.6",
                "openrouter",
                Some("anthropic"),
                true,
                Some(1_000_000),
            ),
            model(
                "openai/gpt-5.4",
                "GPT-5.4",
                "openrouter",
                Some("openai"),
                true,
                Some(272_000),
            ),
            model(
                "google/gemini-2.5-pro",
                "Gemini 2.5 Pro",
                "openrouter",
                Some("google"),
                true,
                Some(1_048_576),
            ),
        ],
        BackendId::DirectApi(DirectApiProvider::OpenAiCompatible) => vec![model(
            "default",
            "Default Model",
            "openai_compatible",
            None,
            false,
            None,
        )],
        BackendId::Omp => vec![
            model("@default", "OMP Default Model", "omp", None, true, None),
            model(
                "anthropic/claude-sonnet-4-6",
                "Claude Sonnet 4.6",
                "omp",
                Some("anthropic"),
                true,
                Some(200_000),
            ),
            model(
                "anthropic/claude-opus-4-6",
                "Claude Opus 4.6",
                "omp",
                Some("anthropic"),
                true,
                Some(200_000),
            ),
            model(
                "openai/gpt-5.4",
                "GPT-5.4",
                "omp",
                Some("openai"),
                true,
                Some(272_000),
            ),
            model(
                "google/gemini-2.5-pro",
                "Gemini 2.5 Pro",
                "omp",
                Some("google"),
                true,
                Some(1_048_576),
            ),
        ],
    }
}

fn model(
    id: &str,
    name: &str,
    provider: &str,
    sub_provider: Option<&str>,
    reasoning: bool,
    context_window: Option<u64>,
) -> AccountModelDescriptor {
    AccountModelDescriptor {
        id: id.to_owned(),
        name: name.to_owned(),
        provider: provider.to_owned(),
        sub_provider: sub_provider.map(str::to_owned),
        reasoning,
        context_window,
    }
}
