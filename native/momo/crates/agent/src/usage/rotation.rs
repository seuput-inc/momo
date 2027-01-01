//! Always-on automatic registered-account rotation (`quota` / `drain`, legacy `"even"` -> `drain`).
//!
//! - `quota` (default): consumes accounts whose reset window is approaching with larger remaining
//!   headroom first (`required_drain = remaining / time_left`, weighted long/5h, the 5h window's
//!   remaining capped by a long window that outlasts it), demotes an account with any 5h, daily,
//!   weekly or monthly window at 85% or more (hot), and otherwise prefers larger remaining
//!   headroom. Proactive spread happens on fresh spawns and at turn start before 100% exhaustion.
//! - `drain`: stays on the current account across `Spawn`/`TurnStart` while it is not exhausted or
//!   cooled down; once exhausted/cooled down (or on an explicit quota error), switches to the next
//!   available account ranked by imminent reset and remaining headroom.
//!
//! Candidate bands: measured available (cool -> hot) -> unmeasured (`NoData` / `Unsupported`) ->
//! exhausted/cooldown (ineligible). Antigravity's `Gemini` and `Claude/GPT` quota pools are judged
//! independently per model so exhaustion in one pool never blocks models in the other pool.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::{Value, json};

use super::book::window_duration_ms;
use super::{UsageBook, UsageEntry, UsageState, UsageWindow, WindowKind};
use crate::accounts::{
    AccountModelDescriptor, AccountModelRef, AccountStatus, FallbackTrigger, OrchestrationConfig,
    RegisteredAccount, RotationStrategy,
};
use crate::agent::types::{BackendId, ProviderCliKind};
use crate::relock::Relock;
use crate::server::{Answer, Call, Fault, Reply};

/// Used share at which a 5h or long (daily, weekly, monthly) window makes its account "hot", demoted
/// behind cooler siblings in rotation and in worker distribution. The 5h bar is stock omp's
/// `PRIMARY_WINDOW_HOT_FRACTION`; a long window takes the same bar, since an account that close to
/// its week's or month's cap is locked out for longer than one near its 5h cap.
const HOT_WINDOW_FRACTION: f64 = 0.85;

fn long_window(kind: WindowKind) -> bool {
    matches!(
        kind,
        WindowKind::Daily | WindowKind::Weekly | WindowKind::Monthly
    )
}

/// Whether a window at `used` makes its account hot. A window of unknown length or a model's share
/// does not.
pub(crate) fn hot_window(kind: WindowKind, used: f64) -> bool {
    (kind == WindowKind::FiveHour || long_window(kind)) && used >= HOT_WINDOW_FRACTION
}

/// Drain-score multiple required at turn start on an existing session before moving away from a
/// non-hot, non-exhausted account (protects prompt cache from thrashing between near-equal peers).
const TURN_START_DRAIN_MARGIN: f64 = 2.0;
/// Minimum time-left floor (1 minute) when computing `required_drain` so imminent resets stay finite.
const MIN_TIME_LEFT_MS: u64 = 60_000;
/// Undated 100% readings older than this are treated as stale/unmeasured rather than permanently
/// locking out a sibling account.
const STALE_EXHAUSTED_MS: u64 = 30 * 60 * 1000;
/// Default cooldown duration (5 minutes) when an explicit quota error carries no reset hint.
pub(super) const DEFAULT_COOLDOWN_MS: u64 = 5 * 60 * 1000;
/// Weight of the long (7d/daily/monthly) window vs short (5h) window when both are measured.
const LONG_WINDOW_WEIGHT: f64 = 0.7;
const SHORT_WINDOW_WEIGHT: f64 = 0.3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RotationPhase {
    /// Fresh tab or worker lane launch (no prompt cache to lose: always pick the #1 ranked account).
    Spawn,
    /// Existing session about to send a user prompt (switch on exhaustion, hot->cool, or >= 2x drain).
    TurnStart,
    /// Mid-turn or prompt failure with an explicit account rejection.
    Error,
    /// A local turn's concrete model was refused. Never spend or cool the whole account.
    #[serde(skip)]
    Unavailable,
}

/// A route a turn already tried. The providers of one omp profile have limits of their own, so there it names one
/// provider; any other account is a single route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriedRoute {
    pub account_id: String,
    pub provider: Option<String>,
    /// Quota excludes the route. A refused model leaves the account's other models usable.
    pub model: Option<String>,
}

impl TriedRoute {
    fn covers(&self, entry: &UsageEntry, model: Option<&str>) -> bool {
        self.account_id == entry.account_id
            && self.model.as_deref().is_none_or(|id| Some(id) == model)
            && (entry.backend != BackendId::Omp
                || self
                    .provider
                    .as_ref()
                    .is_none_or(|provider| *provider == entry.provider))
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub account_id: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub error: Option<Value>,
    #[serde(default)]
    pub phase: Option<RotationPhase>,
    #[serde(default)]
    pub strategy: Option<RotationStrategy>,
    #[serde(default)]
    pub exclude_account_ids: Vec<String>,
    /// What the turn tried already, kept by the core alone.
    #[serde(skip)]
    pub exclude_routes: Vec<TriedRoute>,
}

impl Request {
    fn excludes(&self, entry: &UsageEntry, model: Option<&str>) -> bool {
        self.exclude_account_ids.contains(&entry.account_id)
            || self
                .exclude_routes
                .iter()
                .any(|route| route.covers(entry, model))
    }

    /// A rotation without a concrete destination model keeps the original route as a unit.
    pub fn selected_model<'a>(&'a self, decision: &'a Value) -> Option<(&'a str, Option<&'a str>)> {
        use crate::agent::concrete_model;
        if let Some(id) = decision["modelId"].as_str().and_then(concrete_model) {
            return Some((id, decision["subProvider"].as_str()));
        }
        Some((
            concrete_model(self.model.as_deref()?)?,
            self.provider.as_deref(),
        ))
    }
}

/// Identifies the Antigravity quota pool (`"gemini"` vs `"claude_gpt"`) for a model id.
pub fn antigravity_pool(model: Option<&str>) -> Option<&'static str> {
    let raw = model?.trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    if lower.contains("gemini") {
        return Some("gemini");
    }
    if lower.contains("claude")
        || lower.contains("gpt")
        || lower.contains("sonnet")
        || lower.contains("opus")
        || lower.contains("haiku")
        || lower.contains("fable")
        || lower.contains("codex")
        || lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
    {
        return Some("claude_gpt");
    }
    None
}

fn group_matches_pool(group: &str, pool: &str) -> bool {
    let lower = group.to_ascii_lowercase();
    match pool {
        "gemini" => lower.contains("gemini"),
        "claude_gpt" => {
            lower.contains("claude")
                || lower.contains("gpt")
                || lower.contains("3p")
                || !lower.contains("gemini")
        }
        _ => true,
    }
}

