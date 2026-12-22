//! Curated model catalogs seeded onto newly registered accounts per [`BackendId`].

use std::{fs, path::Path};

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

/// A usable seed while the provider is unreachable, if its model ids are known.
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
        // Only the configured endpoint knows which models it serves.
        BackendId::DirectApi(DirectApiProvider::OpenAiCompatible) => return Vec::new(),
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

pub fn ladder_rank(level: &str) -> usize {
    EFFORT_LADDER
        .iter()
        .position(|known| *known == level)
        .unwrap_or(EFFORT_LADDER.len())
}

/// Match the pickers: Off is a legacy setting, not a second adjustable effort.
pub fn supports_auto(levels: &[impl AsRef<str>]) -> bool {
    let mut concrete = levels
        .iter()
        .map(AsRef::as_ref)
        .filter(|l| !matches!(*l, "" | "auto" | "off"));
    concrete
        .next()
        .is_some_and(|first| concrete.any(|other| other != first))
}

/// Stock RPC offers off alongside the model's reported efforts; only adjustable models get a role picker.
pub(super) fn omp_picker_efforts(levels: &mut Vec<String>) {
    levels.retain(|level| !level.is_empty() && level != "auto" && level != "off");
    if supports_auto(levels) {
        levels.insert(0, "off".into());
    }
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
    // Some agy snapshots list just the Neon family without thought_level options.
    // Its ACP selector offers these four levels (see the agy session/new fixture in live.rs).
    // Never expand a narrower advertised set or infer support for unrelated models.
    for row in &mut out {
        if row.id == "gemini-4-neon" && row.reasoning_efforts.is_empty() {
            row.reasoning_efforts = ["low", "medium", "high", "xhigh"]
                .map(String::from)
                .to_vec();
            row.reasoning = true;
        }
    }
    out
}

/// The family row and effort a model id saved before its catalog collapsed (`gemini-4-neon-high`) stands for:
/// a row whose id plus `-<level>` is the saved id and which offers that level. `None` for an id the catalog lists.
pub fn effort_variant_of<'a>(
    models: &'a [AccountModelDescriptor],
    id: &str,
) -> Option<(&'a AccountModelDescriptor, &'a str)> {
    effort_variant_on(models, id, None)
}

pub(super) fn effort_variant_on<'a>(
    models: &'a [AccountModelDescriptor],
    id: &str,
    sub_provider: Option<&str>,
) -> Option<(&'a AccountModelDescriptor, &'a str)> {
    let mut rows = models
        .iter()
        .filter(|model| sub_provider.is_none() || model.sub_provider.as_deref() == sub_provider);
    if rows.clone().any(|model| model.answers_to(id)) {
        return None;
    }
    rows.find_map(|model| {
        let level = id.strip_prefix(model.id.as_str())?.strip_prefix('-')?;
        model
            .reasoning_efforts
            .iter()
            .find(|known| *known == level)
            .map(|known| (model, known.as_str()))
    })
}

pub(super) fn placeholder(value: &str) -> bool {
    crate::agent::concrete_model(value).is_none()
}

pub fn is_default_alias(id: &str) -> bool {
    crate::fs::order::js_trim(id).eq_ignore_ascii_case(CLAUDE_DEFAULT_ALIAS)
}

/// Only Claude Code's bare alias can name a specific catalog row.
pub fn claude_default(
    backend: BackendId,
    rows: &[AccountModelDescriptor],
) -> Option<&AccountModelDescriptor> {
    if backend != BackendId::ProviderCli(ProviderCliKind::ClaudeCode) {
        return None;
    }
    rows.iter()
        .find(|row| !placeholder(&row.id) && row.aliases.iter().any(|a| is_default_alias(a)))
}

