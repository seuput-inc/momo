//! Codex's usage read: the ChatGPT access token in the account's `auth.json` against ChatGPT's Codex usage endpoint
//! (Orca's `codex-backend-auth.ts` and `codex-backend-usage-client.ts`, MIT; see `mod.rs`). An API-key login has no
//! plan windows and is not read. A seat capped by monthly spend alone (`spend_control.individual_limit`, no 5-hour or
//! weekly window) gets that cap as its monthly window, as Orca and Codex's app-server draw it.

use std::future::Future;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use super::codex_oauth::{self, CodexEnsureOutcome};
use super::{HttpAnswer, Outcome, Target};
use crate::usage::model::{Reading, UsagePlan, UsageSource, UsageWindow, WindowKind, WindowStatus};
use crate::usage::normalize::{account_tier, codex_reading, parse_plan};

const USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
/// Short backoff before retrying a transient network/5xx error on the usage endpoint.
const USAGE_TRANSIENT_RETRY_MS: &[u64] = &[500];

/// The ChatGPT sign-in in a Codex `auth.json`; `None` for an API-key login.
#[derive(Clone, PartialEq)]
pub(crate) struct Tokens {
    pub access_token: String,
    pub account_id: Option<String>,
    /// Whether Codex can renew the access token itself (`tokens.refresh_token`).
    pub refreshable: bool,
    /// Decoded JWT `exp` claim (epoch ms), if the access token is a JWT with `exp`.
    pub access_expires_ms: Option<u64>,
}

impl std::fmt::Debug for Tokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tokens")
            .field("access_token", &"[REDACTED]")
            .field("account_id", &self.account_id.as_ref().map(|_| "[set]"))
            .field("refreshable", &self.refreshable)
            .field("access_expires_ms", &self.access_expires_ms)
            .finish()
    }
}

#[cfg(test)]
pub(crate) fn parse_tokens(raw: &str) -> Option<Tokens> {
    codex_oauth::parse_raw_auth(raw).map(|raw| raw.tokens)
}

const MONTH_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// The monthly spend cap of a seat without plan windows (`spend_control.individual_limit`: `remaining_percent`,
/// `reset_at`).
fn monthly_window(body: &Value) -> Option<UsageWindow> {
    let limit = body.pointer("/spend_control/individual_limit")?;
    let remaining = limit
        .get("remaining_percent")
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())?;
    let used = ((100.0 - remaining) / 100.0).clamp(0.0, 1.0);
    Some(UsageWindow {
        id: "30d".to_owned(),
        kind: WindowKind::Monthly,
        label: String::new(),
        used: Some(used),
        resets_at_ms: super::reset_ms(limit.get("reset_at")),
        duration_ms: Some(MONTH_MS),
        status: if used >= 1.0 {
            WindowStatus::Exhausted
        } else {
            WindowStatus::Ok
        },
        group: None,
    })
}

/// The plan as Momo's badge words it ("Plus", "Pro Max"); Codex's own code when Momo has no word for it.
fn plan(raw: &str) -> Option<UsagePlan> {
    let raw = raw.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("unknown") {
        return None;
    }
    let mut plan = parse_plan(raw)?;
    if let Some(word) = account_tier(&plan) {
        plan.label = word;
    }
    Some(plan)
}

/// The usage answer (`{plan_type, rate_limit: {primary_window, secondary_window}}`, each window
/// `{used_percent, limit_window_seconds, reset_at}`) as a reading, through the same window mapping the app-server's
/// rate-limit snapshots take.
pub(crate) fn parse_usage(body: &Value, now: u64) -> Option<Reading> {
    let plan_type = body.get("plan_type").and_then(Value::as_str)?;
    let window = |raw: Option<&Value>| -> Option<Value> {
        let raw = raw?.as_object()?;
        let seconds = raw.get("limit_window_seconds").and_then(Value::as_f64);
        Some(json!({
            "usedPercent": raw.get("used_percent").and_then(Value::as_f64)?,
            "windowDurationMins": seconds.filter(|s| *s > 0.0).map(|s| (s / 60.0).ceil()),
            "resetsAt": raw.get("reset_at").and_then(Value::as_f64),
        }))
    };
    let limits = body.get("rate_limit");
    let snapshot = json!({
        "primary": window(limits.and_then(|l| l.get("primary_window"))),
        "secondary": window(limits.and_then(|l| l.get("secondary_window"))),
    });
    let mut reading = codex_reading(&snapshot, now).unwrap_or_else(|| Reading {
        provider: "codex".to_owned(),
        credential: None,
        plan: None,
        windows: Vec::new(),
        fetched_at_ms: now,
        source: UsageSource::CodexUsage,
        credits: None,
        active: false,
    });
    reading.source = UsageSource::CodexUsage;
    reading.plan = plan(plan_type);
    // Spend is the binding limit only where the plan has no window of its own.
    if reading.windows.is_empty()
        && let Some(monthly) = monthly_window(body)
    {
        reading.windows.push(monthly);
    }
    Some(reading)
}

