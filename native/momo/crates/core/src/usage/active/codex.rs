//! Codex's usage read: the ChatGPT access token in the account's `auth.json` against ChatGPT's Codex usage endpoint
//! (Orca's `codex-backend-auth.ts` and `codex-backend-usage-client.ts`, MIT; see `mod.rs`). An API-key login has no
//! plan windows and is not read.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::{Outcome, Target};
use crate::usage::model::{Reading, UsagePlan, UsageSource};
use crate::usage::normalize::{account_tier, codex_reading, parse_plan};

const USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";

/// The ChatGPT sign-in in a Codex `auth.json`; `None` for an API-key login.
pub(crate) struct Tokens {
    pub access_token: String,
    pub account_id: Option<String>,
}

impl std::fmt::Debug for Tokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tokens")
            .field("access_token", &"[REDACTED]")
            .field("account_id", &self.account_id.as_ref().map(|_| "[set]"))
            .finish()
    }
}

pub(crate) fn parse_tokens(raw: &str) -> Option<Tokens> {
    let value: Value = serde_json::from_str(raw.trim()).ok()?;
    let tokens = value.get("tokens")?;
    let access_token = tokens
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())?
        .to_owned();
    Some(Tokens {
        access_token,
        account_id: tokens
            .get("account_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned),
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
    Some(reading)
}

pub(crate) fn classify(status: u16) -> Outcome {
    match status {
        401 => Outcome::failed("Codex usage updates the next time Codex runs."),
        403 => Outcome::signed_out("Sign in again to use this account."),
        429 => Outcome::Failed {
            message: "Codex is limiting usage reads right now.".to_owned(),
            auth: false,
            retry_after_ms: Some(15 * 60 * 1000),
        },
        _ => Outcome::failed(format!("Codex usage is unavailable (HTTP {status}).")),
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

pub(crate) async fn read(target: &Target) -> Outcome {
    let Some(file) = codex_home(target).map(|home| home.join("auth.json")) else {
        return Outcome::Skipped;
    };
    let Some(tokens) = std::fs::symlink_metadata(&file)
        .ok()
        .filter(|meta| meta.is_file() && meta.len() <= 1024 * 1024)
        .and_then(|_| std::fs::read_to_string(&file).ok())
        .and_then(|raw| parse_tokens(&raw))
    else {
        // An API-key login, or none: Codex has no plan windows to read for it.
        return Outcome::Skipped;
    };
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
    let answer = super::get_json(USAGE_URL, &headers).await;
    drop(headers);
    drop(bearer);
    let now = crate::clock::now_ms();
    match answer {
        Ok((200, body)) => serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|value| parse_usage(&value, now))
            .map_or_else(
                || Outcome::failed("Codex answered usage in a form Momo cannot read."),
                Outcome::Reading,
            ),
        Ok((status, _)) => classify(status),
        Err(_) => Outcome::failed("Couldn't reach ChatGPT to read Codex usage."),
    }
}