/// Use the same bucket boundaries for rotation and for retiring a rejection.
/// Claude names a weekly family (7d:opus), Gemini a model (sometimes <model>:tokens).
pub(super) fn applies_to(window: &UsageWindow, pool: Option<&str>, model: Option<&str>) -> bool {
    if let (Some(pool), Some(group)) = (pool, window.group.as_deref())
        && !group_matches_pool(group, pool)
    {
        return false;
    }
    if window.kind != WindowKind::Model {
        return true;
    }
    let Some(model) = model else { return false };
    let id = model.rsplit('/').next().unwrap_or(model);
    if let Some(family) = window.id.strip_prefix("7d:") {
        return id.split('-').any(|part| part.eq_ignore_ascii_case(family));
    }
    let bucket = window.id.strip_suffix(":tokens").unwrap_or(&window.id);
    id.eq_ignore_ascii_case(bucket) || model.eq_ignore_ascii_case(bucket)
}

pub fn relevant_windows<'a>(entry: &'a UsageEntry, model: Option<&str>) -> Vec<&'a UsageWindow> {
    let pool = if entry.backend == BackendId::ProviderCli(ProviderCliKind::Antigravity) {
        antigravity_pool(model)
    } else {
        None
    };
    entry
        .windows
        .iter()
        .filter(|w| applies_to(w, pool, model))
        .collect()
}

fn cooldown_scope(entry: &UsageEntry, model: Option<&str>) -> String {
    if entry.backend == BackendId::ProviderCli(ProviderCliKind::Antigravity)
        && let Some(pool) = antigravity_pool(model)
    {
        return format!("{}:{pool}", entry.provider);
    }
    entry.provider.clone()
}

fn cooldown_until_for(
    entry: &UsageEntry,
    model: Option<&str>,
    cooldowns: &BTreeMap<String, BTreeMap<String, u64>>,
    now: u64,
) -> Option<u64> {
    let mut until = entry.cooldown_until_ms.filter(|at| *at > now);
    if let Some(scopes) = cooldowns.get(&entry.account_id) {
        if let Some(&end) = scopes.get(&entry.provider).filter(|&&end| end > now) {
            until = Some(until.map_or(end, |prev| prev.max(end)));
        }
        if entry.backend == BackendId::ProviderCli(ProviderCliKind::Antigravity)
            && let Some(pool) = antigravity_pool(model)
        {
            let scoped_key = format!("{}:{pool}", entry.provider);
            if let Some(&end) = scopes.get(&scoped_key).filter(|&&end| end > now) {
                until = Some(until.map_or(end, |prev| prev.max(end)));
            }
        }
    }
    until
}

fn window_is_stale_undated_exhausted(entry: &UsageEntry, window: &UsageWindow, now: u64) -> bool {
    window.exhausted()
        && window.resets_at_ms.is_none()
        && entry
            .fetched_at_ms
            .is_some_and(|fetched| now.saturating_sub(fetched) >= STALE_EXHAUSTED_MS)
}

fn is_exhausted(
    entry: &UsageEntry,
    model: Option<&str>,
    cooldowns: &BTreeMap<String, BTreeMap<String, u64>>,
    now: u64,
) -> bool {
    if cooldown_until_for(entry, model, cooldowns, now).is_some() {
        return true;
    }
    relevant_windows(entry, model)
        .into_iter()
        .any(|w| !window_is_stale_undated_exhausted(entry, w, now) && w.exhausted())
}

fn available_at_for(
    entry: &UsageEntry,
    model: Option<&str>,
    cooldowns: &BTreeMap<String, BTreeMap<String, u64>>,
    now: u64,
) -> Option<u64> {
    let mut reset = cooldown_until_for(entry, model, cooldowns, now);
    for w in relevant_windows(entry, model) {
        if !window_is_stale_undated_exhausted(entry, w, now) && w.exhausted() {
            reset = Some(reset.unwrap_or_default().max(w.resets_at_ms?));
        }
    }
    reset
}

pub(crate) fn provider_key(provider: &str) -> &str {
    static ALIASES: LazyLock<BTreeMap<&str, &str>> = LazyLock::new(|| {
        serde_json::from_str(include_str!("../accounts/provider-aliases.json"))
            .expect("registered account provider aliases")
    });
    match ALIASES.get(provider).copied().unwrap_or(provider) {
        "antigravity-cli" => "google",
        "anthropic-api-key" => "anthropic",
        key if key
            .strip_prefix("anthropic-api-key-")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) =>
        {
            "anthropic"
        }
        key => key,
    }
}

pub(crate) fn model_provider(model: &AccountModelDescriptor) -> &str {
    model.sub_provider.as_deref().unwrap_or(&model.provider)
}

pub fn route_provider(backend: BackendId, sub: Option<&str>) -> &str {
    if backend == BackendId::Omp {
        sub.unwrap_or("omp")
    } else {
        backend.canonical_name()
    }
}

fn provider_of(entry: &UsageEntry) -> &str {
    route_provider(entry.backend, Some(&entry.provider))
}

fn destination_provider(
    account: &RegisteredAccount,
    row: &AccountModelDescriptor,
) -> Option<String> {
    if account.backend == BackendId::Omp {
        Some(model_provider(row).into())
    } else {
        row.sub_provider.clone()
    }
}

fn scoped_models<'a>(
    account: &'a RegisteredAccount,
    entry: &'a UsageEntry,
) -> impl Iterator<Item = &'a AccountModelDescriptor> {
    account
        .cached_models
        .iter()
        .filter(move |m| entry.backend != BackendId::Omp || model_provider(m) == entry.provider)
}

fn destination_model<'a>(
    source: &RegisteredAccount,
    current: &UsageEntry,
    dest: &'a RegisteredAccount,
    next: &'a UsageEntry,
    model: &str,
) -> Option<&'a AccountModelDescriptor> {
    let raw = if current.backend == BackendId::Omp {
        model
            .strip_prefix(&current.provider)
            .and_then(|s| s.strip_prefix('/'))
            .unwrap_or(model)
    } else {
        model
    };
    let id = scoped_models(source, current)
        .find(|m| m.answers_to(model))
        .or_else(|| scoped_models(source, current).find(|m| m.answers_to(raw)))
        .or_else(|| {
            if current.backend != BackendId::ProviderCli(ProviderCliKind::Antigravity) {
                return None;
            }
            crate::accounts::models::effort_variant_of(&source.cached_models, raw)
                .map(|(row, _)| row)
        })
        .map_or(raw, |m| m.id.as_str());
    // Resolve aliases on the source only. A destination's "default" might
    // resolve to a different version. Match the picker's concrete catalog ID.
    if crate::agent::concrete_model(id).is_none()
        || (id == "auto" && provider_key(provider_of(current)) != provider_key(provider_of(next)))
    {
        return None;
    }
    scoped_models(dest, next).find(|m| m.id == id)
}

