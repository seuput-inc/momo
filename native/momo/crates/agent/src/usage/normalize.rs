//! Turns what each source says of an account's limits into [`Reading`]s and [`UsageWindow`]s: stock omp's usage reports
//! (as the gui-bridge `usage` method shapes them, `WireUsageReport`), Claude Code's `rate_limit_event` stream lines and
//! Codex app-server's rate-limit snapshots. Pure: no clock but the `now` handed in, no I/O.

use serde_json::{Map, Value};

use super::model::{
    PlanTier, Reading, UsagePlan, UsageSource, UsageWindow, WindowKind, WindowStatus,
};

const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * MINUTE_MS;
const DAY_MS: u64 = 24 * HOUR_MS;

/// The tier a provider's plan name says, with the name kept for the badge ("Max 20x", "ChatGPT Plus").
pub fn parse_plan(raw: &str) -> Option<UsagePlan> {
    let label = raw.trim();
    if label.is_empty() {
        return None;
    }
    let words: Vec<String> = label
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect();
    let has = |needle: &str| words.iter().any(|w| w == needle);
    // The most specific tier first: "Max 20x (Pro)" is Max, "Enterprise Team" is Enterprise.
    let tier = if has("ultra") {
        PlanTier::Ultra
    } else if has("max") {
        PlanTier::Max
    } else if has("enterprise") || has("edu") {
        PlanTier::Enterprise
    } else if has("business") {
        PlanTier::Business
    } else if has("team") {
        PlanTier::Team
    } else if has("pro") {
        PlanTier::Pro
    } else if has("plus") {
        PlanTier::Plus
    } else if has("free") || has("guest") {
        PlanTier::Free
    } else {
        PlanTier::Other
    };
    let label = match tier {
        // A bare code (`claude_max`, `pro`) reads as the tier's own word.
        PlanTier::Other => label.to_owned(),
        _ if words.len() <= 2 && !label.contains(' ') => tier_word(tier).to_owned(),
        _ => label.to_owned(),
    };
    Some(UsagePlan { tier, label })
}

fn tier_word(tier: PlanTier) -> &'static str {
    match tier {
        PlanTier::Free => "Free",
        PlanTier::Plus => "Plus",
        PlanTier::Pro => "Pro",
        PlanTier::Max => "Max",
        PlanTier::Ultra => "Ultra",
        PlanTier::Team => "Team",
        PlanTier::Business => "Business",
        PlanTier::Enterprise => "Enterprise",
        PlanTier::Other => "",
    }
}

/// A short subscription badge. An unrecognized billing method or opaque provider value stays private.
pub fn account_tier(plan: &UsagePlan) -> Option<String> {
    let word = match plan.label.to_ascii_lowercase().as_str() {
        "go" => "Go",
        "prolite" | "pro lite" => "Pro Lite",
        "promax" | "pro max" => "Pro Max",
        "ent26" => "Enterprise",
        "sci" => "Sci",
        _ => tier_word(plan.tier),
    };
    (!word.is_empty()).then(|| word.to_owned())
}

/// The kind and length of a window from a canonical id (`5h`, `7d`, `weekly`, `monthly`).
pub fn window_kind(id: &str) -> (WindowKind, Option<u64>) {
    let id = id.trim().to_ascii_lowercase();
    match id.as_str() {
        "daily" | "day" => return (WindowKind::Daily, Some(DAY_MS)),
        "weekly" | "week" | "1w" => return (WindowKind::Weekly, Some(7 * DAY_MS)),
        "monthly" | "month" | "1mo" => return (WindowKind::Monthly, Some(30 * DAY_MS)),
        _ => {}
    }
    let (digits, unit) = id.split_at(id.find(|c: char| !c.is_ascii_digit()).unwrap_or(id.len()));
    let Ok(count) = digits.parse::<u64>() else {
        return (WindowKind::Other, None);
    };
    let ms = match unit {
        "m" | "min" => count.saturating_mul(MINUTE_MS),
        "h" => count.saturating_mul(HOUR_MS),
        "d" => count.saturating_mul(DAY_MS),
        "w" => count.saturating_mul(7 * DAY_MS),
        _ => return (WindowKind::Other, None),
    };
    (kind_of_length(ms), Some(ms))
}

