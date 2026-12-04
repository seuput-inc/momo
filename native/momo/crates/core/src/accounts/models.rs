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
        aliases: Vec::new(),
    }
}

/// Reasoning efforts in ladder order, the order a collapsed family lists its levels in.
const EFFORT_LADDER: [&str; 9] = [
    "off", "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];

fn ladder_rank(level: &str) -> usize {
    EFFORT_LADDER
        .iter()
        .position(|known| *known == level)
        .unwrap_or(EFFORT_LADDER.len())
}

/// The family id and level of a row the catalog tagged as one effort of a family: its only effort is the suffix of
/// its id (`gemini-4-neon-high`, `["high"]` → `gemini-4-neon`, `high`).
fn effort_variant_parts(model: &AccountModelDescriptor) -> Option<(&str, &str)> {
    let [level] = model.reasoning_efforts.as_slice() else {
        return None;
    };
    let family = model.id.strip_suffix(level.as_str())?.strip_suffix('-')?;
    (!family.is_empty()).then_some((family, level.as_str()))
}

/// Antigravity lists one row per reasoning effort of a model (`gemini-4-neon-high` "Gemini 4 Neon (High)",
/// `gemini-4-neon-low`, …) beside the family its ACP `model` selector names. Those rows, tagged with their one effort,
/// become a single family row carrying every level in ladder order, so a picker lists the model once and the effort
/// is chosen on its own. agy takes the family with `--effort` (`agy --model gemini-4-neon --effort high`, the same
/// pair its ACP `model` and `thought_level` selectors set), so the family id is what a turn sends.
/// `family_names` are the selector's display names; without one the name loses its `(Level)` suffix.
pub(super) fn collapse_effort_variants(
    models: Vec<AccountModelDescriptor>,
    family_names: &[(String, String)],
) -> Vec<AccountModelDescriptor> {
    let mut out: Vec<AccountModelDescriptor> = Vec::with_capacity(models.len());
    let mut families = Vec::new();
    for model in models {
        let Some((family, level)) = effort_variant_parts(&model) else {
            out.push(model);
            continue;
        };
        let (family, level) = (family.to_owned(), level.to_owned());
        let at = match out
            .iter()
            .position(|row| row.id == family && row.sub_provider == model.sub_provider)
        {
            Some(at) => at,
            None => {
                let name = family_names
                    .iter()
                    .find(|(id, _)| *id == family)
                    .map(|(_, name)| name.clone())
                    .unwrap_or_else(|| {
                        model
                            .name
                            .strip_suffix(')')
                            .and_then(|rest| rest.rsplit_once(" ("))
                            .map_or_else(|| model.name.clone(), |(base, _)| base.to_owned())
                    });
                out.push(AccountModelDescriptor {
                    id: family,
                    name,
                    reasoning_efforts: Vec::new(),
                    ..model.clone()
                });
                out.len() - 1
            }
        };
        let row = &mut out[at];
        if !row.reasoning_efforts.contains(&level) {
            row.reasoning_efforts.push(level);
        }
        row.reasoning = true;
        row.context_window = row.context_window.or(model.context_window);
        families.push(at);
    }
    for at in families {
        out[at]
            .reasoning_efforts
            .sort_by_key(|level| ladder_rank(level));
    }
    out
}

/// The family row and effort a model id saved before its catalog collapsed (`gemini-4-neon-high`) stands for:
/// a row whose id plus `-<level>` is the saved id and which offers that level. `None` for an id the catalog lists.
pub fn effort_variant_of<'a>(
    models: &'a [AccountModelDescriptor],
    id: &str,
) -> Option<(&'a AccountModelDescriptor, &'a str)> {
    if models.iter().any(|model| model.answers_to(id)) {
        return None;
    }
    models.iter().find_map(|model| {
        let level = id.strip_prefix(model.id.as_str())?.strip_prefix('-')?;
        model
            .reasoning_efforts
            .iter()
            .find(|known| *known == level)
            .map(|known| (model, known.as_str()))
    })
}

/// The model id Claude Code's recommended alias row takes (`claude --model default`).
const CLAUDE_DEFAULT_ALIAS: &str = "default";

/// The label Claude Code gives its `default` alias ("Default (recommended)"): no model's name.
pub(super) fn is_alias_label(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    name == "default" || name.starts_with("default (")
}