fn scope_matches(
    a: &UsageEntry,
    b: &UsageEntry,
    accounts: &[RegisteredAccount],
    model: Option<&str>,
) -> bool {
    let Some(source) = accounts.iter().find(|r| r.id == a.account_id) else {
        return false;
    };
    let Some(dest) = accounts.iter().find(|r| r.id == b.account_id) else {
        return false;
    };
    let same_route = a.backend == b.backend && provider_of(a) == provider_of(b);
    // A user-selected custom server is a separate picker tab, even for an identical ID.
    fn endpoint(account: &RegisteredAccount) -> Option<&str> {
        account
            .custom_base_url
            .as_deref()
            .map(|url| url.trim().trim_end_matches('/'))
            .filter(|url| !url.is_empty())
    }
    if !dest.enabled
        || dest.status != AccountStatus::Ready
        || endpoint(source) != endpoint(dest)
        || (endpoint(source).is_some() && !same_route)
    {
        return false;
    }
    match model.and_then(crate::agent::concrete_model) {
        Some(id) => {
            destination_model(source, a, dest, b, id).is_some()
                || (same_route && dest.cached_models.is_empty())
        }
        None => same_route,
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct QuotaRank {
    /// 0 = measured & cool, 1 = measured & hot (a 5h or long window >= 85%, `hot_window`),
    /// 2 = unmeasured (`NoData`/`Unsupported`).
    pub(super) band: u8,
    /// Weighted normalized required drain (`remaining * duration / time_left`), higher = consume first.
    pub(super) score: f64,
    /// Remaining headroom (`1 - max_used`), higher = more quota left.
    pub(super) headroom: f64,
}

pub(super) fn quota_rank(entry: &UsageEntry, model: Option<&str>, now: u64) -> QuotaRank {
    if entry.state != UsageState::Ok {
        return QuotaRank {
            band: 2,
            score: 0.0,
            headroom: 0.0,
        };
    }
    let windows: Vec<&UsageWindow> = relevant_windows(entry, model)
        .into_iter()
        .filter(|w| w.used.is_some() && !window_is_stale_undated_exhausted(entry, w, now))
        .collect();
    if windows.is_empty() {
        return QuotaRank {
            band: 2,
            score: 0.0,
            headroom: 0.0,
        };
    }
    struct Measured {
        kind: WindowKind,
        used: f64,
        dur_ms: u64,
        left_ms: u64,
    }
    let measured: Vec<Measured> = windows
        .iter()
        .map(|w| {
            let dur_ms = window_duration_ms(w).max(MIN_TIME_LEFT_MS);
            Measured {
                kind: w.kind,
                used: w.used.unwrap_or(0.0).clamp(0.0, 1.0),
                dur_ms,
                left_ms: w
                    .resets_at_ms
                    .filter(|at| *at > now)
                    .map_or(dur_ms, |at| (at - now).max(MIN_TIME_LEFT_MS)),
            }
        })
        .collect();
    let is_hot = measured.iter().any(|m| hot_window(m.kind, m.used));
    let mut short_drain: Option<f64> = None;
    let mut long_drain: Option<f64> = None;
    let mut other_drain: Option<f64> = None;
    let mut max_used: f64 = 0.0;
    for &Measured {
        kind,
        used,
        dur_ms,
        left_ms,
    } in &measured
    {
        max_used = max_used.max(used);
        let mut remaining = (1.0 - used).max(0.0);
        if kind == WindowKind::FiveHour {
            // A 5h window's room can be spent only while every long window that outlasts it has room too: with 4% of
            // the week left, an untouched 5h window counts as 4% left, not 100%. A long window that resets first
            // gives its room back before the 5h window ends, so it caps nothing.
            for long in measured
                .iter()
                .filter(|m| long_window(m.kind) && m.left_ms >= left_ms)
            {
                remaining = remaining.min((1.0 - long.used).max(0.0));
            }
        }
        let drain_norm = remaining * (dur_ms as f64 / left_ms as f64);
        match kind {
            WindowKind::FiveHour => {
                short_drain = Some(short_drain.map_or(drain_norm, |prev| prev.max(drain_norm)));
            }
            WindowKind::Daily | WindowKind::Weekly | WindowKind::Monthly => {
                long_drain = Some(long_drain.map_or(drain_norm, |prev| prev.max(drain_norm)));
            }
            WindowKind::Other | WindowKind::Model => {
                other_drain = Some(other_drain.map_or(drain_norm, |prev| prev.max(drain_norm)));
            }
        }
    }
    let score = match (long_drain, short_drain) {
        (Some(long), Some(short)) => LONG_WINDOW_WEIGHT * long + SHORT_WINDOW_WEIGHT * short,
        (Some(long), None) => long,
        (None, Some(short)) => short,
        (None, None) => other_drain.unwrap_or(0.0),
    };
    QuotaRank {
        band: u8::from(is_hot),
        score,
        headroom: (1.0 - max_used).max(0.0),
    }
}

fn eligible_state(state: &UsageState) -> bool {
    matches!(
        state,
        UsageState::Ok | UsageState::NoData | UsageState::Unsupported
    )
}

// Two providers in one OMP profile can have independent limits. Credentials
// within one provider are still managed by stock.
fn same_selection(a: &UsageEntry, b: &UsageEntry) -> bool {
    a.account_id == b.account_id && provider_of(a) == provider_of(b)
}

fn deduplicated_omp(entry: &UsageEntry, entries: &[UsageEntry]) -> bool {
    entry.active
        || !entries.iter().any(|same| {
            same.key != entry.key
                && same.account_id == entry.account_id
                && same.provider == entry.provider
        })
}

struct Ranking<'a> {
    entries: &'a [UsageEntry],
    accounts: &'a [RegisteredAccount],
    assignments: &'a BTreeMap<String, u64>,
    cooldowns: &'a BTreeMap<String, BTreeMap<String, u64>>,
    now: u64,
}

impl<'a> Ranking<'a> {
    /// Require a concrete catalog entry for a recovery. A stale role or a missing
    /// catalog is insufficient evidence after an explicit unknown-key refusal.
    fn offers(&self, entry: &UsageEntry, id: &str) -> bool {
        eligible_state(&entry.state)
            && self.accounts.iter().any(|account| {
                account.id == entry.account_id
                    && account.enabled
                    && account.status == AccountStatus::Ready
                    && scoped_models(account, entry).any(|model| model.id == id)
            })
    }

    fn fallback(
        &self,
        req: &Request,
        config: &OrchestrationConfig,
        worker: Option<&WorkerPool>,
    ) -> Option<(AccountModelRef, &'a UsageEntry)> {
        let fallback = &config.fallback;
        let role = worker.map_or("defaultCoordinator", |pool| pool.role.as_str());
        if !fallback.enabled
            || !fallback.triggers.contains(&FallbackTrigger::Unavailable)
            || role == "image"
        {
            return None;
        }
        let chain = fallback
            .role_chains
            .get(role)
            .filter(|chain| !chain.is_empty())
            .unwrap_or(&fallback.default_chain);
        chain.iter().find_map(|choice| {
            let id = crate::agent::concrete_model(&choice.model_id)?;
            let pick = Request {
                account_id: choice.account_id.clone(),
                provider: choice.sub_provider.clone(),
                model: Some(id.into()),
                ..Default::default()
            };
            let entry = &self.entries[find_current_index(self.entries, self.accounts, &pick)?];
            (self.offers(entry, id)
                && !req.excludes(entry, Some(id))
                && !is_exhausted(entry, Some(id), self.cooldowns, self.now)
                && worker
                    .and_then(|pool| pool.pinned)
                    .is_none_or(|backend| backend == entry.backend))
            .then(|| (choice.clone(), entry))
        })
    }

    fn siblings(
        &self,
        current: &UsageEntry,
        model: Option<&str>,
        excluded: impl Fn(&UsageEntry) -> bool,
        configured: Option<&RegisteredAccount>,
        accept: impl Fn(&UsageEntry) -> bool,
    ) -> Vec<&'a UsageEntry> {
        let Self {
            entries,
            accounts,
            assignments,
            cooldowns,
            now,
        } = *self;
        let mut candidates: Vec<_> = entries
            .iter()
            .filter(|e| {
                accept(e)
                    && !excluded(e)
                    // A user-configured role member may be newer than its own
                    // cached catalog. Every sibling still needs a matching route.
                    && (configured.is_some_and(|a| a.enabled && a.status == AccountStatus::Ready && same_selection(e,current))
                        || scope_matches(current, e, accounts, model))
                    && (eligible_state(&e.state)
                        || (matches!(e.state, UsageState::RefreshFailed { .. })
                            && is_exhausted(current, model, cooldowns, now)))
                    && !is_exhausted(e, model, cooldowns, now)
                    && deduplicated_omp(e, entries)
            })
            .collect();
        candidates.sort_by(|a, b| {
            let ra = quota_rank(a, model, now);
            let rb = quota_rank(b, model, now);
            let la = assignments.get(&a.account_id).copied().unwrap_or(0);
            let lb = assignments.get(&b.account_id).copied().unwrap_or(0);
            // A failed usage probe is a last resort when the source is spent,
            // never a reason to prefer this login over a known usable sibling.
            (!eligible_state(&a.state))
                .cmp(&(!eligible_state(&b.state)))
                .then_with(|| ra.band.cmp(&rb.band))
                .then_with(|| rb.score.total_cmp(&ra.score))
                .then_with(|| rb.headroom.total_cmp(&ra.headroom))
                .then_with(|| la.cmp(&lb))
                .then_with(|| a.account_id.cmp(&b.account_id))
        });
        candidates
    }
}