/// A window's kind from its length: 5 hours, a day, a week and a month have names, anything else is `other`.
pub fn kind_of_length(ms: u64) -> WindowKind {
    match ms {
        ms if ms == 5 * HOUR_MS => WindowKind::FiveHour,
        ms if ms == DAY_MS => WindowKind::Daily,
        ms if ms == 7 * DAY_MS => WindowKind::Weekly,
        ms if (28 * DAY_MS..=31 * DAY_MS).contains(&ms) => WindowKind::Monthly,
        _ => WindowKind::Other,
    }
}

fn canonical_id(kind: WindowKind, length: Option<u64>) -> String {
    match kind {
        WindowKind::FiveHour => "5h".to_owned(),
        WindowKind::Daily => "1d".to_owned(),
        WindowKind::Weekly => "7d".to_owned(),
        WindowKind::Monthly => "30d".to_owned(),
        _ => length.map_or_else(|| "window".to_owned(), |ms| format!("{}m", ms / MINUTE_MS)),
    }
}

fn num(obj: &Map<String, Value>, keys: &[&str]) -> Option<f64> {
    keys.iter()
        .find_map(|key| obj.get(*key).and_then(Value::as_f64))
        .filter(|value| value.is_finite())
}

fn text<'a>(obj: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| obj.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// An epoch time in ms from seconds or ms (anything below 10^11 is seconds: year 5138 in ms).
fn epoch_ms(value: f64) -> Option<u64> {
    if value.is_nan() || value <= 0.0 {
        return None;
    }
    let ms = if value < 1e11 { value * 1000.0 } else { value };
    Some(ms.round() as u64)
}

pub fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().collect::<String>() + chars.as_str()
    })
}

/// The share of one stock limit (`UsageLimit`): stock's precedence, explicit fraction, then used of limit, then a
/// percent-unit amount, then the inverted remaining share (pi-ai `usage.ts` `resolveUsedFraction`, which only main's
/// bridge can import; the CLI also exposes the original nested amount).
fn stock_share(limit: &Map<String, Value>) -> Option<f64> {
    if let Some(fraction) = num(limit, &["usedFraction"]) {
        return Some(fraction.max(0.0));
    }
    let used = num(limit, &["used"]);
    if let (Some(used), Some(max)) = (used, num(limit, &["limit"]))
        && max > 0.0
    {
        return Some((used / max).max(0.0));
    }
    if let Some(used) = used
        && text(limit, &["unit"]) == Some("percent")
    {
        return Some((used / 100.0).max(0.0));
    }
    num(limit, &["remainingFraction"]).map(|rest| (1.0 - rest).max(0.0))
}

fn stock_status(limit: &Map<String, Value>) -> WindowStatus {
    match text(limit, &["status"]) {
        Some("exhausted") => WindowStatus::Exhausted,
        Some("warning") => WindowStatus::Warning,
        _ => WindowStatus::Ok,
    }
}