/// A Claude model's name from its id, as Claude Code spells it: `claude-opus-5-5` → "Opus 5.5",
/// `claude-haiku-4-5-20251001` → "Haiku 4.5". `None` for an alias (`default`, `opus`) or another id.
pub(super) fn claude_name_from_id(id: &str) -> Option<String> {
    let mut parts = id.strip_prefix("claude-")?.split('-');
    let family = parts.next()?;
    let mut letters = family.chars();
    let first = letters.next()?;
    if !family.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let version: Vec<&str> = parts
        .filter(|part| !(part.len() == 8 && part.chars().all(|c| c.is_ascii_digit())))
        .collect();
    if version.is_empty()
        || !version.iter().all(|part| {
            !part.is_empty() && part.len() <= 2 && part.chars().all(|c| c.is_ascii_digit())
        })
    {
        return None;
    }
    Some(format!(
        "{}{} {}",
        first.to_ascii_uppercase(),
        letters.as_str(),
        version.join(".")
    ))
}

/// The model an alias row's description names before its tagline ("Opus 5.5 · Most capable for complex work").
pub(super) fn model_name_from_description(description: &str) -> Option<String> {
    let (name, _) = [" · ", " — ", " – ", " - "]
        .iter()
        .find_map(|separator| description.split_once(separator))?;
    let name = name.trim();
    (!name.is_empty() && name.chars().count() <= 40 && !is_alias_label(name))
        .then(|| name.to_owned())
}

/// Settles the rows a catalog listed under an alias (`aliases[i]`; Claude Code's `default`, "Default (recommended)",
/// already named as its model by the caller): one whose model another row lists (the same id, or the same name for
/// a CLI that reports no resolved id) is dropped, so the model shows once under its own name with its own row; an
/// alias that is the only row of its model stays, runnable under its own id.
pub(super) fn settle_alias_rows(
    mut models: Vec<AccountModelDescriptor>,
    aliases: &[bool],
) -> Vec<AccountModelDescriptor> {
    let mut dropped = vec![false; models.len()];
    for i in (0..models.len()).filter(|&i| aliases.get(i) == Some(&true)) {
        let name = models[i].name.to_lowercase();
        let Some(at) = (0..models.len()).find(|&j| {
            aliases.get(j) != Some(&true)
                && models[j].sub_provider == models[i].sub_provider
                && (models[j].id == models[i].id || models[j].name.to_lowercase() == name)
        }) else {
            continue;
        };
        // The model's own row stays; an id saved on the alias (`default`) still finds it.
        dropped[i] = true;
        let ids: Vec<String> = std::iter::once(models[i].id.clone())
            .chain(models[i].aliases.clone())
            .collect();
        for id in ids {
            if id != models[at].id && !models[at].aliases.contains(&id) {
                models[at].aliases.push(id);
            }
        }
    }
    models
        .into_iter()
        .zip(dropped)
        .filter_map(|(m, dropped)| (!dropped).then_some(m))
        .collect()
}