pub(super) fn next_account<'a>(
    current: &UsageEntry,
    entries: &'a [UsageEntry],
    accounts: &'a [RegisteredAccount],
    assignments: &'a BTreeMap<String, u64>,
    cooldowns: &'a BTreeMap<String, BTreeMap<String, u64>>,
    now: u64,
) -> Option<&'a UsageEntry> {
    // The overview has no tab selection. Show the next account for this provider's first model.
    let model = accounts
        .iter()
        .find(|a| a.id == current.account_id)
        .and_then(|a| scoped_models(a, current).next());
    Ranking {
        entries,
        accounts,
        assignments,
        cooldowns,
        now,
    }
    .siblings(
        current,
        model.map(|m| m.id.as_str()),
        // nextAccountId cannot represent a provider switch within one account.
        |e| e.account_id == current.account_id,
        None,
        |_| true,
    )
    .into_iter()
    .next()
}

fn legacy_claude_reset(message: &str) -> Option<u64> {
    let seconds = message.strip_prefix("claude ai usage limit reached|")?;
    (9..=11)
        .contains(&seconds.len())
        .then(|| seconds.parse::<u64>().ok())?
        .and_then(|s| s.checked_mul(1000))
}

/// Stock omp's words for a spent account cap (`pi-ai` `error/rate-limit.ts`), which it ends a
/// turn with and gives no code for: a daily or monthly allowance (Google AI Ultra's "reached your
/// monthly … allowance", "tokens per month"), a quota that names its reset, usage the plan does
/// not include. A per-second or per-minute throttle says none of them.
static STOCK_ACCOUNT_CAP: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(concat!(
        r"\b(?:tokens|requests|usage|allowance) per (?:day|month)\b",
        r"|\breached (?:today's|your monthly)\b[^\n]{0,80}\b(?:limit|allowance)\b",
        r"|\bquota will reset\b",
        r"|\busage not included\b",
        r"|\bout of (?:extra )?usage\b",
        r"|\b(?:insufficient balance|balance exhausted|quota insufficient)\b",
    ))
    .expect("account cap pattern")
});

/// An explicit account rejection that another sign-in can resolve. The scheduled retry's
/// `resume::is_billing_cap` also excludes unrelated billing and permission errors from timed
/// retries, so it is too broad for rotating a working account.
pub fn account_exhausted(code: &str, message: &str) -> bool {
    let message = message.to_ascii_lowercase().replace('\u{2019}', "'");
    if message.contains("all available accounts have exhausted") {
        return false;
    }
    let exhausted = |text: &str| {
        let text = text.replace(['_', '-'], " ");
        if STOCK_ACCOUNT_CAP.is_match(&text) {
            return true;
        }
        if text
            .rsplit(':')
            .next()
            .is_some_and(|tail| tail.trim().trim_end_matches('.') == "usage limit")
        {
            return true;
        }
        [
            "out of credit",
            "http 402",
            "status 402",
            "add credits to continue",
            "add more credits to continue",
            "insufficient credit",
            "not enough credits",
            "credit balance is too low",
            "credit balance too low",
            "credits required",
            "credits are required",
            "no credits remaining",
            "insufficient quota",
            "exceeded your current quota",
            "exceeded your usage limit",
            "reached your usage limit",
            "hit your usage limit",
            "hit your chatgpt usage limit",
            "hit your codex usage limit",
            "hit your claude usage limit",
            "hit your 5 hour usage limit",
            "hit your claude limit",
            "hit your weekly limit",
            "reached its usage limit",
            "exceeded your quota",
            "exceeded your billing limit",
            "reached your billing limit",
            "reached your specified api usage limits",
            "reached your specified workspace api usage limits",
            "usage pricing required",
            "payment required",
        ]
        .iter()
        .any(|phrase| text.contains(phrase))
            || [
                "credits",
                "credit balance",
                "prepaid balance",
                "quota",
                "billing",
                "billing quota",
                "billing limit",
                "billing cap",
                "billing hard limit",
                "spend limit",
                "spending limit",
                "spending cap",
                "spend cap",
                "usage limit",
            ]
            .iter()
            .any(|subject| {
                text.match_indices(subject).any(|(at, _)| {
                    let tail = text[at + subject.len()..].trim_start();
                    let tail = ["are ", "is ", "has been ", "have been "]
                        .iter()
                        .find_map(|prefix| tail.strip_prefix(prefix))
                        .unwrap_or(tail);
                    ["exhausted", "exceeded", "depleted", "reached", "used up"]
                        .iter()
                        .any(|word| tail.starts_with(word))
                })
            })
    };
    code.trim() == "402"
        || code.eq_ignore_ascii_case("quota_error")
        || exhausted(&code.to_ascii_lowercase())
        || exhausted(&message)
}