/// One stock limit as a window; `None` for one that measures nothing.
fn stock_window(provider: &str, limit: &Map<String, Value>) -> Option<UsageWindow> {
    let id = text(limit, &["id"]).unwrap_or_default();
    let mut parts = id.splitn(3, ':');
    let first = parts.next().unwrap_or_default();
    let middle = parts.next().unwrap_or_default();
    let scope = parts.next().unwrap_or_default();
    // "omp usage --json" keeps amount, window and scope nested. The tab bridge
    // flattens these same fields. Both feeds must use the same history keys.
    let window = limit.get("window").and_then(Value::as_object);
    let stock_scope = limit.get("scope").and_then(Value::as_object);
    let window_id = text(limit, &["windowId"])
        .or_else(|| window.and_then(|w| text(w, &["id"])))
        .or_else(|| stock_scope.and_then(|s| text(s, &["windowId"])))
        .unwrap_or(middle);
    let (mut kind, length) = window_kind(window_id);
    let used = stock_share(
        limit
            .get("amount")
            .and_then(Value::as_object)
            .unwrap_or(limit),
    );
    let status = stock_status(limit);
    if used.is_none() && status == WindowStatus::Ok {
        return None;
    }
    let label = text(limit, &["label"]).unwrap_or_default();
    // Google AI Ultra ids are <model>:tokens. The bridge flattens
    // scope.modelId away, so using "tokens" as the key erased every model but one.
    let model = stock_scope.and_then(|s| text(s, &["modelId"])).or_else(|| {
        (provider == "google-ai-ultra" && window_id == "allowance" && !first.is_empty())
            .then_some(first)
    });
    let label = if let Some(model) = model {
        kind = WindowKind::Model;
        if label.is_empty() { model } else { label }.to_owned()
    } else if scope.is_empty() {
        if kind == WindowKind::Other {
            text(limit, &["windowLabel"])
                .or_else(|| window.and_then(|w| text(w, &["label"])))
                .unwrap_or(label)
                .to_owned()
        } else {
            String::new()
        }
    } else {
        kind = WindowKind::Model;
        // Stock names the model in the label's parenthetical ("Claude 7 Day (Fable)").
        label
            .rsplit_once('(')
            .and_then(|(_, rest)| rest.strip_suffix(')'))
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .map_or_else(|| capitalize(scope), str::to_owned)
    };
    let key = match (model, middle, scope) {
        (Some(model), _, _) if id.is_empty() => format!("{window_id}:{model}"),
        (Some(_), _, _) => id.to_owned(),
        (None, "", _) => window_id.to_owned(),
        (None, middle, "") => middle.to_owned(),
        (None, middle, scope) => format!("{middle}:{scope}"),
    };
    Some(UsageWindow {
        id: if key.is_empty() {
            canonical_id(kind, length)
        } else {
            key
        },
        kind,
        label,
        used,
        resets_at_ms: num(limit, &["resetsAt"])
            .or_else(|| window.and_then(|w| num(w, &["resetsAt"])))
            .and_then(epoch_ms),
        duration_ms: length,
        status,
        group: None,
    })
}