/// A Claude Code catalog stored before aliases were settled: its "Default (recommended)" row takes the name its id
/// spells, and is dropped where the catalog also lists that model.
pub(super) fn settle_stored_claude_aliases(
    models: Vec<AccountModelDescriptor>,
) -> Vec<AccountModelDescriptor> {
    let aliases: Vec<bool> = models.iter().map(|m| is_alias_label(&m.name)).collect();
    let models = models
        .into_iter()
        .map(|mut m| {
            if is_alias_label(&m.name) {
                // Stored before aliases were kept: the row was Claude Code's `default`, whatever id it resolved to.
                if m.id != CLAUDE_DEFAULT_ALIAS
                    && !m.aliases.iter().any(|a| a == CLAUDE_DEFAULT_ALIAS)
                {
                    m.aliases.push(CLAUDE_DEFAULT_ALIAS.to_owned());
                }
                if let Some(name) = claude_name_from_id(&m.id) {
                    m.name = name;
                }
            }
            m
        })
        .collect();
    settle_alias_rows(models, &aliases)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn tagged(id: &str, name: &str, efforts: &[&str]) -> AccountModelDescriptor {
        AccountModelDescriptor {
            reasoning_efforts: efforts.iter().map(|e| (*e).to_owned()).collect(),
            ..model(id, name, "google", None, !efforts.is_empty(), None)
        }
    }

    /// A catalog stored before the collapse (one row per effort, each tagged with its level) loads as families.
    #[test]
    fn stored_effort_rows_collapse_in_ladder_order_without_family_names() {
        let stored = vec![
            tagged(
                "gemini-4-hydrogen-xhigh",
                "Gemini 4 Hydrogen (XHigh)",
                &["xhigh"],
            ),
            tagged("gemini-4-hydrogen-low", "Gemini 4 Hydrogen (Low)", &["low"]),
            tagged(
                "gemini-4-hydrogen-high",
                "Gemini 4 Hydrogen (High)",
                &["high"],
            ),
            tagged("gemini-pro-orchestrator-argon", "Orchestrator (Argon)", &[]),
            tagged(
                "gemini-4-hydrogen-medium",
                "Gemini 4 Hydrogen (Medium)",
                &["medium"],
            ),
            // One effort that is not its id's suffix: a model of its own with one level.
            tagged("claude-next", "Claude Next", &["high"]),
        ];
        let collapsed = collapse_effort_variants(stored, &[]);
        assert_eq!(
            collapsed,
            [
                tagged(
                    "gemini-4-hydrogen",
                    "Gemini 4 Hydrogen",
                    &["low", "medium", "high", "xhigh"]
                ),
                tagged("gemini-pro-orchestrator-argon", "Orchestrator (Argon)", &[]),
                tagged("claude-next", "Claude Next", &["high"]),
            ]
        );
        // Collapsing again changes nothing, so a loaded catalog is rewritten once.
        assert_eq!(collapse_effort_variants(collapsed.clone(), &[]), collapsed);
    }

    #[test]
    fn claude_names_come_from_ids_and_descriptions_never_from_the_alias_label() {
        assert_eq!(
            claude_name_from_id("claude-opus-5-5").as_deref(),
            Some("Opus 5.5")
        );
        assert_eq!(
            claude_name_from_id("claude-haiku-4-5-20251001").as_deref(),
            Some("Haiku 4.5")
        );
        assert_eq!(
            claude_name_from_id("claude-sonnet-5").as_deref(),
            Some("Sonnet 5")
        );
        assert_eq!(claude_name_from_id("default"), None);
        assert_eq!(claude_name_from_id("opus"), None);
        assert_eq!(claude_name_from_id("claude-next"), None);
        assert_eq!(
            model_name_from_description("Opus 5.5 · Most capable for complex work").as_deref(),
            Some("Opus 5.5")
        );
        assert_eq!(
            model_name_from_description("Sonnet 5.5 — Efficient").as_deref(),
            Some("Sonnet 5.5")
        );
        assert_eq!(
            model_name_from_description("Use the recommended model"),
            None
        );
        assert_eq!(model_name_from_description("Default · Recommended"), None);
        assert!(is_alias_label("Default (recommended)"));
        assert!(is_alias_label("default"));
        assert!(!is_alias_label("Default Model Pro"));
    }

    /// A Claude Code catalog stored with its alias row loads as the model's own rows, without a second Opus 5.5.
    #[test]
    fn a_stored_claude_alias_row_takes_its_model_name_and_leaves_no_duplicate() {
        let claude = |id: &str, name: &str| model(id, name, "anthropic", None, true, None);
        let stored = vec![
            claude("claude-opus-5-5", "Default (recommended)"),
            claude("claude-opus-5-5", "Opus 5.5"),
            claude("claude-sonnet-5-5", "Sonnet 5.5"),
        ];
        // The row it resolved to answers to `default` again: a chat or role saved on it keeps its model.
        let defaulted = |id: &str, name: &str| AccountModelDescriptor {
            aliases: vec!["default".to_owned()],
            ..claude(id, name)
        };
        let settled = settle_stored_claude_aliases(stored);
        assert_eq!(
            settled,
            [
                defaulted("claude-opus-5-5", "Opus 5.5"),
                claude("claude-sonnet-5-5", "Sonnet 5.5")
            ]
        );
        assert!(settled[0].answers_to("default"));
        assert_eq!(settle_stored_claude_aliases(settled.clone()), settled);
        // The alias alone: named by its id; an id that names no model keeps its label.
        assert_eq!(
            settle_stored_claude_aliases(vec![claude("claude-opus-5-5", "Default (recommended)")]),
            [defaulted("claude-opus-5-5", "Opus 5.5")]
        );
        assert_eq!(
            settle_stored_claude_aliases(vec![claude("default", "Default (recommended)")]),
            [claude("default", "Default (recommended)")]
        );
    }

    #[test]
    fn a_saved_effort_row_id_names_its_family_and_level() {
        let catalog = vec![
            tagged(
                "gemini-4-neon",
                "Gemini 4 Neon",
                &["low", "medium", "high", "xhigh"],
            ),
            tagged(
                "gemini-4-carbon",
                "Gemini 4 Carbon",
                &["low", "medium", "high"],
            ),
            tagged("gemini-pro-orchestrator", "Orchestrator (Carbon)", &[]),
        ];
        let resolve = |id: &str| {
            effort_variant_of(&catalog, id).map(|(family, level)| (family.id.as_str(), level))
        };
        assert_eq!(
            resolve("gemini-4-neon-high"),
            Some(("gemini-4-neon", "high"))
        );
        assert_eq!(
            resolve("gemini-4-carbon-low"),
            Some(("gemini-4-carbon", "low"))
        );
        // A level the family does not offer, a listed id and a different model stay as they are.
        assert_eq!(resolve("gemini-4-carbon-xhigh"), None);
        assert_eq!(resolve("gemini-4-neon"), None);
        assert_eq!(resolve("gemini-pro-orchestrator-neon"), None);
        assert_eq!(resolve("gemini-4-neon-fast"), None);
    }
}