/// Recognize provider rejections in both notices and terminal failures. A temporary failure
/// contacting the token endpoint is not proof that the login was revoked.
pub fn auth_required(code: &str, message: &str) -> bool {
    static AUTH: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?i)(?:^401\b|\b(?:http|status(?:[ _]?code)?|provider error)[ _:(=]+401\b|\b401 unauthorized\b",
            r"|\b(?:unauthenticated|unauthorized|invalid_grant|invalid_token|invalid_refresh_token|invalid_api_key|account_deactivated|account_deleted|needs_auth|signed_out)\b",
            r"|\b(?:access[ _-]|refresh[ _-])?token(?: (?:has been|was|is|has))?[ _-](?:expired|revoked|invalidated|reused)\b",
            r"|\b(?:login|sign[ _-]?in|session|auth(?:entication)?)(?: (?:has|is))?[ _-](?:expired|required|failed|error)\b",
            r"|\bre[ _-]?auth(?:entication)?[ _-]required\b|\bnot (?:logged in|signed in|authenticated)\b",
            r"|\b(?:please (?:log in|sign in)|sign in again|log in again|invalid (?:x-)?api[ -]key)\b)"
        )).expect("sign-in rejection pattern")
    });
    let lower = message.to_ascii_lowercase();
    if lower.contains("mcp server") || lower.contains("mcp tool") {
        return false;
    }
    AUTH.is_match(code)
        || AUTH.is_match(&lower)
        || ([
            "failed to refresh access token",
            "could not refresh access token",
            "access token could not be refreshed",
            "token refresh failed",
            "failed to refresh token",
            "failed to refresh oauth token",
        ]
        .iter()
        .any(|phrase| lower.contains(phrase))
            && !super::active::antigravity::is_transient_transport_error(&lower)
            && !lower.contains("429")
            && !lower.contains("rate limit"))
}

pub fn auth_error(error: &Value) -> bool {
    let code = if ["code", "status", "statusCode"]
        .iter()
        .any(|key| error[*key] == 401 || error[*key] == "401")
    {
        "401"
    } else {
        error["code"].as_str().unwrap_or_default()
    };
    auth_required(code, error["message"].as_str().unwrap_or_default())
}

pub const SIGN_IN_AGAIN: &str =
    "No eligible account is available. Please sign in again in Settings > Accounts.";

pub fn explicit(error: &Value, backend: BackendId) -> bool {
    let code = error.get("code").and_then(Value::as_str).unwrap_or("");
    let message = error.get("message").and_then(Value::as_str).unwrap_or("");
    auth_error(error) || quota_reason(code, message, backend)
}

/// The notice can carry a code while the final assistant message carries just its text.
pub fn unavailable(error: &Value) -> bool {
    error["code"] == crate::agent::backends::antigravity::MODEL_NOT_FOUND
        || error["message"]
            .as_str()
            .is_some_and(crate::agent::backends::antigravity::is_unknown_model_key)
}

pub fn explicit_reason(code: &str, message: &str, backend: BackendId) -> bool {
    auth_required(code, message) || quota_reason(code, message, backend)
}

pub fn quota_reason(code: &str, message: &str, backend: BackendId) -> bool {
    if account_exhausted(code, message) {
        return true;
    }
    let code_lower = code.to_ascii_lowercase();
    let message = message.trim().to_ascii_lowercase().replace('’', "'");
    if message.contains("all available accounts have exhausted") {
        return false;
    }
    if legacy_claude_reset(&message).is_some() {
        return true;
    }
    if matches!(
        code_lower.as_str(),
        "usage_limit_reached"
            | "usagelimitexceeded"
            | "usage_limit_exceeded"
            | "resource_exhausted"
            | "rate_limit_error"
            | "rate_limit_exceeded"
            | "rate_limit"
    ) {
        return true;
    }
    if matches!(backend, BackendId::DirectApi(_))
        && (matches!(
            code_lower.as_str(),
            "429" | "http_429" | "too_many_requests"
        ) || message.contains("http 429")
            || message.contains("status 429")
            || message.contains("too many requests")
            || message.contains("rate_limit")
            || message.contains("rate limit"))
    {
        return true;
    }
    [
        "you've hit your plan limit",
        "account usage limit reached",
        "usage_limit_reached: this ",
        "you've hit your session limit",
        "you've hit your limit",
    ]
    .iter()
    .any(|text| message.contains(text))
        || [
            "resource_exhausted",
            "rate_limit_error",
            "rate_limit_exceeded",
        ]
        .iter()
        .any(|needle| message.contains(needle))
}

fn infer_omp_provider(
    account_id: &str,
    model: Option<&str>,
    error: Option<&Value>,
    accounts: &[RegisteredAccount],
    entries: &[UsageEntry],
) -> Option<String> {
    if let Some(raw_model) = model.map(str::trim).filter(|m| !m.is_empty()) {
        // A catalog ID may itself contain a slash (OpenRouter upstream IDs).
        if let Some(account) = accounts.iter().find(|a| a.id == account_id)
            && let Some(desc) = account
                .cached_models
                .iter()
                .find(|m| m.answers_to(raw_model))
        {
            if let Some(sub) = desc.sub_provider.as_deref().filter(|s| !s.is_empty()) {
                return Some(sub.to_owned());
            }
            if !desc.provider.is_empty() {
                return Some(desc.provider.clone());
            }
        }
        if let Some((prefix, _)) = raw_model.split_once('/')
            && !prefix.is_empty()
        {
            return Some(prefix.to_owned());
        }
    }
    if let Some(msg) = error
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
    {
        if msg.contains("claude") || msg.contains("anthropic") {
            return Some("anthropic".to_owned());
        }
        if msg.contains("chatgpt") || msg.contains("codex") || msg.contains("openai") {
            return Some("openai-codex".to_owned());
        }
    }
    let own: Vec<&UsageEntry> = entries
        .iter()
        .filter(|e| e.account_id == account_id)
        .collect();
    if let Some(active) = own.iter().find(|e| e.active) {
        return Some(active.provider.clone());
    }
    let first = own.first()?;
    if own.iter().all(|e| e.provider == first.provider) {
        return Some(first.provider.clone());
    }
    None
}

