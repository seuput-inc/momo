//! Claude's usage read: the account's stored OAuth sign-in against Claude's usage endpoint (Orca's
//! `claude-active-usage-fetch.ts`, `claude-oauth-usage-request.ts`, `claude-oauth-credentials.ts` and
//! `runtime-auth/keychain.ts`, MIT; see `mod.rs`).
//!
//! The sign-in is the one Claude Code keeps for the account: on macOS the Keychain item `Claude Code-credentials`
//! (`-<first 8 hex of sha256(CLAUDE_CONFIG_DIR)>` for an account with its own config folder), read with
//! `/usr/bin/security` under this process's own `HOME` and user, else `<config dir>/.credentials.json`. An access token
//! past its stored expiry is not sent (Claude Code renews it the next time it runs); nothing here renews it.
//!
//! A seat without a 5-hour or weekly window (an Enterprise seat) is bound by its monthly spend cap alone (`spend`, or
//! the older `extra_usage`): that cap is its monthly window, as Orca draws it. Beside plan windows spend is overage and
//! is not drawn.

use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{Outcome, Target, reset_ms};
use crate::usage::model::{
    PlanTier, Reading, UsagePlan, UsageSource, UsageWindow, WindowKind, WindowStatus,
};

const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const KEYCHAIN_SERVICE: &str = "Claude Code-credentials";
const HOUR_MS: u64 = 60 * 60 * 1000;
const WEEK_MS: u64 = 7 * 24 * HOUR_MS;
const MONTH_MS: u64 = 30 * 24 * HOUR_MS;

/// The parts of a stored Claude sign-in a usage read needs. The token never leaves this module's request.
#[derive(Clone, PartialEq)]
pub(crate) struct Credentials {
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
    pub(crate) fn renewable(&self, now: u64) -> bool {
        self.refreshable && self.refresh_expires_ms.is_none_or(|at| at > now)
    }

    /// Whether Claude Code can still run on this sign-in: an access token in date, or one it renews.
    pub(crate) fn usable(&self, now: u64) -> bool {
        self.access_expires_ms.is_none_or(|at| at > now) || self.renewable(now)
    }
}

/// Claude Code's stored credentials JSON (`{"claudeAiOauth": {...}}`); `None` without an access token.
pub(crate) fn parse_credentials(raw: &str) -> Option<Credentials> {
    let value: Value = serde_json::from_str(raw.trim()).ok()?;
    let oauth = value.get("claudeAiOauth")?;
    let token = oauth
        .get("accessToken")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())?
        .to_owned();
    let number = |key: &str| oauth.get(key).and_then(Value::as_f64).map(|v| v as u64);
    Some(Credentials {
        token,
        refreshable: oauth
            .get("refreshToken")
            .and_then(Value::as_str)
            .is_some_and(|token| !token.is_empty()),
        access_expires_ms: number("expiresAt"),
        refresh_expires_ms: number("refreshTokenExpiresAt"),
        plan: claude_plan(
            oauth.get("subscriptionType").and_then(Value::as_str),
            oauth.get("rateLimitTier").and_then(Value::as_str),
        ),
    })
}

/// The plan Claude Code wrote beside the token. Claude Code still stores the old Max tiers: `max` with a `max_20x`
/// rate-limit tier is what Anthropic now sells as Ultra, `max_5x` (or no multiplier) as Max (Orca's
/// `usage-roster-formatting.ts`).
pub(crate) fn claude_plan(subscription: Option<&str>, tier: Option<&str>) -> Option<UsagePlan> {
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
        status: if used >= 1.0 {
            WindowStatus::Exhausted
        } else {
            WindowStatus::Ok
        },
        group: None,
    })
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().collect::<String>() + chars.as_str()
    })
}

/// Claude's usage answer as windows: `five_hour`, `seven_day`, then each model's weekly cap (`limits[]` of kind
/// `weekly_scoped`, `seven_day_<model>`, `<model>_weekly`) under the id a `rate_limit_event` gives it (`7d:<model>`),
/// so the stream's updates and this read land on one window.
pub(crate) fn parse_usage(body: &Value) -> Vec<UsageWindow> {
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
        status: if used >= 1.0 {
            WindowStatus::Exhausted
        } else {
            WindowStatus::Ok
        },
        group: None,
    })
}