/// Run after settling provider aliases so a real model keeps its capabilities and lookup aliases.
pub(super) fn clean_catalog(backend: BackendId, rows: &mut Vec<AccountModelDescriptor>) -> bool {
    let claude = backend == BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
    let before = rows.len();
    let mut changed = false;
    rows.retain_mut(|row| {
        if placeholder(&row.id) {
            return false;
        }
        if placeholder(&row.name) {
            row.name.clone_from(&row.id);
            changed = true;
        }
        let count = row.aliases.len();
        row.aliases
            .retain(|id| !placeholder(id) || (claude && is_default_alias(id)));
        changed |= count != row.aliases.len();
        true
    });
    changed || rows.len() != before
}

/// The model id Claude Code's recommended alias row takes (`claude --model default`).
const CLAUDE_DEFAULT_ALIAS: &str = "default";

/// The label Claude Code gives its `default` alias ("Default (recommended)"): no model's name.
pub(super) fn is_alias_label(name: &str) -> bool {
    placeholder(name) && name.trim().to_ascii_lowercase().starts_with("default")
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

/// The model an alias row's description names before its tagline ("Opus 5.5 · Most capable for complex work"), or
/// the one it says the alias currently is ("Use the default model (currently Opus 5.5) · $4/$20 per Mtok").
pub(super) fn model_name_from_description(description: &str) -> Option<String> {
    if let Some((_, rest)) = description.split_once("(currently ")
        && let Some((name, _)) = rest.split_once(')')
    {
        let name = name.trim();
        return (!name.is_empty() && name.chars().count() <= 40 && !is_alias_label(name))
            .then(|| name.to_owned());
    }
    let (name, _) = [" · ", " — ", " – ", " - "]
        .iter()
        .find_map(|separator| description.split_once(separator))?;
    let name = name.trim();
    (!name.is_empty() && name.chars().count() <= 40 && !is_alias_label(name))
        .then(|| name.to_owned())
}

/// Whether a model name carries its version ("Opus 5.5", "Haiku 4.5"), not only its family ("Opus").
pub(super) fn names_a_version(name: &str) -> bool {
    name.chars().any(|c| c.is_ascii_digit())
}

/// The name a Claude Code row shows. Claude Code names a row by its family alone ("Opus", "Fable") when it answers
/// from its built-in list (its server catalog unreachable, as a headless probe often is), and its `default` alias
/// "Default (recommended)"; the version is then only in the resolved id (`claude-opus-5-5`) and the description
/// ("Opus 5.5 · Best for everyday, complex tasks"). Such a row takes the name its id spells, else the description's
/// when that names the same family with a version. A name that already carries a version stays as it is.
pub(super) fn claude_row_name(name: &str, id: &str, description: Option<&str>) -> Option<String> {
    if names_a_version(name) && !is_alias_label(name) {
        return None;
    }
    claude_name_from_id(id).or_else(|| {
        let named = model_name_from_description(description?)?;
        // The same family with its version right after it ("Opus" → "Opus 5.5", not "Work" → "Work with 1M context").
        let family = format!("{} ", name.trim().to_lowercase());
        let same_family = named
            .to_lowercase()
            .strip_prefix(&family)
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
        (names_a_version(&named) && (is_alias_label(name) || same_family)).then_some(named)
    })
}

/// Whether `id` is a concrete Claude model id (`claude-opus-5-5`, `claude-haiku-4-5-20251001`), not one of Claude Code's
/// bare aliases (`default`, `opus`) that names whatever model it currently resolves to.
fn is_concrete_claude_id(id: &str) -> bool {
    id.starts_with("claude-")
}

/// `other` folded into `kept`, the row of the same model: `kept` answers to every id `other` took, takes its
/// versioned name when its own has none, and keeps every capability either reported (efforts, Fast and other service
/// tiers, context window, reasoning). A capability `kept` did not report (`None`, no efforts) is `other`'s; two reports
/// are joined.
fn absorb(kept: &mut AccountModelDescriptor, other: AccountModelDescriptor) {
    for id in std::iter::once(other.id).chain(other.aliases) {
        if id != kept.id && !kept.aliases.contains(&id) {
            kept.aliases.push(id);
        }
    }
    if !names_a_version(&kept.name) && names_a_version(&other.name) {
        kept.name = other.name;
    }
    kept.reasoning |= other.reasoning;
    for level in other.reasoning_efforts {
        if !kept.reasoning_efforts.contains(&level) {
            kept.reasoning_efforts.push(level);
        }
    }
    kept.context_window = kept.context_window.or(other.context_window);
    kept.service_tiers = match (kept.service_tiers.take(), other.service_tiers) {
        (Some(mut tiers), Some(more)) => {
            for tier in more {
                if !tiers.contains(&tier) {
                    tiers.push(tier);
                }
            }
            Some(tiers)
        }
        (tiers, more) => tiers.or(more),
    };
}

/// Settles the rows a catalog listed under an alias (`aliases[i]`; Claude Code's `default`, "Default (recommended)",
/// already named as its model by the caller): one whose model another row lists is folded into that row
/// ([`absorb`]), so the model shows once under its own name with its own row and every capability either reported; an
/// alias that is the only row of its model stays, runnable under its own id. The same id is looked for first; the
/// same name only for a CLI that reports no resolved id, never between two concrete ids (`claude-haiku-4-5` and
/// `claude-haiku-4-5-20251001` are both "Haiku 4.5" and both runnable).
pub(super) fn settle_alias_rows(
    mut models: Vec<AccountModelDescriptor>,
    aliases: &[bool],
) -> Vec<AccountModelDescriptor> {
    let mut dropped = vec![false; models.len()];
    for i in (0..models.len()).filter(|&i| aliases.get(i) == Some(&true)) {
        let candidate = |j: usize| {
            aliases.get(j) != Some(&true) && models[j].sub_provider == models[i].sub_provider
        };
        let name = models[i].name.to_lowercase();
        let Some(at) = (0..models.len())
            .find(|&j| candidate(j) && models[j].id == models[i].id)
            .or_else(|| {
                (0..models.len()).find(|&j| {
                    candidate(j)
                        && !(is_concrete_claude_id(&models[i].id)
                            && is_concrete_claude_id(&models[j].id))
                        && models[j].name.to_lowercase() == name
                })
            })
        else {
            continue;
        };
        // The model's own row stays; an id saved on the alias (`default`) still finds it.
        dropped[i] = true;
        let alias = models[i].clone();
        absorb(&mut models[at], alias);
    }
    merge_same_model(
        models
            .into_iter()
            .zip(dropped)
            .filter_map(|(m, dropped)| (!dropped).then_some(m))
            .collect(),
    )
}

/// Rows that run the same model (the same id on the same sub-provider: `opus` and `claude-opus-5-5[1m]` both
/// resolving to `claude-opus-5-5`) become the first one ([`absorb`]). Rows of different ids stay apart whatever their
/// names: Opus 5.5 and Opus 5 are two models.
fn merge_same_model(models: Vec<AccountModelDescriptor>) -> Vec<AccountModelDescriptor> {
    let mut out: Vec<AccountModelDescriptor> = Vec::with_capacity(models.len());
    for model in models {
        match out
            .iter_mut()
            .find(|kept| kept.id == model.id && kept.sub_provider == model.sub_provider)
        {
            Some(kept) => absorb(kept, model),
            None => out.push(model),
        }
    }
    out
}

/// A Claude Code catalog stored by an older Momo: its "Default (recommended)" row (v0.7.3) and its family-only rows
/// ("Opus", "Fable", v0.7.4) take the name their id spells, and the alias row is dropped where the catalog also lists
/// that model, so an update shows the versioned names without waiting for a refresh.
/// Whether a stored Claude Code catalog came from Claude Code's built-in list (Momo v0.7.4 kept its family-only names:
/// "Opus", "Fable"), the one case a load completes it from the account's catalog copy.
/// An older CLI's row kept its bare alias as its id (`opus` "Opus", no description stored): it counts when the
/// account's catalog copy names that alias (`provider_alias_targets`) and the row's name is the family of the alias's
/// target ("Opus" for `claude-opus-5-5`; a custom name such as `ANTHROPIC_DEFAULT_OPUS_MODEL_NAME=Work` is not).
pub(super) fn stored_claude_catalog_is_builtin(
    models: &[AccountModelDescriptor],
    copy: Option<&ClaudeCatalogCopy>,
) -> bool {
    models.iter().any(|m| {
        let ids: Vec<&str> = std::iter::once(m.id.as_str())
            .chain(m.aliases.iter().map(String::as_str))
            .collect();
        is_bare_claude_family(&m.name, &ids, None)
            || copy.is_some_and(|copy| {
                copy.alias_targets.iter().any(|(alias, target)| {
                    alias.eq_ignore_ascii_case(&m.id)
                        && is_bare_claude_family(&m.name, &[target.as_str()], None)
                })
            })
    })
}

/// Whether `name` is a Claude model's family alone, as Claude Code's built-in list names a row ("Opus" for
/// `claude-opus-5-5`): a name with no version that one of the row's ids (`claude-opus-5-5`) or its description
/// ("Opus 5.5 · …") gives a version to. Any other name without a version (a custom model option named "Work") is not.
pub(super) fn is_bare_claude_family(name: &str, ids: &[&str], description: Option<&str>) -> bool {
    let name = name.trim();
    if name.is_empty() || names_a_version(name) || is_alias_label(name) {
        return false;
    }
    // The version follows the family at once ("Opus 5.5"), never a later number ("Work with 1M context").
    let family = format!("{} ", name.to_lowercase());
    let versioned = |full: String| {
        full.to_lowercase()
            .strip_prefix(&family)
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
    };
    ids.iter()
        .any(|id| claude_name_from_id(untagged(id)).is_some_and(versioned))
        || description
            .and_then(model_name_from_description)
            .is_some_and(versioned)
}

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
            }
            if let Some(name) = claude_row_name(&m.name, &m.id, None) {
                m.name = name;
            }
            m
        })
        .collect();
    settle_alias_rows(models, &aliases)
}