fn find_current_index(
    entries: &[UsageEntry],
    accounts: &[RegisteredAccount],
    req: &Request,
) -> Option<usize> {
    let explicit_provider = req
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned);
    let is_omp = accounts
        .iter()
        .find(|a| a.id == req.account_id)
        .is_some_and(|a| a.backend == BackendId::Omp);
    let target_provider = if is_omp {
        explicit_provider.or_else(|| {
            infer_omp_provider(
                &req.account_id,
                req.model.as_deref().and_then(crate::agent::concrete_model),
                req.error.as_ref(),
                accounts,
                entries,
            )
        })
    } else {
        explicit_provider
    };
    let mut matches = entries.iter().enumerate().filter(|(_, e)| {
        e.account_id == req.account_id
            && (e.backend != BackendId::Omp
                || target_provider.as_deref() == Some(e.provider.as_str())
                || (e.provider == "omp"
                    && e.state == UsageState::NoData
                    && target_provider.is_some()
                    && !entries.iter().any(|other| {
                        other.account_id == req.account_id
                            && target_provider.as_deref() == Some(other.provider.as_str())
                    })))
    });
    let (mut index, _) = matches.next()?;
    if matches.next().is_some() {
        let active = entries.iter().position(|e| {
            e.account_id == req.account_id && e.provider == entries[index].provider && e.active
        })?;
        index = active;
    }
    Some(index)
}

fn parse_error_reset(
    error: &Value,
    current: &UsageEntry,
    model: Option<&str>,
    cooldowns: &BTreeMap<String, BTreeMap<String, u64>>,
    now: u64,
) -> Option<u64> {
    let msg = error.get("message").and_then(Value::as_str);
    error
        .get("resetsAtMs")
        .and_then(Value::as_u64)
        .filter(|at| *at > now)
        .or_else(|| {
            error
                .get("resets_at")
                .and_then(Value::as_u64)
                .and_then(|s| s.checked_mul(1000))
                .filter(|at| *at > now)
        })
        .or_else(|| {
            msg.and_then(crate::agent::turn_state::resets_at_ms)
                .filter(|at| *at > now)
        })
        .or_else(|| crate::resume::retry_after_ms(msg).map(|ms| now.saturating_add(ms as u64)))
        .or_else(|| {
            msg.and_then(|m| legacy_claude_reset(&m.trim().to_ascii_lowercase()))
                .filter(|at| *at > now)
        })
        .or_else(|| available_at_for(current, model, cooldowns, now))
}

/// Called under the rotation lock. Apply a rejection even when the turn has
/// ended and the next account won't be selected until another prompt arrives.
fn snapshot(
    book: &UsageBook,
    accounts: &[RegisteredAccount],
    req: &Request,
    now: u64,
    only_provider: Option<&str>,
) -> Option<(Vec<UsageEntry>, usize)> {
    let mut entries = book
        .account_overview(accounts, Default::default(), now, Some(req))
        .entries;
    // Constrain the eligible sign-ins before ranking. Excluding an entire
    // profile here would also remove its selected subscription.
    if let Some(provider) = only_provider {
        entries.retain(|entry| entry.provider == provider);
    }
    let index = find_current_index(&entries, accounts, req)?;
    if let Some(error) = &req.error {
        let current = &entries[index];
        if auth_error(error) {
            // Persist only a stable reason, never the provider response. Stock
            // profiles may still serve other independent provider sign-ins.
            let key = if current.backend == BackendId::Omp {
                super::book::omp_key(&current.account_id, &current.provider, None)
            } else {
                current.account_id.clone()
            };
            book.record_failure(&key, "signed_out", true, now);
            let provider = current.provider.clone();
            for entry in &mut entries {
                if entry.account_id == req.account_id && entry.provider == provider {
                    entry.state = UsageState::AuthExpired;
                }
            }
            return Some((entries, index));
        }
        if !explicit(error, current.backend) {
            return None;
        }
        let model = req.model.as_deref().and_then(crate::agent::concrete_model);
        let until = parse_error_reset(error, current, model, &book.active_cooldowns(now), now)
            .unwrap_or_else(|| now.saturating_add(DEFAULT_COOLDOWN_MS));
        book.reject(current, &cooldown_scope(current, model), model, until, now);
    }
    Some((entries, index))
}

pub fn record_rejection(
    registry: &crate::accounts::AccountRegistry,
    req: &Request,
) -> Result<(), Fault> {
    let accounts = registry
        .list_with_catalog_refresh(false)
        .map_err(|e| Fault::new("accounts_store", e))?
        .accounts;
    let book = super::book_for_dir(registry.user_data());
    let _decision = book.rotation.relock();
    if let Some((entries, index)) = snapshot(&book, &accounts, req, crate::clock::now_ms(), None)
        && matches!(entries[index].backend, BackendId::ProviderCli(_))
        && req.error.as_ref().is_some_and(auth_error)
    {
        // CLI sign-in and verification restore Ready and clear the book together.
        registry.record_sign_in(&req.account_id, false);
    }
    Ok(())
}

/// A role is bound by the host on a fresh delegation. Ordinary sessions, manual
/// model requests and the public rotation RPC never supply a worker pool.
#[derive(Clone, Default)]
pub struct WorkerPool {
    pub role: String,
    pub slot: u64,
    pub nature: Option<super::distribution::Nature>,
    pub pinned: Option<BackendId>,
    pub load: BTreeMap<String, usize>,
    pub tried_providers: Vec<String>,
}

