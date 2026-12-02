//! Display-only account metadata. A decoded token is never authentication proof.
use base64::Engine as _;
use serde_json::Value;

use super::AccountIdentity;
use crate::usage::normalize::{account_tier, parse_plan};

pub(crate) fn token_claims(token: &str) -> Option<Value> {
    let mut parts = token.split('.');
    parts.next()?;
    let payload = parts.next()?;
    parts.next()?;
    if parts.next().is_some() || payload.len() > 65536 {
        return None;
    }
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn display(email: &Value, plan: &Value) -> AccountIdentity {
    let email = email
        .as_str()
        .map(str::trim)
        .filter(|s| {
            s.len() <= 254
                && !s.chars().any(|c| c.is_control() || c.is_whitespace())
                && s.split_once('@').is_some_and(|(name, domain)| {
                    !name.is_empty() && !domain.is_empty() && !domain.contains('@')
                })
        })
        .map(str::to_owned);
    let plan_tier = plan
        .as_str()
        .filter(|s| s.len() <= 100)
        .and_then(parse_plan)
        .and_then(|p| account_tier(&p));
    AccountIdentity {
        email,
        plan_tier,
        ..Default::default()
    }
}

pub(super) fn claude(status: &Value) -> AccountIdentity {
    display(
        &status["email"],
        status
            .get("subscriptionType")
            .filter(|v| v.is_string())
            .unwrap_or(&status["billingType"]),
    )
}

pub(super) fn codex(auth: &Value) -> AccountIdentity {
    let claims = auth
        .pointer("/tokens/id_token")
        .or_else(|| auth.pointer("/tokens/idToken"))
        .or_else(|| auth.get("id_token"))
        .and_then(Value::as_str)
        .and_then(token_claims)
        .unwrap_or_default();
    display(
        claims
            .get("email")
            .or_else(|| claims["https://api.openai.com/profile"].get("email"))
            .unwrap_or(&Value::Null),
        &claims["https://api.openai.com/auth"]["chatgpt_plan_type"],
    )
}

pub(crate) fn codex_account(result: &Value) -> AccountIdentity {
    let account = &result["account"];
    if account["type"] != "chatgpt" {
        return AccountIdentity::default();
    }
    display(&account["email"], &account["planType"])
}

pub(super) fn antigravity(auth: &Value) -> AccountIdentity {
    let claims = auth
        .get("id_token")
        .or_else(|| auth.pointer("/token/id_token"))
        .and_then(Value::as_str)
        .and_then(token_claims)
        .unwrap_or_default();
    display(
        claims.get("email").unwrap_or(&auth["id_token_email"]),
        &Value::Null,
    )
}