/// Claude Code's own copy of the account's server model catalog (`<CLAUDE_CONFIG_DIR>/cache/model-catalog/
/// <org>-<hash>-cc.json`): its models (`catalog.config.models`, each named with its version, "Fable 5.1"), what each
/// bare alias stands for (`provider_alias_targets.<alias>.default`) and when it was fetched (`fetchedAt`, which orders
/// several copies).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ClaudeCatalogCopy {
    pub fetched_at: u64,
    pub stale_at: Option<u64>,
    pub models: Vec<AccountModelDescriptor>,
    pub alias_targets: Vec<(String, String)>,
}

/// Provider catalogs contain large prompt fields we skip. Parsing a bounded slice lets serde
/// skip them in bulk while the registry refreshes, without a per-byte reader loop.
fn read_catalog<T: serde::de::DeserializeOwned>(file: fs::File) -> Option<T> {
    use std::io::Read;
    const LIMIT: u64 = 8 * 1024 * 1024;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > LIMIT as usize {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

/// Reads a [`ClaudeCatalogCopy`]. A model the running CLI is too old for (`min_claude_code_version` above
/// `cli_version`) or a hidden one is left out, and an id listed twice is listed once; a copy that lists no model left
/// is still a copy (the newest one decides, even when it adds nothing). `None` only for a file that is not one.
pub(super) fn claude_cache_models(
    file: std::fs::File,
    cli_version: Option<&str>,
) -> Option<ClaudeCatalogCopy> {
    use serde::Deserialize;
    use serde_json::Value;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Cache {
        #[serde(default)]
        fetched_at: u64,
        stale_at: Option<u64>,
        catalog: Catalog,
    }
    #[derive(Deserialize)]
    struct Catalog {
        config: Config,
    }
    #[derive(Deserialize)]
    struct Config {
        models: Vec<Row>,
        #[serde(default)]
        provider_alias_targets: std::collections::BTreeMap<String, Value>,
    }
    #[derive(Deserialize)]
    struct Row {
        id: String,
        name: String,
        #[serde(default)]
        hidden: bool,
        #[serde(default)]
        disabled: bool,
        min_claude_code_version: Option<String>,
        #[serde(default)]
        runtime: Runtime,
        #[serde(default)]
        fast_mode: Value,
    }
    #[derive(Deserialize, Default)]
    struct Runtime {
        #[serde(default)]
        effort_levels: Vec<String>,
        max_input_tokens: Option<u64>,
    }
    let cache: Cache = read_catalog(file)?;
    let mut models: Vec<AccountModelDescriptor> = Vec::new();
    for m in cache.catalog.config.models {
        if m.hidden
            || m.disabled
            || m.id.trim().is_empty()
            || m.name.trim().is_empty()
            || version_above(m.min_claude_code_version.as_deref(), cli_version)
            || models.iter().any(|known| known.id == m.id)
        {
            continue;
        }
        // `fast_mode` is a toggle when present; `false`, or one that says it is unsupported or off, is no Fast.
        let fast = match &m.fast_mode {
            Value::Null => None,
            Value::Bool(on) => Some(*on),
            Value::Object(o) => Some(
                o.get("supported") != Some(&Value::Bool(false))
                    && o.get("enabled") != Some(&Value::Bool(false)),
            ),
            _ => None,
        };
        models.push(AccountModelDescriptor {
            reasoning_efforts: m.runtime.effort_levels.clone(),
            service_tiers: fast.map(|on| if on { vec!["fast".to_owned()] } else { vec![] }),
            ..model(
                &m.id,
                &m.name,
                "anthropic",
                None,
                !m.runtime.effort_levels.is_empty(),
                m.runtime.max_input_tokens,
            )
        });
    }
    let alias_targets = cache
        .catalog
        .config
        .provider_alias_targets
        .into_iter()
        .filter_map(|(alias, target)| Some((alias, target["default"].as_str()?.to_owned())))
        .collect();
    Some(ClaudeCatalogCopy {
        fetched_at: cache.fetched_at,
        stale_at: cache.stale_at,
        models,
        alias_targets,
    })
}

/// Whether dotted version `needed` is above `have` (`2.1.290` > `2.1.280`). Unknown on either side is not above.
fn version_above(needed: Option<&str>, have: Option<&str>) -> bool {
    let parts =
        |v: &str| -> Option<Vec<u64>> { v.trim().split('.').map(|p| p.parse().ok()).collect() };
    match (needed.and_then(parts), have.and_then(parts)) {
        (Some(needed), Some(have)) => needed > have,
        _ => false,
    }
}

/// An id without its context-size tag (`claude-fable-5-2[1m]` → `claude-fable-5-2`).
fn untagged(id: &str) -> &str {
    id.split_once('[').map_or(id, |(base, _)| base)
}

/// A catalog Claude Code answered from its built-in list (family names, no older versions), completed from the
/// account's newest catalog copy ([`ClaudeCatalogCopy`]). Each model of the copy either completes the live row that
/// runs it or is appended after the live rows, in the copy's order:
/// - a row that answers to its id (or to it with a context-size tag, `claude-fable-5-2[1m]`) takes its versioned name
///   when it has none and its context window when it reported none;
/// - a row under a bare alias (`opus`, from a CLI that reports no resolved id) named its family ("Opus") or its very
///   name, that the copy maps to it (`provider_alias_targets`) or of its very name, becomes its row: the canonical id,
///   the alias kept as an alias; a custom name (`opus` "Work") stays the row it is;
/// - any other model (Fable 5.1, Opus 5, …) is a row of its own.
///
/// A model the copy hides or no longer lists is never added. Only a built-in list is completed: a server catalog is
/// the account's whole list as it is now.
pub(super) fn complete_claude_catalog(
    mut models: Vec<AccountModelDescriptor>,
    copy: &ClaudeCatalogCopy,
) -> Vec<AccountModelDescriptor> {
    let fill = |row: &mut AccountModelDescriptor, known: &AccountModelDescriptor| {
        if !names_a_version(&row.name) {
            row.name.clone_from(&known.name);
        }
        row.context_window = row.context_window.or(known.context_window);
    };
    let mut extra = Vec::new();
    for known in &copy.models {
        if let Some(row) = models
            .iter_mut()
            .find(|m| m.answers_to(&known.id) || untagged(&m.id) == known.id)
        {
            fill(row, known);
            continue;
        }
        let stands_for = |alias: &str| {
            copy.alias_targets
                .iter()
                .any(|(name, target)| name == alias && *target == known.id)
        };
        // A row whose own version differs (the live `opus` is "Opus 5.5", a stale copy still maps it to Opus 5) keeps
        // the alias it runs, and the copy's model gets a row of its own.
        if let Some(row) = models.iter_mut().find(|m| {
            !is_concrete_claude_id(&m.id)
                && (is_bare_claude_family(&m.name, &[known.id.as_str()], None)
                    || m.name.eq_ignore_ascii_case(&known.name))
                && (stands_for(&m.id)
                    || m.aliases.iter().any(|a| stands_for(a))
                    || m.name.eq_ignore_ascii_case(&known.name))
        }) {
            let alias = std::mem::replace(&mut row.id, known.id.clone());
            if !row.aliases.contains(&alias) {
                row.aliases.push(alias);
            }
            fill(row, known);
            continue;
        }
        extra.push(known.clone());
    }
    models.extend(extra);
    merge_same_model(models)
}

fn codex_cache_file(user_data: &Path, home: &Path) -> Option<fs::File> {
    let path =
        super::store::verify_no_symlink_escape(user_data, &home.join("models_cache.json")).ok()?;
    if !fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    fs::File::open(path).ok()
}

/// Compare at the same millisecond precision as accounts.json. Catalog membership still comes
/// from the account's visible model/list response, including its live reasoning and tier metadata.
pub(super) fn codex_cache_newer(user_data: &Path, home: &Path, refreshed_at: Option<u64>) -> bool {
    let Some(stamp) = refreshed_at else {
        return false;
    };
    codex_cache_file(user_data, home)
        .and_then(|file| file.metadata().ok()?.modified().ok())
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .is_some_and(|time| time.as_millis() > u128::from(stamp))
}

/// Codex writes the account's server catalog in its managed CODEX_HOME. Hidden models do not
/// become picker rows and reasoning effort ("ultra") never implies a serving tier.
pub(super) fn codex_cache_models(
    user_data: &Path,
    home: &Path,
) -> Option<Vec<AccountModelDescriptor>> {
    use serde::Deserialize;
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
        supported_reasoning_levels: Vec<serde_json::Value>,
        service_tiers: Option<Vec<Tier>>,
    }
    #[derive(Deserialize)]
    struct Tier {
        id: String,
    }
    let catalog: Catalog = read_catalog(codex_cache_file(user_data, home)?)?;
    let rows: Vec<_> = catalog
        .models
        .into_iter()
        .filter(|m| m.visibility == "list" && !m.slug.trim().is_empty())
        .map(|m| AccountModelDescriptor {
            reasoning_efforts: m
                .supported_reasoning_levels
                .iter()
                .filter_map(|row| row.as_str().or_else(|| row["effort"].as_str()))
                .filter(|level| !matches!(*level, "" | "auto"))
                .map(str::to_owned)
                .collect(),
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

    #[test]
    fn neon_recovers_missing_efforts_without_overriding_advertised_levels() {
        for (levels, expected) in [
            (vec![], vec!["low", "medium", "high", "xhigh"]),
            (vec!["low", "high"], vec!["low", "high"]),
        ] {
            let rows = collapse_effort_variants(
                vec![
                    tagged("gemini-4-neon", "Neon", &levels),
                    tagged("other", "Other", &[]),
                ],
                &[],
            );
            assert!(rows[0].reasoning);
            assert_eq!(rows[0].reasoning_efforts, expected);
            assert!(rows[1].reasoning_efforts.is_empty());
            assert_eq!(
                effort_variant_of(&rows, "gemini-4-neon-high").unwrap().1,
                "high"
            );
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
    fn provider_catalog_rejects_invalid_and_oversized_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.json");
        let read = || read_catalog::<serde_json::Value>(fs::File::open(&path).unwrap());
        fs::write(&path, b"{} trailing").unwrap();
        assert!(read().is_none());
        fs::write(&path, b"{}").unwrap();
        assert_eq!(read(), Some(serde_json::json!({})));
        let mut padded = b"{}".to_vec();
        padded.resize(8 * 1024 * 1024 + 1, b' ');
        fs::write(&path, padded).unwrap();
        assert!(read().is_none());
    }

    /// The catalog copy lists an id once, reads `fast_mode: false` as no Fast and carries each model's input limit.
    #[test]
    fn a_claude_catalog_copy_reads_fast_limits_and_lists_an_id_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("org-hash-cc.json");
        std::fs::write(
            &path,
            serde_json::json!({"fetchedAt": 7, "catalog": {"config": {
                "models": [
                    {"id": "claude-opus-5", "name": "Opus 5", "fast_mode": {"type": "toggle"},
                     "runtime": {"max_input_tokens": 1_000_000, "effort_levels": ["low", "high"]}},
                    {"id": "claude-opus-5", "name": "Opus 5 (again)"},
                    {"id": "claude-sonnet-5", "name": "Sonnet 5", "fast_mode": false},
                    {"id": "claude-haiku-4-5", "name": "Haiku 4.5"},
                    {"id": "claude-next", "name": "Next", "hidden": true},
                    {"id": "claude-retired", "name": "Retired", "disabled": true},
                ],
                "provider_alias_targets": {"opus": {"default": "claude-opus-5-5"}, "odd": {"per_provider": {}}}}}})
            .to_string(),
        )
        .unwrap();
        let copy =
            claude_cache_models(std::fs::File::open(&path).unwrap(), Some("2.1.336")).unwrap();
        assert_eq!(copy.fetched_at, 7);
        assert_eq!(
            copy.alias_targets,
            [("opus".to_owned(), "claude-opus-5-5".to_owned())]
        );
        let names: Vec<&str> = copy.models.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["Opus 5", "Sonnet 5", "Haiku 4.5"]);
        let tiers: Vec<_> = copy
            .models
            .iter()
            .map(|m| m.service_tiers.clone())
            .collect();
        assert_eq!(tiers, [Some(vec!["fast".to_owned()]), Some(vec![]), None]);
        let limits: Vec<_> = copy.models.iter().map(|m| m.context_window).collect();
        assert_eq!(limits, [Some(1_000_000), None, None]);
        assert_eq!(copy.models[0].reasoning_efforts, ["low", "high"]);
        // A copy with no listed model left is still a copy (it decides over older ones).
        std::fs::write(
            &path,
            serde_json::json!({"fetchedAt": 9, "catalog": {"config": {"models": []}}}).to_string(),
        )
        .unwrap();
        let empty = claude_cache_models(std::fs::File::open(&path).unwrap(), None).unwrap();
        assert!(empty.models.is_empty());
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