impl WorkerPool {
    /// Capability preflight only reads assignments. Commit a real launch under
    /// the rotation lock so the next worker sees this pick.
    pub fn launch(
        &self,
        book: &UsageBook,
        accounts: &[RegisteredAccount],
        models: &[&AccountModelRef],
        strategy: RotationStrategy,
        commit: bool,
    ) -> Result<AccountModelRef, &'static str> {
        let _guard = book.rotation.relock();
        let now = crate::clock::now_ms();
        let request = Request::default();
        let entries = if commit {
            book.account_overview(accounts, Default::default(), now, Some(&request))
                .entries
        } else {
            book.probe_entries(accounts, now, &request)
        };
        let snapshot = Ranking {
            entries: &entries,
            accounts,
            assignments: &book.assignments_snapshot(),
            cooldowns: &book.active_cooldowns(now),
            now,
        };
        let (choice, _) = self
            .choose(&snapshot, models, strategy, None)
            .ok_or_else(|| {
                if entries.iter().any(|entry| {
                    entry.state == UsageState::AuthExpired
                        && self.pinned.is_none_or(|backend| backend == entry.backend)
                        && models.iter().any(|model| {
                            entry.account_id == model.account_id
                                && model
                                    .sub_provider
                                    .as_deref()
                                    .is_none_or(|p| p == entry.provider)
                        })
                }) {
                    SIGN_IN_AGAIN
                } else {
                    "No eligible account has available quota."
                }
            })?;
        if commit {
            book.record_assignment(&choice.account_id, now);
        }
        Ok(choice)
    }

    // A metered image route needs its own explicit pool entry. It cannot be
    // added as an implicit sibling of an authorized subscription.
    fn implicit_sibling(&self, entry: &UsageEntry) -> bool {
        self.role != "image"
            || crate::agent::image_generation::subscription(entry.backend, Some(&entry.provider))
    }

    fn choose<'a>(
        &self,
        ranking: &Ranking<'a>,
        models: &[&AccountModelRef],
        strategy: RotationStrategy,
        failed: Option<(&UsageEntry, &Request)>,
    ) -> Option<(AccountModelRef, &'a UsageEntry)> {
        use super::distribution::{Candidate, pick};
        let mut facts = Vec::new();
        let mut choices = Vec::new();
        for &member in models {
            let Some(id) = crate::agent::concrete_model(&member.model_id) else {
                continue;
            };
            let req = Request {
                account_id: member.account_id.clone(),
                provider: member.sub_provider.clone(),
                model: Some(id.to_owned()),
                ..Default::default()
            };
            let Some(source) = ranking.accounts.iter().find(|a| a.id == member.account_id) else {
                continue;
            };
            // The representative names the catalog and endpoint even when disabled.
            // Only enabled, ready entries from the usage book can be destinations.
            let disabled;
            let anchor = if let Some(index) =
                find_current_index(ranking.entries, ranking.accounts, &req)
            {
                &ranking.entries[index]
            } else if !source.enabled {
                disabled =
                    super::book::unmeasured(source, member.sub_provider.as_deref(), ranking.now);
                &disabled
            } else {
                continue;
            };
            let excluded =
                |e: &UsageEntry| failed.is_some_and(|(_, req)| req.excludes(e, Some(id)));
            let siblings = ranking.siblings(anchor, Some(id), excluded, Some(source), |e| {
                self.pinned.is_none_or(|backend| backend == e.backend)
                    && (same_selection(e, anchor) || self.implicit_sibling(e))
                    && failed.is_none_or(|(current, req)| {
                        if req.phase == Some(RotationPhase::Unavailable) {
                            return ranking.offers(e, id);
                        }
                        if current.state == UsageState::AuthExpired {
                            return !same_selection(e, current);
                        }
                        e.account_id != current.account_id
                            && provider_of(e) != provider_of(current)
                            && !self.tried_providers.iter().any(|p| p == provider_of(e))
                    })
            });
            let Some(&best) = siblings.first() else {
                continue;
            };
            let target = if strategy == RotationStrategy::Drain {
                siblings
                    .iter()
                    .copied()
                    .find(|e| same_selection(e, anchor))
                    .unwrap_or(best)
            } else {
                best
            };
            let mut choice = member.clone();
            if !same_selection(target, anchor) {
                let dest = ranking
                    .accounts
                    .iter()
                    .find(|a| a.id == target.account_id)?;
                choice.account_id.clone_from(&target.account_id);
                if let Some(row) = destination_model(source, anchor, dest, target, id) {
                    choice.model_id.clone_from(&row.id);
                    choice.sub_provider = destination_provider(dest, row);
                }
            }
            facts.push(Candidate::group(
                member,
                siblings.into_iter().map(|entry| {
                    let rank = quota_rank(entry, Some(id), ranking.now);
                    let measured = (rank.band < 2).then_some((rank.headroom, rank.band == 1));
                    (entry.account_id.as_str(), measured)
                }),
                &self.load,
            ));
            choices.push((choice, target));
        }
        let index = pick(Some(&self.role), self.nature, self.slot, &facts)?;
        Some(choices.swap_remove(index))
    }
}

/// Core rotation decision function. Automatic account rotation is always ON.
pub(super) fn decide(
    book: &UsageBook,
    accounts: &[RegisteredAccount],
    req: &Request,
    strategy: RotationStrategy,
    now: u64,
) -> Value {
    decide_scoped(book, accounts, req, strategy, now, None, None)
}

/// Image requests may switch accounts but must never switch from a selected
/// subscription to a metered provider in the very same profile.
pub(crate) fn registered_on_provider(
    registry: &crate::accounts::AccountRegistry,
    accounts: &[RegisteredAccount],
    req: &Request,
) -> Result<Value, Fault> {
    let strategy = effective_strategy(registry, req.strategy)?;
    Ok(decide_scoped(
        &super::book_for_dir(registry.user_data()),
        accounts,
        req,
        strategy,
        crate::clock::now_ms(),
        req.provider.as_deref(),
        None,
    ))
}

