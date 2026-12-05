//! Registered-account selection. Model-specific limits and transport throttling have no account-wide effect.
use super::{UsageBook, UsageEntry, UsageState, WindowKind, WindowStatus};
use crate::accounts::{AccountStatus, RegisteredAccount};
use crate::agent::types::BackendId;
use crate::server::{Answer, Call, Fault, Reply};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Request {
    pub account_id: String,
    pub provider: Option<String>,
    pub error: Option<Value>,
}

fn exhausted(entry: &UsageEntry) -> bool {
    entry.cooldown_until_ms.is_some()
        || entry.windows.iter().any(|w| {
            w.kind != WindowKind::Model
                && (w.status == WindowStatus::Exhausted || w.used.is_some_and(|v| v >= 1.0))
        })
}

fn available_at(entry: &UsageEntry) -> Option<u64> {
    let mut reset = entry.cooldown_until_ms;
    for w in &entry.windows {
        if w.kind != WindowKind::Model
            && (w.status == WindowStatus::Exhausted || w.used.is_some_and(|v| v >= 1.0))
        {
            reset = Some(reset.unwrap_or_default().max(w.resets_at_ms?));
        }
    }
    reset
}

fn scope_matches(a: &UsageEntry, b: &UsageEntry, accounts: &[RegisteredAccount]) -> bool {
    a.backend == b.backend
        && a.provider == b.provider
        && accounts
            .iter()
            .find(|r| r.id == b.account_id)
            .is_some_and(|r| {
                r.enabled
                    && r.status == AccountStatus::Ready
                    && accounts
                        .iter()
                        .find(|s| s.id == a.account_id)
                        .is_some_and(|s| s.custom_base_url == r.custom_base_url)
            })
}

pub(super) fn next_account<'a>(
    current: &UsageEntry,
    entries: &'a [UsageEntry],
    accounts: &[RegisteredAccount],
) -> Option<&'a UsageEntry> {
    entries
        .iter()
        .filter(|e| {
            e.account_id != current.account_id
                && scope_matches(current, e, accounts)
                && e.state == UsageState::Ok
                && !exhausted(e)
                && (e.active
                    || !entries.iter().any(|same| {
                        same.key != e.key
                            && same.account_id == e.account_id
                            && same.provider == e.provider
                    }))
        })
        .filter_map(|e| {
            e.windows
                .iter()
                .filter(|w| w.kind != WindowKind::Model)
                .filter_map(|w| w.used)
                .reduce(f64::max)
                .map(|peak| (e, peak))
        })
        .min_by(|(a, ap), (b, bp)| ap.total_cmp(bp).then(a.account_id.cmp(&b.account_id)))
        .map(|(entry, _)| entry)
}

fn legacy_claude_reset(message: &str) -> Option<u64> {
    let seconds = message.strip_prefix("claude ai usage limit reached|")?;
    (9..=11)
        .contains(&seconds.len())
        .then(|| seconds.parse::<u64>().ok())?
        .and_then(|s| s.checked_mul(1000))
}

fn explicit(error: &Value) -> bool {
    let code = error.get("code").and_then(Value::as_str).unwrap_or("");
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .replace('’', "'");
    legacy_claude_reset(&message).is_some()
        || matches!(
            code,
            "usage_limit_reached" | "usageLimitExceeded" | "account_quota_exhausted"
        )
        || [
            "you've hit your usage limit",
            "you have hit your usage limit",
            "you've hit your claude usage limit",
            "you've hit your plan limit",
            "account usage limit reached",
            "usage_limit_reached: this ",
            "you've hit your session limit",
            "you've hit your weekly limit",
        ]
        .iter()
        .any(|text| message.starts_with(text))
}

pub(super) fn decide(
    book: &UsageBook,
    accounts: &[RegisteredAccount],
    req: &Request,
    enabled: bool,
    now: u64,
) -> Value {
    let mut entries = book.overview(accounts, Default::default(), now).entries;
    let mut matches = entries.iter().enumerate().filter(|(_, e)| {
        e.account_id == req.account_id
            && (e.backend != BackendId::Omp || req.provider.as_deref() == Some(e.provider.as_str()))
    });
    let Some((mut index, _)) = matches.next() else {
        return json!({"action":"stay"});
    };
    if matches.next().is_some() {
        let Some(active) = entries.iter().position(|e| {
            e.account_id == req.account_id && e.provider == entries[index].provider && e.active
        }) else {
            return json!({"action":"stay"});
        };
        index = active;
    }
    let current = &mut entries[index];
    if let Some(error) = &req.error {
        if !explicit(error) {
            return json!({"action":"stay"});
        }
        let reported = error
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
                crate::resume::retry_after_ms(error.get("message").and_then(Value::as_str))
                    .map(|ms| now.saturating_add(ms as u64))
            })
            .or_else(|| {
                legacy_claude_reset(&error.get("message")?.as_str()?.trim().to_ascii_lowercase())
                    .filter(|at| *at > now)
            })
            .or_else(|| available_at(current));
        let until = reported.unwrap_or(now.saturating_add(300_000));
        book.cool_down(&current.account_id, &current.provider, until);
        current.cooldown_until_ms = Some(current.cooldown_until_ms.unwrap_or_default().max(until));
    }
    if !enabled || !exhausted(current) {
        return json!({"action":"stay"});
    }
    let current = &entries[index];
    if let Some(next) = next_account(current, &entries, accounts) {
        // The usage overview resolves the target's identity against the complete registry.
        return json!({"action":"switch", "accountId":next.account_id,"label":next.account_label});
    }
    let reset = entries
        .iter()
        .filter(|e| scope_matches(current, e, accounts))
        .filter_map(available_at)
        .min();
    json!({"action":"stop","resetAtMs":reset})
}

pub(crate) fn registered(
    registry: &crate::accounts::AccountRegistry,
    req: &Request,
) -> Result<Value, Fault> {
    let enabled = registry
        .orchestration_get()
        .map_err(|e| Fault::new("orchestration_store", e))?
        .config
        .rotate_on_usage_limit;
    if !enabled && req.error.is_none() {
        return Ok(json!({"action":"stay"}));
    }
    let accounts = registry
        .list()
        .map_err(|e| Fault::new("accounts_store", e))?
        .accounts;
    Ok(decide(
        &super::book_for_dir(registry.user_data()),
        &accounts,
        req,
        enabled,
        crate::clock::now_ms(),
    ))
}

pub(super) fn rpc(call: Call) -> Answer {
    let params = call.params::<Request>();
    Box::pin(
        async move { Reply::json(&registered(&crate::accounts::shared_registry(), &params?)?) },
    )
}