/// What a non-success answer means for this sign-in.
pub(crate) fn classify(status: u16, body: &[u8], credentials: &Credentials, now: u64) -> Outcome {
    let message = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| {
            value
                .pointer("/error/message")
                .or_else(|| value.get("message"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default();
    match status {
        401 | 403 if message.to_ascii_lowercase().contains("scope") => {
            Outcome::failed("signin_scope")
        }
        401 => {
            let renewable =
                credentials.renewable(now) && !message.to_ascii_lowercase().contains("revoked");
            if renewable {
                Outcome::failed("renews_on_run")
            } else {
                Outcome::signed_out("signed_out")
            }
        }
        429 => Outcome::rate_limited(),
        _ => Outcome::failed(format!("http:{status}")),
    }
}

/// The reading of a successful answer.
pub(crate) fn reading(body: &Value, plan: Option<UsagePlan>, now: u64) -> Reading {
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
pub(crate) fn keychain_services(config_dir: Option<&Path>) -> Vec<String> {
    let Some(dir) = config_dir else {
        return vec![KEYCHAIN_SERVICE.to_owned()];
    };
    let mut spellings = vec![dir.to_path_buf()];
    if let Ok(canonical) = std::fs::canonicalize(dir)
        && canonical != dir
    {
        spellings.push(canonical);
    }
    spellings
        .iter()
        .map(|dir| {
            let text = dir.to_string_lossy();
            let nfc = icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(&text);
            let digest = Sha256::digest(nfc.as_bytes());
            let hex: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
            format!("{KEYCHAIN_SERVICE}-{hex}")
        })
        .collect()
}

/// The Keychain account Claude Code files its item under: the login name, or its fallback for a name it cannot use.
#[cfg(target_os = "macos")]
fn keychain_user() -> String {
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_default();
    if !user.is_empty()
        && user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        user
    } else {
        "claude-code-user".to_owned()
    }
}

/// What one Keychain lookup found.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, PartialEq)]
enum Keychain {
    Found(String),
    /// No such item (`security` exits 44).
    Missing,
    /// The Keychain did not answer (locked, timed out, refused): says nothing about the sign-in.
    Unreadable,
}

/// One Keychain item's secret via `/usr/bin/security` (the tool Claude Code files it with, so no prompt).
#[cfg(target_os = "macos")]
async fn keychain_secret(service: &str) -> Keychain {
    let mut command = tokio::process::Command::new("/usr/bin/security");
    command
        .args(["find-generic-password", "-s", service, "-a"])
        .arg(keychain_user())
        .arg("-w")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let Ok(Ok(output)) =
        tokio::time::timeout(std::time::Duration::from_secs(3), command.output()).await
    else {
        return Keychain::Unreadable;
    };
    if !output.status.success() {
        return if output.status.code() == Some(44) {
            Keychain::Missing
        } else {
            Keychain::Unreadable
        };
    }
    String::from_utf8(output.stdout)
        .ok()
        .filter(|text| !text.trim().is_empty())
        .map_or(Keychain::Missing, Keychain::Found)
}

#[cfg(not(target_os = "macos"))]
async fn keychain_secret(_service: &str) -> Keychain {
    Keychain::Missing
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
    Found(Credentials),
    /// Nowhere: the account has no sign-in.
    None,
    /// Not in the file, and the Keychain did not answer: unknown, never taken for a lost sign-in.
    Unknown,
}

/// The account's stored sign-in: the Keychain first (macOS), then `.credentials.json`.
async fn credentials(config_dir: Option<&Path>) -> Stored {
    let mut unreadable = false;
    for service in keychain_services(config_dir) {
        match keychain_secret(&service).await {
            Keychain::Found(raw) => {
                if let Some(found) = parse_credentials(&raw) {
                    return Stored::Found(found);
                }
            }
            Keychain::Missing => {}
            Keychain::Unreadable => unreadable = true,
        }
    }
    let file = config_dir
        .map(Path::to_path_buf)
        .or_else(|| super::home_dir().map(|home| home.join(".claude")))
        .map(|folder| folder.join(".credentials.json"));
    match file.as_deref().and_then(credentials_file) {
        Some(found) => Stored::Found(found),
        None if unreadable => Stored::Unknown,
        None => Stored::None,
    }
}

/// The sign-in Claude Code keeps in `file` (`.credentials.json`), when it is a plain file of sane size holding one.
pub(crate) fn credentials_file(file: &Path) -> Option<Credentials> {
    let meta = std::fs::symlink_metadata(file).ok()?;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return None;
    }
    parse_credentials(&std::fs::read_to_string(file).ok()?)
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

pub(crate) async fn read(target: &Target) -> Outcome {
    let dir = config_dir(target);
    let credentials = match credentials(dir.as_deref()).await {
        Stored::Found(credentials) => credentials,
        other => return without_credentials(dir.is_some(), &other),
    };
    let now = crate::clock::now_ms();
    if credentials.access_expires_ms.is_some_and(|at| at <= now) {
        return if credentials.renewable(now) {
            Outcome::failed("renews_on_run")
        } else {
            Outcome::signed_out("signed_out")
        };
    }
    let bearer = format!("Bearer {}", credentials.token);
    let answer = super::get_json(
        &target.user_data,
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
    match answer {
        Ok((200, body)) => match serde_json::from_slice::<Value>(&body) {
            Ok(value) => Outcome::Reading(reading(&value, credentials.plan.clone(), now)),
            Err(_) => Outcome::failed("unreadable"),
        },
        Ok((status, body)) => classify(status, &body, &credentials, now),
        Err(_) => Outcome::failed("unreachable"),
    }
}
