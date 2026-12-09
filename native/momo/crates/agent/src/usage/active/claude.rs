//! Claude's usage read: the account's stored OAuth sign-in against Claude's usage endpoint (Orca's
//! `claude-active-usage-fetch.ts`, `claude-oauth-usage-request.ts`, `claude-oauth-credentials.ts` and
//! `runtime-auth/keychain.ts`, MIT; see `mod.rs`).
//!
//! The sign-in is the one Claude Code keeps for the account: on macOS the Keychain item `Claude Code-credentials`
//! (`-<first 8 hex of sha256(CLAUDE_CONFIG_DIR)>` for an account with its own config folder), read with
//! `/usr/bin/security` under this process's own `HOME` and user, and `<config dir>/.credentials.json`. When an access
//! token is expired or rejected with 401, [`super::claude_oauth`] refreshes it at most once under a per-account lock
//! (in-process mutex + cross-process file lock + double-checked read) and persists the rotated token atomically so
//! Momo and `claude` CLI stay consistent.
//!
//! A seat without a 5-hour or weekly window (an Enterprise seat) is bound by its monthly spend cap alone (`spend`, or
//! the older `extra_usage`): that cap is its monthly window, as Orca draws it. Beside plan windows spend is overage and
//! is not drawn.

use std::future::Future;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::claude_oauth::{self, EnsureOutcome};
use super::oauth;
use super::{HttpAnswer, Outcome, Target, reset_ms};
use crate::usage::model::{
    PlanTier, Reading, UsagePlan, UsageSource, UsageWindow, WindowKind, WindowStatus,
};
use crate::usage::normalize::capitalize;

const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const HOUR_MS: u64 = 60 * 60 * 1000;
const WEEK_MS: u64 = 7 * 24 * HOUR_MS;
const MONTH_MS: u64 = 30 * 24 * HOUR_MS;

/// The parts of a stored Claude sign-in a usage read needs. The token never leaves this module's request.
#[derive(Clone, PartialEq)]
pub struct Credentials {
    pub token: String,
    pub refreshable: bool,
    pub access_expires_ms: Option<u64>,
    pub refresh_expires_ms: Option<u64>,
    pub plan: Option<UsagePlan>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("token", &"[REDACTED]")
            .field("refreshable", &self.refreshable)
            .field("access_expires_ms", &self.access_expires_ms)
            .field("plan", &self.plan)
            .finish()
    }
}

impl Credentials {
    /// Whether Claude Code renews this sign-in on its next run: a refresh token that has not expired.
    pub fn renewable(&self, now: u64) -> bool {
        self.refreshable && self.refresh_expires_ms.is_none_or(|at| at > now)
    }

    /// Whether Claude Code can still run on this sign-in: an access token in date, or one it renews.
    pub fn usable(&self, now: u64) -> bool {
        self.access_expires_ms.is_none_or(|at| at > now) || self.renewable(now)
    }
}

/// Claude Code's stored credentials JSON (`{"claudeAiOauth": {...}}`); `None` without an access token.
#[cfg(any(test, feature = "test-support"))]
pub fn parse_credentials(raw: &str) -> Option<Credentials> {
    claude_oauth::parse_raw_credentials(raw).map(|raw| raw.credentials)
}

/// The plan Claude Code wrote beside the token. Claude Code still stores the old Max tiers: `max` with a `max_20x`
/// rate-limit tier is what Anthropic now sells as Ultra, `max_5x` (or no multiplier) as Max (Orca's
/// `usage-roster-formatting.ts`).
pub fn claude_plan(subscription: Option<&str>, tier: Option<&str>) -> Option<UsagePlan> {
    let plan = subscription
        .map(str::trim)
        .filter(|plan| !plan.is_empty())?;
    let multiplier = tier.and_then(|tier| {
        let lower = tier.trim().to_ascii_lowercase();
        let at = lower.rfind("max_")?;
        let rest = &lower[at + 4..];
        (rest.ends_with('x') && rest[..rest.len() - 1].chars().all(|c| c.is_ascii_digit()))
            .then(|| rest.to_owned())
    });
    let lower = plan.to_ascii_lowercase();
    if lower == "max" || lower.starts_with("max_") {
        let multiplier = multiplier.or_else(|| lower.strip_prefix("max_").map(str::to_owned));
        return Some(if multiplier.as_deref() == Some("20x") {
            UsagePlan {
                tier: PlanTier::Ultra,
                label: "Ultra".to_owned(),
            }
        } else {
            UsagePlan {
                tier: PlanTier::Max,
                label: "Max".to_owned(),
            }
        });
    }
    crate::usage::normalize::parse_plan(plan)
}

