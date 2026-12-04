//! Serving speed (Fast / Ultrafast) for the agent runtime: which backend and model offer which
//! tier, how a selection is clamped when the model changes, and what each backend's wire carries.
//!
//! The canonical selection is [`SpeedMode`] (`standard` / `fast` / `ultrafast`, the names stock
//! omp's `/fast` and `/fast ultra` and Codex's tier catalog use). Support is decided per backend
//! from what the provider itself documents or ships, never assumed:
//!
//! | Backend | Fast | Ultrafast | Wire |
//! | :-- | :-- | :-- | :-- |
//! | Claude Code CLI | Claude models enabled by its catalog or fallback | never | `--fast-mode on` / `off` |
//! | Codex CLI | tiers not reported, or reported with `priority` | reported with `ultrafast` | `serviceTier` on `thread/start`, `thread/resume`, `turn/start`; `-c service_tier=` for `exec` |
//! | Antigravity (`agy`) | never (no speed flag) | never | none |
//! | Direct Anthropic | as Claude Code | never | `speed: "fast"` + `anthropic-beta: fast-mode-2026-02-01` |
//! | Direct OpenAI (Responses) | always (`priority`), unless reported tiers omit it | reported with `ultrafast` | `service_tier` |
//! | Direct OpenRouter | OpenAI- and Google-family upstreams | never | `service_tier: "priority"` |
//! | Direct OpenAI-compatible | reported with `priority` | reported with `ultrafast` | `service_tier` |
//! | Direct Google (Gemini OpenAI-compat endpoint) | never (no tier field on that endpoint) | never | none |
//! | OMP | stock omp decides live per model (`set_fast_mode`, the bridge's `composer.set_ultrafast`) | same | stock |
//!
//! Sources: Claude Code 2.1.334's own fast-mode gate (first party, its model catalog's `fast_mode` flag, else
//! `opus-4-8` / `opus-5` in the id) and its `--fast-mode on|off` flag; Codex 0.173.0's app-server schema
//! (`serviceTier` on the three requests, `Model.serviceTiers`) and bundled catalog (`priority` named "Fast"); stock
//! omp's `pi-ai` `serviceTierFamily` / `shouldSendServiceTier` / `realizesPriorityServiceTier` and the Anthropic
//! `fast-mode-2026-02-01` beta; Orca's session-option "speed" tiers (Standard / Fast / Ultra, a lone Fast tier shown
//! as a Fast mode switch).

use serde::{Deserialize, Serialize};

use super::types::{BackendId, DirectApiProvider, ProviderCliKind, ResumeHandle};

/// Serving speed of a chat or an orchestration role.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum SpeedMode {
    #[default]
    Standard,
    Fast,
    Ultrafast,
}

impl SpeedMode {
    pub const fn is_standard(&self) -> bool {
        matches!(self, Self::Standard)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Fast => "fast",
            Self::Ultrafast => "ultrafast",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "standard" => Some(Self::Standard),
            "fast" => Some(Self::Fast),
            "ultrafast" => Some(Self::Ultrafast),
            _ => None,
        }
    }

    /// The OpenAI-family `service_tier` this mode sends (Codex, OpenAI Responses, OpenAI-compatible relays).
    pub const fn openai_service_tier(self) -> Option<&'static str> {
        match self {
            Self::Standard => None,
            Self::Fast => Some("priority"),
            Self::Ultrafast => Some("ultrafast"),
        }
    }
}

/// The speed tiers one model offers beside Standard.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeedSupport {
    pub fast: bool,
    pub ultrafast: bool,
}

impl SpeedSupport {
    pub const NONE: Self = Self {
        fast: false,
        ultrafast: false,
    };

    pub const fn any(&self) -> bool {
        self.fast || self.ultrafast
    }

    pub const fn offers(&self, mode: SpeedMode) -> bool {
        match mode {
            SpeedMode::Standard => true,
            SpeedMode::Fast => self.fast,
            SpeedMode::Ultrafast => self.ultrafast,
        }
    }

    /// The non-standard modes offered, in ladder order (what a picker lists after Standard).
    pub fn modes(&self) -> Vec<SpeedMode> {
        [SpeedMode::Fast, SpeedMode::Ultrafast]
            .into_iter()
            .filter(|mode| self.offers(*mode))
            .collect()
    }

    /// `mode` when this model offers it, else Standard: a selection never survives onto a model
    /// that cannot serve it (the person picks again rather than paying for a tier silently swapped).
    pub const fn clamp(&self, mode: SpeedMode) -> SpeedMode {
        if self.offers(mode) {
            mode
        } else {
            SpeedMode::Standard
        }
    }
}

/// Claude Code 2.1.334's explicit Fast models and model-id fallback; the Anthropic API serves `speed: "fast"` on the same models.
pub fn claude_model_offers_fast(model_id: &str) -> bool {
    let id = model_id.to_ascii_lowercase();
    matches!(id.as_str(), "claude-opus-4-6" | "claude-fable-5-2")
        || id.contains("opus-4-8")
        || id.contains("opus-5")
}

