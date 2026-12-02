//! Curated model catalogs seeded onto newly registered accounts per [`BackendId`].

use crate::agent::types::{BackendId, DirectApiProvider, ProviderCliKind};

use super::types::AccountModelDescriptor;

// Metadata for chat IDs in the original OpenAI seed. Only a live listing decides membership.
const OPENAI_CHAT_METADATA: [(&str, &str, bool, u64); 4] = [
    ("gpt-5.4", "GPT-5.4", true, 272_000),
    ("gpt-4.1", "GPT-4.1", false, 1_047_576),
    ("o3", "o3", true, 200_000),
    ("o4-mini", "o4-mini", true, 200_000),
];

fn openai_model((id, name, reasoning, window): (&str, &str, bool, u64)) -> AccountModelDescriptor {
    model(id, name, "openai", None, reasoning, Some(window))
}

pub(super) fn known_openai_model(id: &str) -> Option<AccountModelDescriptor> {
    OPENAI_CHAT_METADATA
        .iter()
        .copied()
        .find(|entry| entry.0 == id)
        .map(openai_model)
}

/// A single usable row while the provider is unreachable on first registration.
pub fn curated_models_for(backend: BackendId) -> Vec<AccountModelDescriptor> {
    let seed = match backend {
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode)
        | BackendId::DirectApi(DirectApiProvider::Anthropic) => model(
            "claude-opus-5-5",
            "Claude Opus 5.5",
            "anthropic",
            None,
            true,
            None,
        ),
        BackendId::ProviderCli(ProviderCliKind::Codex) => AccountModelDescriptor {
            service_tiers: Some(vec!["priority".into()]),
            ..model(
                "gpt-6.2-sol",
                "GPT-6.2 Sol",
                "openai-codex",
                None,
                true,
                None,
            )
        },
        BackendId::ProviderCli(ProviderCliKind::Antigravity)
        | BackendId::DirectApi(DirectApiProvider::Google) => model(
            "gemini-2.5-pro",
            "Gemini 2.5 Pro",
            "google",
            None,
            true,
            None,
        ),
        BackendId::DirectApi(DirectApiProvider::OpenAi) => openai_model(OPENAI_CHAT_METADATA[0]),
        BackendId::DirectApi(DirectApiProvider::OpenRouter) => model(
            "anthropic/claude-sonnet-4.6",
            "Claude Sonnet 4.6",
            "openrouter",
            Some("anthropic"),
            true,
            None,
        ),
        BackendId::DirectApi(DirectApiProvider::OpenAiCompatible) => model(
            "default",
            "Default Model",
            "openai_compatible",
            None,
            false,
            None,
        ),
        BackendId::Omp => model(
            "claude-sonnet-4-6",
            "Claude Sonnet 4.6",
            "anthropic",
            Some("anthropic"),
            true,
            None,
        ),
        BackendId::ProviderCli(ProviderCliKind::GenericPty) => return Vec::new(),
    };
    vec![seed]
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
        reasoning_efforts: Vec::new(),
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