/// The error code of a refusal body (`{"error": {"code"}}`, `{"code"}`, `{"error": "<code>"}`), lowercased.
fn error_code(body: &[u8]) -> String {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return String::new();
    };
    value
        .pointer("/error/code")
        .or_else(|| value.get("code"))
        .or_else(|| value.get("error").filter(|error| error.is_string()))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn is_permanent_codex_auth_code(code: &str) -> bool {
    [
        "invalid_token",
        "token_revoked",
        "token_invalidated",
        "refresh_token_reused",
        "refresh_token_expired",
        "refresh_token_invalidated",
        "account_deactivated",
        "account_deleted",
    ]
    .iter()
    .any(|known| code.contains(known))
}

/// What a non-success answer means. A 401 is a lapsed access token Codex renews on its next run only when the sign-in
/// can be renewed (a refresh token) and the server did not say the sign-in itself is gone; otherwise it needs a new
/// sign-in. HTTP 403 (e.g. Cloudflare WAF / VPN / workspace restriction) is NEVER treated as signed out unless the
/// body carries a confirmed permanent auth revocation code.
#[cfg(test)]
pub(crate) fn classify(status: u16, body: &[u8], tokens: &Tokens) -> Outcome {
    classify_with_retry_after(status, body, None, tokens)
}

pub(crate) fn classify_with_retry_after(
    status: u16,
    body: &[u8],
    retry_after_ms: Option<u64>,
    tokens: &Tokens,
) -> Outcome {
    match status {
        401 => {
            let code = error_code(body);
            let gone = is_permanent_codex_auth_code(&code);
            if tokens.refreshable && !gone {
                Outcome::failed("renews_on_run")
            } else {
                Outcome::signed_out("signed_out")
            }
        }
        403 => {
            let code = error_code(body);
            if is_permanent_codex_auth_code(&code) {
                Outcome::signed_out("signed_out")
            } else {
                Outcome::failed("http:403")
            }
        }
        429 => Outcome::rate_limited_for(retry_after_ms),
        _ => Outcome::failed(format!("http:{status}")),
    }
}

/// The account's `CODEX_HOME`: its isolated home, else this computer's (`$CODEX_HOME`, `~/.codex`).
fn codex_home(target: &Target) -> Option<PathBuf> {
    target
        .env
        .get("CODEX_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("CODEX_HOME")
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| super::home_dir().map(|home| home.join(".codex")))
}

fn outcome_from_ensure(outcome: CodexEnsureOutcome) -> Result<Tokens, Box<Outcome>> {
    match outcome {
        CodexEnsureOutcome::Ready(tokens) => Ok(tokens),
        // An API-key login, or none: Codex has no plan windows to read for it.
        CodexEnsureOutcome::Missing => Err(Box::new(Outcome::Skipped)),
        CodexEnsureOutcome::RateLimited(retry_after_ms) => {
            Err(Box::new(Outcome::rate_limited_for(retry_after_ms)))
        }
        CodexEnsureOutcome::Transient(code) => Err(Box::new(Outcome::failed(code))),
        CodexEnsureOutcome::AuthExpired(code) => Err(Box::new(Outcome::signed_out(code))),
    }
}

async fn get_usage_with_retry<Get, GetFut>(
    tokens: &Tokens,
    retry_ms: &[u64],
    get: &Get,
) -> Result<HttpAnswer, String>
where
    Get: Fn(Tokens) -> GetFut,
    GetFut: Future<Output = Result<HttpAnswer, String>>,
{
    let mut attempt = 0usize;
    loop {
        let answer = get(tokens.clone()).await;
        let transient = match &answer {
            Ok(ans) => (500..600).contains(&ans.status),
            Err(_) => true,
        };
        if transient && let Some(&delay_ms) = retry_ms.get(attempt) {
            attempt += 1;
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            continue;
        }
        return answer;
    }
}