pub(crate) fn account_claude_fast(
    account_id: Option<&str>,
    backend: BackendId,
    model_id: &str,
) -> bool {
    let descriptor = account_id
        .and_then(crate::accounts::get_registered_account)
        .filter(|a| a.enabled && a.backend == backend)
        .and_then(|a| a.cached_models.into_iter().find(|m| m.answers_to(model_id)));
    let (model_id, tiers) =
        descriptor.map_or((model_id.to_owned(), None), |m| (m.id, m.service_tiers));
    speed_support(backend, &model_id, None, tiers.as_deref()).fast
}

/// The tier ids a provider reported for a model (Codex `serviceTiers[].id`, an OpenAI-compatible `/models` row's
/// `service_tiers`); `None` when the provider reported nothing.
fn reported(tiers: Option<&[String]>, id: &str) -> Option<bool> {
    tiers.map(|tiers| tiers.iter().any(|tier| tier.eq_ignore_ascii_case(id)))
}

/// The OpenRouter upstream family, from the explicit sub-provider or the model id's namespace.
fn openrouter_family<'a>(model_id: &'a str, sub_provider: Option<&'a str>) -> &'a str {
    sub_provider
        .map(str::trim)
        .filter(|sub| !sub.is_empty())
        .or_else(|| model_id.split_once('/').map(|(ns, _)| ns))
        .unwrap_or_default()
}

/// What `model_id` on `backend` offers. `service_tiers` is the provider-reported tier list when there is one.
pub fn speed_support(
    backend: BackendId,
    model_id: &str,
    sub_provider: Option<&str>,
    service_tiers: Option<&[String]>,
) -> SpeedSupport {
    let model_id = model_id.trim();
    if model_id.is_empty() {
        return SpeedSupport::NONE;
    }
    match backend {
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode)
        | BackendId::DirectApi(DirectApiProvider::Anthropic) => SpeedSupport {
            fast: reported(service_tiers, "fast").unwrap_or_else(|| claude_model_offers_fast(model_id)),
            ultrafast: false,
        },
        // codex-rs drops `priority` only when the model's tier list is non-empty and omits it; an unreported list keeps
        // Fast (stock omp's `shouldSendServiceTier` for `openai-codex-responses`). Ultrafast is sent only when listed.
        BackendId::ProviderCli(ProviderCliKind::Codex) => SpeedSupport {
            fast: match service_tiers {
                Some(tiers) if !tiers.is_empty() => reported(Some(tiers), "priority") == Some(true),
                _ => true,
            },
            ultrafast: reported(service_tiers, "ultrafast") == Some(true),
        },
        BackendId::DirectApi(DirectApiProvider::OpenAi) => SpeedSupport {
            fast: match service_tiers {
                Some(tiers) if !tiers.is_empty() => reported(Some(tiers), "priority") == Some(true),
                _ => true,
            },
            ultrafast: reported(service_tiers, "ultrafast") == Some(true),
        },
        BackendId::DirectApi(DirectApiProvider::OpenRouter) => {
            let family = openrouter_family(model_id, sub_provider).to_ascii_lowercase();
            SpeedSupport {
                fast: family == "openai" || family == "google",
                ultrafast: false,
            }
        }
        BackendId::DirectApi(DirectApiProvider::OpenAiCompatible) => SpeedSupport {
            fast: reported(service_tiers, "priority") == Some(true),
            ultrafast: reported(service_tiers, "ultrafast") == Some(true),
        },
        BackendId::ProviderCli(ProviderCliKind::Antigravity | ProviderCliKind::GenericPty)
        | BackendId::DirectApi(DirectApiProvider::Google)
        // Stock omp answers for its own models live (`fastModeSupported` / `ultrafastSupported` in `get_state`).
        | BackendId::Omp => SpeedSupport::NONE,
    }
}

/// `metadata` key of a [`ResumeHandle`] holding the chat's speed, so a restored or reopened tab keeps it.
pub const RESUME_SPEED_KEY: &str = "speed";

/// The speed a resume handle recorded, if any.
pub fn speed_of_handle(handle: &ResumeHandle) -> Option<SpeedMode> {
    handle
        .metadata
        .get(RESUME_SPEED_KEY)
        .and_then(|raw| SpeedMode::parse(raw))
}

