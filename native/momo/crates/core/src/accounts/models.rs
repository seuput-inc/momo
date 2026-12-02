//! Curated model catalogs seeded onto newly registered accounts per [`BackendId`].

use crate::agent::types::{BackendId, DirectApiProvider, ProviderCliKind};

use super::types::AccountModelDescriptor;

/// Returns curated models for `backend` so newly added accounts immediately expose selectable models.
pub fn curated_models_for(backend: BackendId) -> Vec<AccountModelDescriptor> {
    match backend {
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode)
        | BackendId::DirectApi(DirectApiProvider::Anthropic) => vec![
            model(
                "claude-opus-4-6",
                "Claude Opus 4.6",
                "anthropic",
                None,
                true,
                Some(1_000_000),
            ),
            model(
                "claude-opus-5-5",
                "Claude Opus 5.5",
                "anthropic",
                None,
                true,
                None,
            ),
            model(
                "claude-opus-5",
                "Claude Opus 5",
                "anthropic",
                None,
                true,
                None,
            ),
            model(
                "claude-opus-4-8",
                "Claude Opus 4.8",
                "anthropic",
                None,
                true,
                None,
            ),
            model(
                "claude-fable-5-2",
                "Claude Fable 5.2",
                "anthropic",
                None,
                true,
                None,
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
            AccountModelDescriptor {
                service_tiers: Some(vec!["priority".into()]),
                ..model(
                    "gpt-6.2-sol",
                    "GPT-6.2 Sol",
                    "openai-codex",
                    None,
                    true,
                    Some(500_000),
                )
            },
            AccountModelDescriptor {
                service_tiers: Some(vec!["priority".into()]),
                ..model(
                    "gpt-6.2-astra",
                    "GPT-6.2 Astra",
                    "openai-codex",
                    None,
                    true,
                    Some(272_000),
                )
            },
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
            model(
                "claude-sonnet-4-6",
                "Claude Sonnet 4.6",
                "anthropic",
                Some("anthropic"),
                true,
                Some(200_000),
            ),
            model(
                "claude-opus-4-6",
                "Claude Opus 4.6",
                "anthropic",
                Some("anthropic"),
                true,
                Some(200_000),
            ),
            model(
                "gpt-5.4",
                "GPT-5.4",
                "openai",
                Some("openai"),
                true,
                Some(272_000),
            ),
            model(
                "gemini-2.5-pro",
                "Gemini 2.5 Pro",
                "google",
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
        service_tiers: None,
        speed_modes: Vec::new(),
    }
}

/// Codex writes the account's server catalog in its managed CODEX_HOME. Hidden models do not
/// become picker rows and reasoning effort ("ultra") never implies a serving tier.
pub(super) fn codex_cache_models(file: std::fs::File) -> Option<Vec<AccountModelDescriptor>> {
    use serde::Deserialize;
    use std::io::{BufReader, Read};
    #[derive(Deserialize)]
    struct Catalog {
        models: Vec<Row>,
    }
    #[derive(Deserialize)]
    struct Row {
        slug: String,
        display_name: String,
        visibility: String,
        context_window: Option<u64>,
        #[serde(default)]
        supported_reasoning_levels: Vec<serde::de::IgnoredAny>,
        service_tiers: Option<Vec<Tier>>,
    }
    #[derive(Deserialize)]
    struct Tier {
        id: String,
    }
    const MAX_BYTES: u64 = 8 * 1024 * 1024;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return None;
    }
    let catalog: Catalog = serde_json::from_reader(BufReader::new(file.take(MAX_BYTES))).ok()?;
    let rows: Vec<_> = catalog
        .models
        .into_iter()
        .filter(|m| m.visibility == "list" && !m.slug.trim().is_empty())
        .map(|m| AccountModelDescriptor {
            service_tiers: m
                .service_tiers
                .map(|tiers| tiers.into_iter().map(|tier| tier.id).collect()),
            ..model(
                &m.slug,
                &m.display_name,
                "openai-codex",
                None,
                !m.supported_reasoning_levels.is_empty(),
                m.context_window,
            )
        })
        .collect();
    (!rows.is_empty()).then_some(rows)
}
