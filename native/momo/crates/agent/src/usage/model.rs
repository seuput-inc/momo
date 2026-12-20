//! Wire types of the usage overview: what the status bar strip, the usage popover and Insights › Usage draw.
//!
//! One [`UsageEntry`] per measured account the person registered (Account-First, #58): a provider CLI or Direct API
//! account is one entry, an OMP account one entry per provider sign-in its omp reports. Every field is camelCase on
//! the wire, every enum snake_case (`src/shared/usage-overview.ts` mirrors them).

use serde::{Deserialize, Serialize};

use crate::agent::types::BackendId;

/// What a window measures over: the UI names it in the UI language from this, not from a provider's wording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowKind {
    FiveHour,
    Daily,
    Weekly,
    Monthly,
    /// A cap of one model inside the account (Claude's weekly Fable cap): `label` names the model.
    Model,
    Other,
}

impl WindowKind {
    /// Sort rank of a whole-account window by length (a model cap after all of them).
    pub fn rank(self) -> u8 {
        match self {
            Self::FiveHour => 0,
            Self::Daily => 1,
            Self::Weekly => 2,
            Self::Monthly => 3,
            Self::Other => 4,
            Self::Model => 5,
        }
    }
}

/// What the provider said of a window besides its share.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowStatus {
    #[default]
    Ok,
    Warning,
    Exhausted,
}

impl WindowStatus {
    pub fn from_used(used: f64) -> Self {
        if used >= 1.0 {
            Self::Exhausted
        } else {
            Self::Ok
        }
    }
}

/// One rate-limit window of an account.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageWindow {
    /// Stable within its entry (`5h`, `7d`, `7d:fable`): what history samples name.
    pub id: String,
    pub kind: WindowKind,
    /// A model cap's model ("Fable"); a provider's own label for an `other` window; empty otherwise.
    #[serde(default)]
    pub label: String,
    /// Share used, 0 and up (above 1 is overage); `None` when the provider gave only a status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub status: WindowStatus,
    /// The quota pool the window belongs to when one account has several of each length (Antigravity's "Gemini" and
    /// "Claude/GPT" pools): the UI names the window "<group> <length>".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

impl UsageWindow {
    pub(super) fn exhausted(&self) -> bool {
        self.status == WindowStatus::Exhausted || self.used.is_some_and(|v| v >= 1.0)
    }
}

/// A subscription plan's tier, when the provider names one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanTier {
    Free,
    Plus,
    Pro,
    Max,
    Ultra,
    Team,
    Business,
    Enterprise,
    Other,
}

/// The plan badge: the tier, and the provider's own label ("Max 20x") for what the tier alone does not say.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsagePlan {
    pub tier: PlanTier,
    pub label: String,
}

/// Where a reading came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageSource {
    /// Stock omp's usage readers, through `omp usage` or a tab's bridge (`get_usage`).
    OmpStock,
    /// Claude Code's `rate_limit_event` lines while a turn runs.
    ClaudeStream,
    /// Codex app-server's `account/rateLimits/updated` notifications.
    CodexRateLimits,
    /// The core's own read of Claude's OAuth usage endpoint with the account's stored sign-in (`active/claude.rs`).
    ClaudeOauth,
    /// The core's own read of ChatGPT's Codex usage endpoint with the account's `auth.json` (`active/codex.rs`).
    CodexUsage,
    /// The core's own `agy -p /usage` run in the account's environment (`active/antigravity.rs`).
    AntigravityCli,
}

/// Why an entry has no figures, or that it has them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum UsageState {
    Ok,
    /// Registered and usable, but nothing measured it yet.
    NoData,
    /// The account has no subscription windows to measure (a Direct API key).
    Unsupported,
    /// The last read failed; earlier figures, if any, stay beside it.
    RefreshFailed {
        message: String,
    },
    /// The provider sign-in is gone or expired: the person signs in again.
    AuthExpired,
}

/// One measured account (or one provider sign-in of an OMP account).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_account_id: Option<String>,
    /// `<accountId>` for a single-provider account, `<accountId>/<provider>/<credential>` for an OMP sign-in.
    pub key: String,
    pub account_id: String,
    /// The label the person gave the account.
    pub account_label: String,
    pub backend: BackendId,
    /// The provider id the figures are for: an omp provider id (`anthropic`, `openai-codex`) for an OMP entry, the
    /// backend's provider (`claude_code`, `codex`, `anthropic`) otherwise.
    pub provider: String,
    /// The sign-in inside an OMP account (its address), when it names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<UsagePlan>,
    /// Whole-account windows shortest first, then model caps.
    pub windows: Vec<UsageWindow>,
    pub state: UsageState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at_ms: Option<u64>,
    /// The tightest share used of any window (a passed reset reads 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak: Option<f64>,
    /// The whole-account window the row leads with (its share and reset), else the tightest model cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary: Option<String>,
    /// When the primary window resets, else the soonest reset still ahead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_reset_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<UsageSource>,
    /// What an OMP sign-in has left to spend besides its windows, as stock's report names it (`AccountCredits`:
    /// `balance`, `monthlyCap` or `unlimited`), passed through unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits: Option<serde_json::Value>,
    /// The sign-in its omp runs on now (stock's `active`): the one an OMP account's sessions use.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub active: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortKey {
    #[default]
    Usage,
    Name,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    #[default]
    Desc,
    Asc,
}

/// The popover's order: by tightest window (most used first by default) or by name.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSort {
    #[serde(default)]
    pub key: SortKey,
    #[serde(default)]
    pub order: SortOrder,
}

/// `usage:overview`'s answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageOverview {
    pub entries: Vec<UsageEntry>,
    /// Enabled registered accounts: 0 is the "add an account" state, not an error.
    pub account_count: usize,
    pub generated_at_ms: u64,
    pub sort: UsageSort,
}

/// One window's share at one time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSample {
    pub at_ms: u64,
    pub key: String,
    pub window: String,
    pub used: f64,
}

/// `usage:history`'s answer, oldest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageHistory {
    pub samples: Vec<UsageSample>,
    pub since_ms: u64,
}

/// What a feeder stores for one entry key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reading {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<UsagePlan>,
    pub windows: Vec<UsageWindow>,
    pub fetched_at_ms: u64,
    pub source: UsageSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub active: bool,
}