fn window(
    id: String,
    kind: WindowKind,
    label: String,
    length: u64,
    raw: &Value,
) -> Option<UsageWindow> {
    let obj = raw.as_object()?;
    let percent = obj
        .get("utilization")
        .or_else(|| obj.get("used_percentage"))
        .or_else(|| obj.get("percent"))
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())?;
    let used = (percent / 100.0).max(0.0);
    Some(UsageWindow {
        id,
        kind,
        label,
        used: Some(used),
        resets_at_ms: reset_ms(obj.get("resets_at")),
        duration_ms: Some(length),
        status: WindowStatus::from_used(used),
        group: None,
    })
}

/// Claude's usage answer as windows: `five_hour`, `seven_day`, then each model's weekly cap (`limits[]` of kind
/// `weekly_scoped`, `seven_day_<model>`, `<model>_weekly`) under the id a `rate_limit_event` gives it (`7d:<model>`),
/// so the stream's updates and this read land on one window.
pub fn parse_usage(body: &Value) -> Vec<UsageWindow> {
    let mut windows = Vec::new();
    if let Some(five) = body.get("five_hour").and_then(|raw| {
        window(
            "5h".into(),
            WindowKind::FiveHour,
            String::new(),
            5 * HOUR_MS,
            raw,
        )
    }) {
        windows.push(five);
    }
    if let Some(week) = body
        .get("seven_day")
        .and_then(|raw| window("7d".into(), WindowKind::Weekly, String::new(), WEEK_MS, raw))
    {
        windows.push(week);
    }
    let mut model = |name: &str, label: String, raw: &Value| {
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty() || name == "oauth_apps" || name == "cowork" {
            return;
        }
        let id = format!("7d:{name}");
        if windows.iter().any(|known| known.id == id) {
            return;
        }
        if let Some(cap) = window(id, WindowKind::Model, label, WEEK_MS, raw) {
            windows.push(cap);
        }
    };
    for limit in body
        .get("limits")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if limit.get("kind").and_then(Value::as_str) != Some("weekly_scoped") {
            continue;
        }
        let Some(display) = limit
            .pointer("/scope/model/display_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        model(&display.replace(' ', "_"), display.to_owned(), limit);
    }
    if let Some(obj) = body.as_object() {
        for (key, raw) in obj {
            let name = key
                .strip_prefix("seven_day_")
                .or_else(|| key.strip_suffix("_weekly"))
                .or_else(|| key.strip_suffix("_seven_day"));
            if let Some(name) = name {
                model(name, capitalize(name), raw);
            }
        }
    }
    if !windows.iter().any(|w| w.id == "5h" || w.id == "7d")
        && let Some(monthly) = monthly_window(body)
    {
        windows.push(monthly);
    }
    windows
}

/// An amount in major units: a bare number, or `{amount_minor, exponent}` (exponent 2 when absent, 0–6).
fn money(raw: Option<&Value>) -> Option<f64> {
    let raw = raw?;
    if let Some(number) = raw.as_f64() {
        return number.is_finite().then_some(number);
    }
    let minor = raw
        .get("amount_minor")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())?;
    let exponent = raw.get("exponent").map_or(Some(2), Value::as_u64)?;
    (exponent <= 6).then(|| minor / 10f64.powi(exponent as i32))
}