/// Records `mode` on `handle` (Standard removes the key, so a standard chat's handle is unchanged).
pub fn stamp_handle(handle: &mut ResumeHandle, mode: SpeedMode) {
    if mode.is_standard() {
        handle.metadata.remove(RESUME_SPEED_KEY);
    } else {
        handle
            .metadata
            .insert(RESUME_SPEED_KEY.to_owned(), mode.as_str().to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE_CLI: BackendId = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
    const CODEX: BackendId = BackendId::ProviderCli(ProviderCliKind::Codex);
    const AGY: BackendId = BackendId::ProviderCli(ProviderCliKind::Antigravity);

    fn tiers(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn wire_names_round_trip() {
        for mode in [SpeedMode::Standard, SpeedMode::Fast, SpeedMode::Ultrafast] {
            let json = serde_json::to_value(mode).unwrap();
            assert_eq!(json, serde_json::json!(mode.as_str()));
            assert_eq!(SpeedMode::parse(mode.as_str()), Some(mode));
            assert_eq!(serde_json::from_value::<SpeedMode>(json).unwrap(), mode);
        }
        assert_eq!(SpeedMode::parse("turbo"), None);
        assert_eq!(SpeedMode::Fast.openai_service_tier(), Some("priority"));
        assert_eq!(
            SpeedMode::Ultrafast.openai_service_tier(),
            Some("ultrafast")
        );
        assert_eq!(SpeedMode::Standard.openai_service_tier(), None);
    }

    #[test]
    fn claude_fast_only_on_models_claude_code_enables() {
        for backend in [
            CLAUDE_CLI,
            BackendId::DirectApi(DirectApiProvider::Anthropic),
        ] {
            assert_eq!(
                speed_support(backend, "claude-opus-5-5", None, None),
                SpeedSupport {
                    fast: true,
                    ultrafast: false
                }
            );
            assert!(speed_support(backend, "claude-opus-4-8", None, None).fast);
            for id in [
                "claude-opus-4-6",
                "claude-opus-4-8",
                "claude-opus-5",
                "claude-opus-5-5",
            ] {
                assert!(
                    speed_support(backend, id, None, None).fast,
                    "{backend} {id}"
                );
            }
            assert!(!speed_support(backend, "claude-sonnet-5-5", None, None).any());
            assert!(!speed_support(backend, "claude-haiku-4-5", None, None).any());
        }
    }

    #[test]
    fn codex_follows_the_reported_tier_list() {
        // Not reported: Fast stays (codex drops it itself when the account lacks it), Ultrafast does not.
        assert_eq!(
            speed_support(CODEX, "gpt-6.2-sol", None, None),
            SpeedSupport {
                fast: true,
                ultrafast: false
            }
        );
        assert!(speed_support(CODEX, "gpt-6.2-sol", None, Some(&[])).fast);
        let both = tiers(&["priority", "ultrafast"]);
        assert_eq!(
            speed_support(CODEX, "gpt-6.2-sol", None, Some(&both)),
            SpeedSupport {
                fast: true,
                ultrafast: true
            }
        );
        let flex_only = tiers(&["flex"]);
        assert!(!speed_support(CODEX, "gpt-6.2-sol", None, Some(&flex_only)).any());
    }

    #[test]
    fn direct_api_matrix() {
        let openai = BackendId::DirectApi(DirectApiProvider::OpenAi);
        assert!(speed_support(openai, "gpt-5.4", None, None).fast);
        assert!(!speed_support(openai, "gpt-5.4", None, None).ultrafast);
        let ultra = tiers(&["priority", "ultrafast"]);
        assert!(speed_support(openai, "gpt-5.4", None, Some(&ultra)).ultrafast);

        let router = BackendId::DirectApi(DirectApiProvider::OpenRouter);
        assert!(speed_support(router, "openai/gpt-5.4", Some("openai"), None).fast);
        assert!(speed_support(router, "google/gemini-2.5-pro", None, None).fast);
        assert!(
            !speed_support(
                router,
                "anthropic/claude-sonnet-4.6",
                Some("anthropic"),
                None
            )
            .any()
        );

        let compat = BackendId::DirectApi(DirectApiProvider::OpenAiCompatible);
        assert!(!speed_support(compat, "default", None, None).any());
        let reported_fast = tiers(&["priority"]);
        assert!(speed_support(compat, "default", None, Some(&reported_fast)).fast);

        let google = BackendId::DirectApi(DirectApiProvider::Google);
        assert!(!speed_support(google, "gemini-2.5-pro", None, Some(&ultra)).any());
    }

    #[test]
    fn unsupported_backends_offer_nothing() {
        assert!(!speed_support(AGY, "gemini-2.5-pro", None, None).any());
        assert!(!speed_support(BackendId::Omp, "claude-opus-5-5", None, None).any());
        assert!(!speed_support(CLAUDE_CLI, "  ", None, None).any());
    }

    #[test]
    fn clamp_resets_a_tier_the_model_cannot_serve() {
        let fast_only = SpeedSupport {
            fast: true,
            ultrafast: false,
        };
        assert_eq!(fast_only.clamp(SpeedMode::Fast), SpeedMode::Fast);
        assert_eq!(fast_only.clamp(SpeedMode::Ultrafast), SpeedMode::Standard);
        assert_eq!(
            SpeedSupport::NONE.clamp(SpeedMode::Fast),
            SpeedMode::Standard
        );
        assert_eq!(fast_only.modes(), vec![SpeedMode::Fast]);
        assert!(SpeedSupport::NONE.modes().is_empty());
    }

    #[test]
    fn handle_metadata_round_trip() {
        let mut handle = ResumeHandle::new(CLAUDE_CLI, "sess-1");
        assert_eq!(speed_of_handle(&handle), None);
        stamp_handle(&mut handle, SpeedMode::Fast);
        assert_eq!(speed_of_handle(&handle), Some(SpeedMode::Fast));
        stamp_handle(&mut handle, SpeedMode::Standard);
        assert!(!handle.metadata.contains_key(RESUME_SPEED_KEY));
    }
}