fn decide_scoped(
    book: &UsageBook,
    accounts: &[RegisteredAccount],
    req: &Request,
    strategy: RotationStrategy,
    now: u64,
    only_provider: Option<&str>,
    routing: Option<(&OrchestrationConfig, Option<&WorkerPool>)>,
) -> Value {
    // A decision is one operation per profile: the next worker must see the cooldown
    // and the assignment together, even when both rejected the same account at once.
    let _decision = book.rotation.relock();
    let Some((entries, index)) = snapshot(book, accounts, req, now, only_provider) else {
        return json!({"action":"stay"});
    };
    let model = req.model.as_deref().and_then(crate::agent::concrete_model);
    let cooldowns = book.active_cooldowns(now);
    let assignments = book.assignments_snapshot();
    let phase = req.phase.unwrap_or(if req.error.is_some() {
        RotationPhase::Error
    } else {
        RotationPhase::TurnStart
    });
    let current = &entries[index];
    let worker = routing.and_then(|(config, pool)| pool.map(|p| (p, config)));
    let unavailable = phase == RotationPhase::Unavailable;
    let ranking = Ranking {
        entries: &entries,
        accounts,
        assignments: &assignments,
        cooldowns: &cooldowns,
        now,
    };
    let pick_best = |include_current| {
        ranking
            .siblings(
                current,
                model,
                |e| req.excludes(e, model),
                None,
                |e| {
                    (include_current || !same_selection(e, current))
                        && (!unavailable || model.is_some_and(|id| ranking.offers(e, id)))
                        && worker.is_none_or(|(pool, config)| {
                            let implicit = pool.implicit_sibling(e);
                            let explicit = || {
                                config.role_models(&pool.role).any(|r| {
                                    r.account_id == e.account_id
                                        && Some(r.model_id.as_str()) == model
                                        && (e.backend != BackendId::Omp
                                            || r.sub_provider.as_deref() == Some(&e.provider))
                                })
                            };
                            pool.pinned.is_none_or(|backend| backend == e.backend)
                                && (implicit || explicit())
                                && (provider_of(e) == provider_of(current)
                                    || !pool.tried_providers.iter().any(|p| p == provider_of(e)))
                        })
                },
            )
            .into_iter()
            .next()
    };
    let auth = current.state == UsageState::AuthExpired;
    let with_reason = |mut decision: Value| {
        if auth {
            decision["authExpired"] = json!(true);
        }
        decision
    };
    let switch = |next: &UsageEntry| {
        book.record_assignment(&next.account_id, now);
        let mut result =
            json!({"action":"switch","accountId":next.account_id,"label":next.account_label});
        if let Some(id) = model
            && let Some(source) = accounts.iter().find(|a| a.id == current.account_id)
            && let Some(dest) = accounts.iter().find(|a| a.id == next.account_id)
            && let Some(row) = destination_model(source, current, dest, next, id)
        {
            result["modelId"] = json!(row.id);
            result["subProvider"] = json!(destination_provider(dest, row));
        }
        with_reason(result)
    };
    let current_exhausted = is_exhausted(current, model, &cooldowns, now);
    let current_excluded = req.excludes(current, model);

    if unavailable
        || current_exhausted
        || current_excluded
        || !eligible_state(&current.state)
        || phase == RotationPhase::Error
    {
        if let Some(next) = pick_best(false) {
            return switch(next);
        }
        // A failed usage probe alone does not make the last login unusable.
        if matches!(current.state, UsageState::RefreshFailed { .. })
            && !current_exhausted
            && !current_excluded
            && phase != RotationPhase::Error
            && !unavailable
        {
            return json!({"action":"stay"});
        }
        // A role pool belongs to its delegated worker only. Explicit fallbacks
        // take precedence and stay inside the same assignment lock.
        let alternative = routing.and_then(|(config, pool)| {
            if unavailable && let Some(next) = ranking.fallback(req, config, pool) {
                return Some(next);
            }
            let pool = pool?;
            pool.choose(
                &ranking,
                &config.role_models(&pool.role).collect::<Vec<_>>(),
                strategy,
                Some((current, req)),
            )
        });
        if let Some((choice, target)) = alternative {
            book.record_assignment(&target.account_id, now);
            return with_reason(
                json!({"action":"switch","accountId":target.account_id,"label":target.account_label,
                "modelId":choice.model_id,"subProvider":choice.sub_provider}),
            );
        }
        let reset = entries
            .iter()
            .filter(|e| scope_matches(current, e, accounts, model))
            .filter_map(|e| available_at_for(e, model, &cooldowns, now))
            .min();
        return with_reason(json!({"action":"stop","resetAtMs":reset}));
    }

    match phase {
        RotationPhase::Spawn => {
            if strategy == RotationStrategy::Drain {
                return json!({"action":"stay"});
            }
            if let Some(best) = pick_best(true) {
                if !same_selection(best, current) {
                    return switch(best);
                }
                book.record_assignment(&best.account_id, now);
            }
            json!({"action":"stay"})
        }
        RotationPhase::TurnStart => {
            if strategy == RotationStrategy::Drain {
                return json!({"action":"stay"});
            }
            let Some(best) = pick_best(false) else {
                return json!({"action":"stay"});
            };
            let cur_rank = quota_rank(current, model, now);
            let best_rank = quota_rank(best, model, now);
            let proactive_switch = best_rank.band < cur_rank.band
                || (cur_rank.band <= 1
                    && best_rank.band <= cur_rank.band
                    && ((cur_rank.score <= 0.0 && best_rank.score > 0.0)
                        || (cur_rank.score > 0.0
                            && best_rank.score >= cur_rank.score * TURN_START_DRAIN_MARGIN)));
            if proactive_switch {
                return switch(best);
            }
            json!({"action":"stay"})
        }
        RotationPhase::Error | RotationPhase::Unavailable => unreachable!("handled above"),
    }
}

fn strategy_from_prefs(user_data: &std::path::Path) -> Option<RotationStrategy> {
    let prefs_file = user_data.join("prefs.json");
    let path_str = prefs_file.to_str()?;
    let value = crate::prefs::get(path_str, "accountRotation").ok()??;
    RotationStrategy::from_written(&value)
}

pub fn effective_strategy(
    registry: &crate::accounts::AccountRegistry,
    req_strategy: Option<RotationStrategy>,
) -> Result<RotationStrategy, Fault> {
    if let Some(strategy) = req_strategy {
        return Ok(strategy);
    }
    let orch = registry
        .orchestration_get()
        .map_err(|e| Fault::new("orchestration_store", e))?;
    if orch.revision > 0 || orch.config.rotation_strategy != RotationStrategy::Quota {
        return Ok(orch.config.rotation_strategy);
    }
    Ok(strategy_from_prefs(registry.user_data()).unwrap_or(orch.config.rotation_strategy))
}

pub fn registered(
    registry: &crate::accounts::AccountRegistry,
    req: &Request,
) -> Result<Value, Fault> {
    registered_for_worker(registry, req, None)
}

pub fn registered_for_worker(
    registry: &crate::accounts::AccountRegistry,
    req: &Request,
    worker: Option<&WorkerPool>,
) -> Result<Value, Fault> {
    let strategy = effective_strategy(registry, req.strategy)?;
    let accounts = registry
        .list()
        .map_err(|e| Fault::new("accounts_store", e))?
        .accounts;
    let book = super::book_for_dir(registry.user_data());
    let now = crate::clock::now_ms();
    if worker.is_none() && req.phase != Some(RotationPhase::Unavailable) {
        return Ok(decide(&book, &accounts, req, strategy, now));
    }
    let config = registry
        .orchestration_get()
        .map_err(|e| Fault::new("orchestration_store", e))?
        .config;
    Ok(decide_scoped(
        &book,
        &accounts,
        req,
        strategy,
        now,
        None,
        Some((&config, worker)),
    ))
}

pub(super) fn rpc(call: Call) -> Answer {
    let params = call.params::<Request>();
    Box::pin(async move {
        let req = params?;
        let registry = crate::accounts::shared_registry();
        let decision = registered(&registry, &req)?;
        // When an error failover happens, trigger a non-blocking, rate-limit-safe background usage
        // refresh so subsequent rotation decisions see up-to-date readings instead of stale cache.
        if req.error.is_some() && decision["action"] != "stay" {
            let book = super::book_for_dir(registry.user_data());
            tokio::spawn(async move {
                super::active::refresh(&registry, &book, &super::active::RefreshOptions::default())
                    .await;
            });
        }
        Reply::json(&decision)
    })
}
