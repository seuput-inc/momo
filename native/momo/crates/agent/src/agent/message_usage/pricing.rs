//! The synchronous native lanes also run without Bun or an omp account. Use the
//! token cards extracted by scripts/omp-bump/api-prices.ts from the tested
//! pi-catalog, following pi-catalog/models.calculateUsageCost for these cards.
use super::{
    BackendId, TokenUsage, output_includes_reasoning, total_tokens, uncached_input_tokens,
};
use serde::{Deserialize, Deserializer};
use std::collections::HashMap;
use std::sync::LazyLock;

// Workspace builds enable serde_json/arbitrary_precision through momo-cli.
// Serde buffers flattened decimals as private number maps, which Number can
// decode but f64 cannot. Convert once when loading the catalog.
fn token_rate<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    serde_json::Number::deserialize(deserializer)?
        .as_f64()
        .ok_or_else(|| serde::de::Error::custom("API token rate out of range"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rates {
    #[serde(deserialize_with = "token_rate")]
    input: f64,
    #[serde(deserialize_with = "token_rate")]
    output: f64,
    #[serde(deserialize_with = "token_rate")]
    cache_read: f64,
    #[serde(deserialize_with = "token_rate")]
    cache_write: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tier {
    input_threshold: u64,
    #[serde(default)]
    input_threshold_inclusive: bool,
    #[serde(flatten)]
    rates: Rates,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Card {
    #[serde(flatten)]
    rates: Rates,
    long_context: Option<Tier>,
    effective_from: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Schedule {
    effective_rates: Vec<Card>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Price {
    #[serde(flatten)]
    card: Card,
    time_based: Option<Schedule>,
}

static PRICES: LazyLock<HashMap<String, Price>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../api-prices.json")).expect("generated API token prices")
});

fn undated(id: &str) -> &str {
    for pattern in ["-0000-00-00", "-00000000"] {
        if let Some((base, tail)) = id.split_at_checked(id.len().saturating_sub(pattern.len()))
            && tail.len() == pattern.len()
            && tail.bytes().zip(pattern.bytes()).all(|(c, p)| {
                if p == b'-' {
                    c == p
                } else {
                    c.is_ascii_digit()
                }
            })
        {
            return base;
        }
    }
    id
}

fn lookup(model: &str) -> Option<&'static Price> {
    let name = model.trim().rsplit('/').next()?.to_ascii_lowercase();
    if let Some(exact) = PRICES.get(&name) {
        return Some(exact);
    }
    let mut id = undated(name.strip_suffix("[1m]").unwrap_or(&name));
    if id.starts_with("gemini-") {
        if let Some((family, "low" | "medium" | "high" | "xhigh" | "ultra")) = id.rsplit_once('-') {
            id = family;
        }
        id = match id {
            "gemini-hydrogen" => "gemini-4-hydrogen",
            "gemini-3.1-pro" => "gemini-3.1-pro-preview",
            "gemini-3-pro" => "gemini-3-pro-preview",
            "gemini-3-flash" => "gemini-3-flash-preview",
            _ => id,
        };
    } else if id.starts_with("claude-") {
        let id = id.strip_suffix("-thinking").unwrap_or(id);
        return PRICES.get(&id.replace('.', "-"));
    }
    PRICES.get(id)
}

/// Price one provider delta. A reported zero is conclusive. Context occupancy
/// alone is not a bill. Separately reported thoughts use the output rate.
pub fn cost_usd(backend: BackendId, usage: &TokenUsage, at: u64) -> Option<f64> {
    if let Some(amount) = usage.cost_usd {
        return (amount.is_finite() && amount >= 0.).then_some(amount);
    }
    if total_tokens(backend, usage) == 0 {
        return None;
    }
    let price = lookup(usage.model.as_deref()?)?;
    let card = price
        .time_based
        .as_ref()
        .and_then(|schedule| {
            schedule
                .effective_rates
                .iter()
                .filter(|c| c.effective_from.is_some_and(|start| start <= at as i64))
                .max_by_key(|c| c.effective_from)
        })
        .unwrap_or(&price.card);
    let input = uncached_input_tokens(backend, usage);
    let prompt = input
        .saturating_add(usage.cache_read_tokens)
        .saturating_add(usage.cache_write_tokens);
    let rates = card
        .long_context
        .as_ref()
        .filter(|tier| {
            prompt > tier.input_threshold
                || (tier.input_threshold_inclusive && prompt == tier.input_threshold)
        })
        .map_or(&card.rates, |tier| &tier.rates);
    let output = if output_includes_reasoning(backend) {
        usage.output_tokens
    } else {
        usage.output_tokens.saturating_add(usage.reasoning_tokens)
    };
    Some(
        (input as f64 * rates.input
            + usage.cache_read_tokens as f64 * rates.cache_read
            + usage.cache_write_tokens as f64 * rates.cache_write
            + output as f64 * rates.output)
            / 1_000_000.,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{DirectApiProvider as Api, ProviderCliKind as Cli};

    const DECEMBER: u64 = 1_796_112_000_000;

    #[test]
    fn every_embedded_model_loads_and_prices_a_request() {
        assert_eq!(PRICES.len(), 135);
        for model in PRICES.keys() {
            let usage = TokenUsage {
                model: Some(model.clone()),
                input_tokens: 100_000,
                cache_read_tokens: 60_000,
                cache_write_tokens: 4_000,
                output_tokens: 10_000,
                ..Default::default()
            };
            let cost = cost_usd(BackendId::ProviderCli(Cli::Codex), &usage, DECEMBER);
            assert!(
                cost.is_some_and(|usd| usd.is_finite() && usd > 0.),
                "{model}: {cost:?}"
            );
        }
    }

    #[test]
    fn cache_and_reasoning_are_priced_once_on_every_backend() {
        for (backend, input, output) in [
            (BackendId::ProviderCli(Cli::Codex), 100000, 10000),
            (BackendId::DirectApi(Api::OpenAi), 100000, 10000),
            (BackendId::DirectApi(Api::OpenAiCompatible), 100000, 10000),
            (BackendId::DirectApi(Api::OpenRouter), 100000, 10000),
            (BackendId::DirectApi(Api::Google), 100000, 8000),
            (BackendId::ProviderCli(Cli::Antigravity), 40000, 8000),
            (BackendId::ProviderCli(Cli::ClaudeCode), 40000, 8000),
            (BackendId::DirectApi(Api::Anthropic), 40000, 8000),
        ] {
            let usage = TokenUsage {
                model: Some("anthropic/claude-sonnet-4.6-20260601".into()),
                input_tokens: input,
                output_tokens: output,
                reasoning_tokens: 2000,
                cache_read_tokens: 60000,
                cache_write_tokens: 4000,
                ..Default::default()
            };
            assert_eq!(
                cost_usd(backend, &usage, DECEMBER),
                Some(0.303),
                "{backend:?}"
            );
        }
    }

    #[test]
    fn stock_cards_use_the_request_date_and_total_prompt_threshold() {
        let price = |model: &str, input, at| {
            cost_usd(
                BackendId::ProviderCli(Cli::Codex),
                &TokenUsage {
                    model: Some(model.into()),
                    input_tokens: input,
                    cache_read_tokens: 60000,
                    output_tokens: 10000,
                    ..Default::default()
                },
                at,
            )
        };
        assert_eq!(price("gpt-5.4", 100000, DECEMBER), Some(0.265));
        assert_eq!(
            price("gemini-3.1-pro-preview", 100000, DECEMBER),
            Some(0.212)
        );
        assert_eq!(price("claude-sonnet-4-6", 100000, DECEMBER), Some(0.288));
        assert_eq!(price("codex/gpt-6.3-astra", 272000, DECEMBER), Some(2.12));
        assert_eq!(price("gpt-6.3-astra", 272001, DECEMBER), Some(4.040016));
        assert_eq!(price("gemini-4-carbon", 100000, DECEMBER - 1), Some(0.186));
        assert_eq!(
            price("google/gemini-4-carbon-high", 100000, DECEMBER),
            Some(0.372)
        );
        assert_eq!(price("gemini-4-neon", 100000, DECEMBER), Some(0.279));
        assert_eq!(price("gemini-hydrogen", 100000, DECEMBER), Some(0.1395));
        assert_eq!(price("claude-opus-4-6", 100000, DECEMBER), Some(0.48));
        assert_eq!(
            price("claude-haiku-4-5-20251001", 100000, DECEMBER),
            Some(0.096)
        );
        assert_eq!(price("claude-opus-unknown", 100000, DECEMBER), None);
        assert_eq!(price("gpt-5.4-fiction", 100000, DECEMBER), None);
    }
}