/// Core Codex usage read with injectable OAuth refresh and HTTP GET (used by production and tests).
pub(crate) async fn read_with<Ensure, EnsureFut, Get, GetFut>(
    now_ms: impl Fn() -> u64,
    retry_ms: &[u64],
    ensure: Ensure,
    get: Get,
) -> Outcome
where
    Ensure: Fn(Option<String>) -> EnsureFut,
    EnsureFut: Future<Output = CodexEnsureOutcome>,
    Get: Fn(Tokens) -> GetFut,
    GetFut: Future<Output = Result<HttpAnswer, String>>,
{
    let tokens = match outcome_from_ensure(ensure(None).await) {
        Ok(tokens) => tokens,
        Err(outcome) => return *outcome,
    };
    let answer = get_usage_with_retry(&tokens, retry_ms, &get).await;
    let now = now_ms();
    match answer {
        Ok(HttpAnswer {
            status: 200, body, ..
        }) => serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|value| parse_usage(&value, now))
            .map_or_else(|| Outcome::failed("unreadable"), Outcome::Reading),
        Ok(HttpAnswer {
            status: 401,
            body,
            retry_after_ms,
        }) => {
            // Access token was rejected (expired or rotated externally by `codex` CLI): ALWAYS
            // re-read `auth.json` and refresh once under lock before declaring signed out!
            match outcome_from_ensure(ensure(Some(tokens.access_token.clone())).await) {
                Ok(refreshed) if refreshed.access_token != tokens.access_token => {
                    let retry = get_usage_with_retry(&refreshed, retry_ms, &get).await;
                    let now_retry = now_ms();
                    match retry {
                        Ok(HttpAnswer {
                            status: 200, body, ..
                        }) => serde_json::from_slice::<Value>(&body)
                            .ok()
                            .and_then(|value| parse_usage(&value, now_retry))
                            .map_or_else(|| Outcome::failed("unreadable"), Outcome::Reading),
                        Ok(ans) => classify_with_retry_after(
                            ans.status,
                            &ans.body,
                            ans.retry_after_ms,
                            &refreshed,
                        ),
                        Err(code) if code == "timeout" => Outcome::failed("timeout"),
                        Err(_) => Outcome::failed("unreachable"),
                    }
                }
                Ok(same) => classify_with_retry_after(401, &body, retry_after_ms, &same),
                Err(outcome) => *outcome,
            }
        }
        Ok(ans) => classify_with_retry_after(ans.status, &ans.body, ans.retry_after_ms, &tokens),
        Err(code) if code == "timeout" => Outcome::failed("timeout"),
        Err(_) => Outcome::failed("unreachable"),
    }
}

pub(crate) async fn read(target: &Target) -> Outcome {
    let Some(home) = codex_home(target) else {
        return Outcome::Skipped;
    };
    let user_data = target.user_data.clone();
    let home_for_ensure = home.clone();
    read_with(
        crate::clock::now_ms,
        USAGE_TRANSIENT_RETRY_MS,
        move |rejected| {
            let home = home_for_ensure.clone();
            let user_data = user_data.clone();
            async move {
                codex_oauth::ensure_fresh(Some(home.as_path()), &user_data, rejected.as_deref())
                    .await
            }
        },
        move |tokens| {
            let user_data = target.user_data.clone();
            async move {
                let bearer = format!("Bearer {}", tokens.access_token);
                let mut headers: Vec<(&'static str, &str)> = vec![
                    ("authorization", bearer.as_str()),
                    ("user-agent", "codex-cli"),
                    ("openai-beta", "codex-1"),
                    ("originator", "Codex Desktop"),
                    ("accept", "application/json"),
                ];
                if let Some(id) = tokens.account_id.as_deref() {
                    headers.push(("chatgpt-account-id", id));
                }
                let answer = super::get_json(&user_data, USAGE_URL, &headers).await;
                drop(headers);
                drop(bearer);
                answer
            }
        },
    )
    .await
}