/// The share of the monthly spend cap used, from `spend` (`limit` or `cap.money`, `used`, `percent`) or the older
/// `extra_usage` (`monthly_limit`, `used_credits` in minor units of `decimal_places`, `utilization`).
fn spend_used(body: &Value) -> Option<f64> {
    let clamp = |percent: f64| percent.clamp(0.0, 100.0);
    if let Some(spend) = body.get("spend") {
        let limit = money(spend.get("limit")).or_else(|| money(spend.pointer("/cap/money")));
        let spent = money(spend.get("used"));
        let percent = spend
            .get("percent")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .map(clamp)
            .or_else(|| match (limit, spent) {
                (Some(limit), Some(spent)) if limit > 0.0 => Some(clamp(spent / limit * 100.0)),
                _ => None,
            });
        if let (Some(limit), Some(percent)) = (limit, percent)
            && limit > 0.0
        {
            return Some(percent / 100.0);
        }
    }
    let extra = body.get("extra_usage")?;
    let exponent = extra
        .get("decimal_places")
        .and_then(Value::as_u64)
        .unwrap_or(2)
        .min(6) as i32;
    let minor = |key: &str| {
        extra
            .get(key)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .map(|amount| amount / 10f64.powi(exponent))
    };
    let limit = minor("monthly_limit").filter(|limit| *limit > 0.0)?;
    let percent = match minor("used_credits") {
        Some(spent) => clamp(spent / limit * 100.0),
        None => clamp(
            extra
                .get("utilization")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())?,
        ),
    };
    Some(percent / 100.0)
}

/// The monthly spend cap as a window.
fn monthly_window(body: &Value) -> Option<UsageWindow> {
    let used = spend_used(body)?;
    Some(UsageWindow {
        id: "30d".to_owned(),
        kind: WindowKind::Monthly,
        label: String::new(),
        used: Some(used),
        resets_at_ms: None,
        duration_ms: Some(MONTH_MS),
        status: WindowStatus::from_used(used),
        group: None,
    })
}