/// Stock's usage reports (one per provider sign-in of an omp) as readings. A limit that is the account's credit
/// balance (`credits.limitId`) is a balance, not a window: it rides the reading as `credits` instead.
pub fn stock_readings(reports: &[Value]) -> Vec<Reading> {
    reports
        .iter()
        .filter_map(Value::as_object)
        .filter_map(|report| {
            let provider = text(report, &["provider"])?.to_owned();
            let credits = report.get("credits").filter(|credits| {
                credits
                    .as_object()
                    .is_some_and(|c| text(c, &["kind"]).is_some())
            });
            let credits_limit = credits
                .and_then(Value::as_object)
                .and_then(|credits| text(credits, &["limitId"]));
            let mut windows: Vec<UsageWindow> = report
                .get("limits")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_object)
                .filter(|limit| credits_limit.is_none() || text(limit, &["id"]) != credits_limit)
                .filter_map(|limit| stock_window(&provider, limit))
                .collect();
            dedupe_windows(&mut windows);
            let metadata = report.get("metadata").and_then(Value::as_object);
            Some(Reading {
                provider,
                credential: text(report, &["account"]).map(str::to_owned).or_else(|| {
                    metadata.and_then(|m| {
                        let base = text(m, &["email", "accountId", "projectId"]);
                        let org = text(m, &["orgName", "orgId"]);
                        match (base, org) {
                            (Some(name), Some(org)) if name != org => {
                                Some(format!("{name} ({org})"))
                            }
                            (Some(name), _) => Some(name.to_owned()),
                            _ => m.get("credentialId")?.as_u64().map(|id| format!("#{id}")),
                        }
                    })
                }),
                plan: text(report, &["plan"])
                    .or_else(|| metadata.and_then(|m| text(m, &["subscriptionPlan", "planType"])))
                    .and_then(parse_plan),
                windows,
                fetched_at_ms: num(report, &["fetchedAt"]).and_then(epoch_ms).unwrap_or(0),
                source: UsageSource::OmpStock,
                credits: credits.cloned(),
                active: report
                    .get("active")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect()
}

/// Drops a second window under the same id (an adapter that reports one twice), keeping the first.
pub fn dedupe_windows(windows: &mut Vec<UsageWindow>) {
    let mut seen = std::collections::HashSet::new();
    windows.retain(|window| seen.insert(window.id.clone()));
}

/// One window from a Claude Code `rate_limit_event` line (`rate_limit_info`: `rateLimitType`, `utilization`,
/// `resetsAt` in seconds, `status` `allowed` / `allowed_warning` / `rejected`); `None` for any other line and for the
/// overage rail, which is a balance, not a window.
pub fn claude_rate_limit_window(line: &Value) -> Option<UsageWindow> {
    let obj = line.as_object()?;
    if text(obj, &["type"]) != Some("rate_limit_event") {
        return None;
    }
    let info = obj
        .get("rate_limit_info")
        .or_else(|| obj.get("rateLimitInfo"))?
        .as_object()?;
    let kind_raw = text(info, &["rateLimitType", "rate_limit_type"]).unwrap_or("five_hour");
    let (kind, id, label, length) = match kind_raw {
        "five_hour" => (
            WindowKind::FiveHour,
            "5h".to_owned(),
            String::new(),
            Some(5 * HOUR_MS),
        ),
        "seven_day" => (
            WindowKind::Weekly,
            "7d".to_owned(),
            String::new(),
            Some(7 * DAY_MS),
        ),
        model if model.starts_with("seven_day_") => {
            let name = &model["seven_day_".len()..];
            (
                WindowKind::Model,
                format!("7d:{name}"),
                capitalize(name),
                Some(7 * DAY_MS),
            )
        }
        _ => return None,
    };
    let status = match text(info, &["status"]) {
        Some("rejected") => WindowStatus::Exhausted,
        Some("allowed_warning") => WindowStatus::Warning,
        _ => WindowStatus::Ok,
    };
    // A fraction; a figure above 1 is a percentage (a rejection's `100` is a full window, not 100 of them).
    let mut used =
        num(info, &["utilization"]).map(|value| if value > 1.0 { value / 100.0 } else { value });
    if status == WindowStatus::Exhausted {
        used = Some(used.unwrap_or(1.0).max(1.0));
    }
    Some(UsageWindow {
        id,
        kind,
        label,
        used: used.map(|value| value.max(0.0)),
        resets_at_ms: num(info, &["resetsAt", "resets_at"]).and_then(epoch_ms),
        duration_ms: length,
        status,
        group: None,
    })
}

fn codex_window(value: &Value) -> Option<UsageWindow> {
    let obj = value.as_object()?;
    let percent = num(obj, &["usedPercent", "used_percent"])?;
    let minutes = num(
        obj,
        &["windowDurationMins", "window_minutes", "windowMinutes"],
    )
    .filter(|mins| *mins > 0.0)
    .map(|mins| mins.round() as u64);
    let length = minutes.map(|mins| mins.saturating_mul(MINUTE_MS));
    let kind = length.map_or(WindowKind::Other, kind_of_length);
    let resets = num(obj, &["resetsAt", "resets_at"]).and_then(epoch_ms);
    let used = (percent / 100.0).max(0.0);
    Some(UsageWindow {
        id: canonical_id(kind, length),
        kind,
        label: String::new(),
        used: Some(used),
        resets_at_ms: resets,
        duration_ms: length,
        status: WindowStatus::from_used(used),
        group: None,
    })
}

/// A Codex rate-limit snapshot (`account/rateLimits/updated` params or `account/rateLimits/read` result:
/// `{rateLimits: {primary, secondary, planType}}`, each window `{usedPercent, windowDurationMins, resetsAt}`).
pub fn codex_reading(value: &Value, now_ms: u64) -> Option<Reading> {
    let snapshot = value.get("rateLimits").unwrap_or(value).as_object()?;
    if text(snapshot, &["limitId", "limit_id"]).is_some_and(|id| id != "codex") {
        return None;
    }
    let mut windows: Vec<UsageWindow> = ["primary", "secondary"]
        .iter()
        .filter_map(|key| snapshot.get(*key))
        .filter_map(codex_window)
        .collect();
    if windows.is_empty() {
        return None;
    }
    windows.sort_by_key(|window| (window.kind.rank(), window.duration_ms));
    dedupe_windows(&mut windows);
    Some(Reading {
        provider: "codex".to_owned(),
        credential: None,
        plan: text(snapshot, &["planType", "plan_type"]).and_then(parse_plan),
        windows,
        fetched_at_ms: now_ms,
        source: UsageSource::CodexRateLimits,
        credits: None,
        active: false,
    })
}
