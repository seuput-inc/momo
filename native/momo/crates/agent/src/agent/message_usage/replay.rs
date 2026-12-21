//! Shared projection for the session index and daily bot journal scan.
//! Keep provider counters and the on-disk journal untouched.
use super::{BackendId, ProviderCliKind, TokenUsage, cost_usd, input_includes_cache, total_tokens};
use crate::agent::backends::direct_api::ReplyMeta;
use crate::agent::concrete_model;
use crate::agent::parsers::claude_stream::claude_cost_delta;

#[derive(Clone, Default)]
pub struct BillingReplay {
    model: Option<String>,
    prior_cost: Option<f64>,
    // Calls may precede the recorded assistant reply. A final CLI cost can
    // follow all the calls, including those with no assistant text.
    pending: Vec<(u64, TokenUsage)>,
}

impl BillingReplay {
    pub fn header(&mut self, model: Option<String>) {
        self.model = model;
    }

    pub fn push(&mut self, backend: BackendId, at: u64, usage: TokenUsage) {
        if usage.cost_usd.is_some_and(|c| c.is_finite() && c >= 0.)
            && total_tokens(backend, &usage) == 0
        {
            // The provider settled these calls with a separate delta.
            for (_, prior) in &mut self.pending {
                prior.cost_usd.get_or_insert(0.);
            }
        }
        self.pending.push((at, usage));
    }

    pub fn reply(&mut self, backend: BackendId, at: u64, reply: &ReplyMeta) {
        if let Some(model) = reply.model.as_deref().and_then(concrete_model) {
            self.model = Some(model.to_owned());
            for (_, usage) in &mut self.pending {
                usage.model.get_or_insert_with(|| model.to_owned());
            }
        }
        let fields = &reply.usage;
        if !matches!(backend, BackendId::ProviderCli(_))
            || fields.is_empty()
            || fields.get("recorded").is_some_and(|v| v == true)
        {
            return;
        }
        let count = |name: &str| {
            fields
                .get(name)
                .and_then(|v| v.as_u64())
                .unwrap_or_default()
        };
        let cached = count("cacheRead");
        let cost = fields.get("cost").and_then(|cost| cost["total"].as_f64());
        // Old messages store uncached input, and Claude's cost was cumulative.
        let usage = TokenUsage {
            model: self.model.clone(),
            input_tokens: count("input").saturating_add(if input_includes_cache(backend) {
                cached
            } else {
                0
            }),
            output_tokens: count("output"),
            cache_read_tokens: cached,
            cache_write_tokens: count("cacheWrite"),
            reasoning_tokens: count("reasoning"),
            cost_usd: if backend == BackendId::ProviderCli(ProviderCliKind::ClaudeCode) {
                cost.and_then(|total| claude_cost_delta(&mut self.prior_cost, total))
            } else {
                cost
            },
            ..Default::default()
        };
        if !usage.is_empty() {
            self.push(backend, at, usage);
        }
    }

    pub fn drain(&mut self, backend: BackendId) -> impl Iterator<Item = (u64, TokenUsage)> + '_ {
        let model = &self.model;
        self.pending.drain(..).map(move |(at, mut usage)| {
            if usage.model.is_none() {
                usage.model.clone_from(model);
            }
            usage.cost_usd = cost_usd(backend, &usage, at);
            (at, usage)
        })
    }
}