fn is_permanent_auth_body(body: &[u8]) -> bool {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    let text = [
        value.pointer("/error/type").and_then(Value::as_str),
        value.pointer("/error/code").and_then(Value::as_str),
        value.pointer("/error/message").and_then(Value::as_str),
        value.get("error").and_then(Value::as_str),
        value.get("error_description").and_then(Value::as_str),
        value.get("message").and_then(Value::as_str),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" ")
    .to_ascii_lowercase();
    [
        "revoked",
        "invalid_grant",
        "refresh_token_reused",
        "refresh_token_expired",
        "refresh_token_invalidated",
        "account_deactivated",
        "account_deleted",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

fn is_scope_error(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| {
            value
                .pointer("/error/message")
                .or_else(|| value.get("message"))
                .and_then(Value::as_str)
                .map(|s| s.to_ascii_lowercase().contains("scope"))
        })
        .unwrap_or(false)
}

/// What a non-success answer means for this sign-in.
#[cfg(any(test, feature = "test-support"))]
pub fn classify(status: u16, body: &[u8], credentials: &Credentials, now: u64) -> Outcome {
    classify_with_retry_after(status, body, None, credentials, now)
}

pub fn classify_with_retry_after(
    status: u16,
    body: &[u8],
    retry_after_ms: Option<u64>,
    credentials: &Credentials,
    now: u64,
) -> Outcome {
    match status {
        401 | 403 if is_scope_error(body) => Outcome::failed("signin_scope"),
        401 => {
            let renewable = credentials.renewable(now) && !is_permanent_auth_body(body);
            if renewable {
                Outcome::failed("renews_on_run")
            } else {
                Outcome::signed_out("signed_out")
            }
        }
        429 => Outcome::rate_limited_for(retry_after_ms),
        _ => Outcome::failed(format!("http:{status}")),
    }
}

/// The reading of a successful answer.
pub fn reading(body: &Value, plan: Option<UsagePlan>, now: u64) -> Reading {
    Reading {
        provider: "claude_code".to_owned(),
        credential: None,
        plan,
        windows: parse_usage(body),
        fetched_at_ms: now,
        source: UsageSource::ClaudeOauth,
        credits: None,
        active: false,
    }
}

/// The Keychain service names Claude Code may have filed the account's sign-in under: its config folder as given and
/// as the file system resolves it, each scoped (`-<8 hex>`); the unscoped item only for this computer's own sign-in.
#[cfg(any(test, feature = "test-support"))]
pub fn keychain_services(config_dir: Option<&Path>) -> Vec<String> {
    claude_oauth::keychain_services(config_dir)
}

/// The account's config folder: its isolated `CLAUDE_CONFIG_DIR`, else `None` (this computer's own sign-in).
fn config_dir(target: &Target) -> Option<PathBuf> {
    target
        .env
        .get("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
}

/// Where the account's stored sign-in was looked for.
#[derive(Debug, PartialEq)]
pub(super) enum Stored {
    #[allow(dead_code)]
    Found(Credentials),
    /// Nowhere: the account has no sign-in.
    None,
    /// Not in the file, and the Keychain did not answer: unknown, never taken for a lost sign-in.
    Unknown,
}

/// The sign-in Claude Code keeps in `file` (`.credentials.json`), when it is a plain file of sane size holding one.
pub fn credentials_file(file: &Path) -> Option<Credentials> {
    claude_oauth::read_raw_file(file).map(|raw| raw.credentials)
}

/// What a read finds when the stored sign-in is not there (`Stored::None`) or cannot be looked at (`Stored::Unknown`).
pub(super) fn without_credentials(isolated: bool, stored: &Stored) -> Outcome {
    match stored {
        // This computer's own Claude may run on an API key: no plan to measure, not a lost sign-in.
        _ if !isolated => Outcome::Skipped,
        Stored::Unknown => Outcome::failed("credential"),
        _ => Outcome::signed_out("signed_out"),
    }
}

fn outcome_from_ensure(
    isolated: bool,
    outcome: EnsureOutcome,
) -> Result<Credentials, Box<Outcome>> {
    match outcome {
        EnsureOutcome::Ready(credentials) => Ok(credentials),
        EnsureOutcome::Missing => Err(Box::new(without_credentials(isolated, &Stored::None))),
        EnsureOutcome::Unknown => Err(Box::new(without_credentials(isolated, &Stored::Unknown))),
        EnsureOutcome::RateLimited(retry_after_ms) => {
            Err(Box::new(Outcome::rate_limited_for(retry_after_ms)))
        }
        EnsureOutcome::Transient(code) => Err(Box::new(Outcome::failed(code))),
        EnsureOutcome::AuthExpired(code) => Err(Box::new(Outcome::signed_out(code))),
    }
}

/// Core Claude usage read with injectable credential refresh and HTTP GET (used by production and unit tests).
pub async fn read_with<Ensure, EnsureFut, Get, GetFut>(
    isolated: bool,
    now_ms: impl Fn() -> u64,
    retry_ms: &[u64],
    ensure: Ensure,
    get: Get,
) -> Outcome
where
    Ensure: Fn(Option<String>) -> EnsureFut,
    EnsureFut: Future<Output = EnsureOutcome>,
    Get: Fn(String) -> GetFut,
    GetFut: Future<Output = Result<HttpAnswer, String>>,
{
    oauth::read_oauth_usage(
        now_ms,
        retry_ms,
        |creds: &Credentials| creds.token.as_str(),
        |body| !is_scope_error(body),
        |value, creds, now| Some(reading(value, creds.plan.clone(), now)),
        classify_with_retry_after,
        |rejected| {
            let fut = ensure(rejected);
            async move { outcome_from_ensure(isolated, fut.await) }
        },
        |creds| get(creds.token),
    )
    .await
}

pub async fn read(target: &Target) -> Outcome {
    let dir = config_dir(target);
    let user_data = target.user_data.clone();
    let dir_for_ensure = dir.clone();
    read_with(
        dir.is_some(),
        crate::clock::now_ms,
        oauth::USAGE_TRANSIENT_RETRY_MS,
        move |rejected| {
            let dir = dir_for_ensure.clone();
            let user_data = user_data.clone();
            async move {
                claude_oauth::ensure_fresh(dir.as_deref(), &user_data, rejected.as_deref()).await
            }
        },
        move |token| {
            let user_data = target.user_data.clone();
            async move {
                let bearer = format!("Bearer {token}");
                let answer = super::get_json(
                    &user_data,
                    USAGE_URL,
                    &[
                        ("authorization", bearer.as_str()),
                        ("anthropic-beta", "oauth-2025-04-20"),
                        ("user-agent", "claude-code/2.1.0"),
                        ("accept", "application/json"),
                    ],
                )
                .await;
                drop(bearer);
                answer
            }
        },
    )
    .await
}
