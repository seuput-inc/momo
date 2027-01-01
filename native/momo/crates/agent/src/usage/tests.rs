use serde_json::{Value, json};

use super::book::{
    HISTORY_CAP, HISTORY_KEEP_MS, UsageBook, book_for_dir, omp_key, sort_entries, trim,
};
use super::ipc::{ingest_stock, ledger_reports};
use super::model::*;
use super::normalize::{
    claude_rate_limit_window, codex_reading, parse_plan, stock_readings, window_kind,
};
use crate::accounts::types::{AddOmpRequest, OmpAddMode};
use crate::accounts::{
    AccountIdentity, AccountRegistry, AccountRuntimeKind, AccountStatus, AccountStorageSummary,
    RegisteredAccount,
};
use crate::agent::types::{BackendId, DirectApiProvider, ProviderCliKind};

const HOUR: u64 = 60 * 60 * 1000;
const DAY: u64 = 24 * HOUR;
const NOW: u64 = 1_800_000_000_000;

fn account(id: &str, backend: BackendId, label: &str) -> RegisteredAccount {
    let kind = match backend {
        BackendId::ProviderCli(_) => AccountRuntimeKind::ProviderCli,
        BackendId::DirectApi(_) => AccountRuntimeKind::DirectApi,
        BackendId::Omp => AccountRuntimeKind::Omp,
    };
    RegisteredAccount {
        id: id.to_owned(),
        kind,
        backend,
        label: label.to_owned(),
        enabled: true,
        identity: AccountIdentity::default(),
        storage: AccountStorageSummary::EncryptedSecret,
        custom_base_url: None,
        catalog: Default::default(),
        cached_models: Vec::new(),
        status: AccountStatus::Ready,
        created_at_ms: 1,
        updated_at_ms: 1,
        last_verified_at_ms: None,
    }
}

const CLAUDE: BackendId = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
const CODEX: BackendId = BackendId::ProviderCli(ProviderCliKind::Codex);

fn fresh_book() -> (tempfile::TempDir, std::sync::Arc<UsageBook>) {
    let dir = tempfile::tempdir().unwrap();
    let book = book_for_dir(dir.path());
    (dir, book)
}

fn claude_report(account: &str, week: f64, fable: f64, five: Option<f64>) -> Value {
    let mut limits = vec![
        json!({"id": "anthropic:7d", "label": "7 day", "windowId": "7d", "usedFraction": week, "resetsAt": NOW + 142 * HOUR}),
        json!({"id": "anthropic:7d:fable", "label": "Claude 7 Day (Fable)", "windowId": "7d", "usedFraction": fable, "resetsAt": NOW + 142 * HOUR}),
    ];
    if let Some(five) = five {
        limits.push(json!({"id": "anthropic:5h", "label": "5 hour", "windowId": "5h", "usedFraction": five, "resetsAt": NOW + 2 * HOUR}));
    }
    json!({"provider": "anthropic", "fetchedAt": NOW - 1000, "account": account, "credentialId": 1, "plan": "Max 20x", "limits": limits})
}

fn sort(key: SortKey, order: SortOrder) -> UsageSort {
    UsageSort { key, order }
}

#[test]
fn plan_names_map_to_tiers() {
    let tier = |raw: &str| parse_plan(raw).map(|plan| (plan.tier, plan.label));
    assert_eq!(tier("claude_max"), Some((PlanTier::Max, "Max".into())));
    assert_eq!(tier("Max 20x"), Some((PlanTier::Max, "Max 20x".into())));
    assert_eq!(tier("pro"), Some((PlanTier::Pro, "Pro".into())));
    assert_eq!(tier("plus"), Some((PlanTier::Plus, "Plus".into())));
    assert_eq!(tier("free"), Some((PlanTier::Free, "Free".into())));
    assert_eq!(
        tier("Google AI Ultra"),
        Some((PlanTier::Ultra, "Google AI Ultra".into()))
    );
    assert_eq!(
        tier("enterprise"),
        Some((PlanTier::Enterprise, "Enterprise".into()))
    );
    assert_eq!(tier("Hobby"), Some((PlanTier::Other, "Hobby".into())));
    assert_eq!(tier("  "), None);
}

#[test]
fn window_ids_name_their_kind_and_length() {
    assert_eq!(window_kind("5h"), (WindowKind::FiveHour, Some(5 * HOUR)));
    assert_eq!(window_kind("7d"), (WindowKind::Weekly, Some(7 * DAY)));
    assert_eq!(window_kind("weekly"), (WindowKind::Weekly, Some(7 * DAY)));
    assert_eq!(window_kind("24h"), (WindowKind::Daily, Some(DAY)));
    assert_eq!(
        window_kind("monthly"),
        (WindowKind::Monthly, Some(30 * DAY))
    );
    assert_eq!(window_kind("30d"), (WindowKind::Monthly, Some(30 * DAY)));
    assert_eq!(window_kind("2h"), (WindowKind::Other, Some(2 * HOUR)));
    assert_eq!(window_kind("burst"), (WindowKind::Other, None));
}

#[test]
fn stock_reports_become_windows_with_model_caps_and_credits_aside() {
    let reports = vec![
        claude_report("avery@example.com", 0.51, 0.14, Some(0.2)),
        json!({
            "provider": "openai-codex",
            "fetchedAt": NOW,
            "account": "sam@example.com",
            "active": true,
            "credits": {"kind": "balance", "limitId": "openai-codex:credits", "remaining": 12, "unit": "credits"},
            "limits": [
                {"id": "openai-codex:5h", "label": "5h", "windowId": "5h", "used": 30, "unit": "percent"},
                {"id": "openai-codex:7d", "label": "Week", "windowId": "7d", "remainingFraction": 0.75},
                {"id": "openai-codex:credits", "label": "Credits", "used": 3, "limit": 10},
                {"id": "openai-codex:nothing", "label": "Nothing"}
            ]
        }),
        json!({"provider": "", "limits": []}),
    ];
    let readings = stock_readings(&reports);
    assert_eq!(
        readings.len(),
        2,
        "a report without a provider is no reading"
    );
    let claude = &readings[0];
    assert_eq!(
        claude.plan.as_ref().map(|plan| plan.tier),
        Some(PlanTier::Max)
    );
    assert_eq!(claude.credential.as_deref(), Some("avery@example.com"));
    let fable = claude.windows.iter().find(|w| w.id == "7d:fable").unwrap();
    assert_eq!(
        (fable.kind, fable.label.as_str(), fable.used),
        (WindowKind::Model, "Fable", Some(0.14))
    );
    assert_eq!(fable.resets_at_ms, Some(NOW + 142 * HOUR));
    let codex = &readings[1];
    let ids: Vec<&str> = codex.windows.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(
        ids,
        ["5h", "7d"],
        "the balance and an unmeasured limit are not windows"
    );
    assert!((codex.windows[0].used.unwrap() - 0.30).abs() < 1e-9);
    assert!((codex.windows[1].used.unwrap() - 0.25).abs() < 1e-9);
    assert_eq!(
        codex.credits.as_ref().and_then(|c| c.get("remaining")),
        Some(&json!(12)),
        "the balance rides the reading as credits"
    );
    assert_eq!(claude.credits, None);
    assert!(
        codex.active && !claude.active,
        "the sign-in its omp runs on is marked"
    );
}

#[test]
fn claude_rate_limit_events_read_as_windows() {
    let line = json!({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed", "rateLimitType": "seven_day", "utilization": 0.51, "resetsAt": (NOW / 1000) + 3600}});
    let window = claude_rate_limit_window(&line).unwrap();
    assert_eq!(
        (window.id.as_str(), window.kind, window.used),
        ("7d", WindowKind::Weekly, Some(0.51))
    );
    assert_eq!(window.resets_at_ms, Some(NOW + HOUR), "seconds become ms");

    let percent = json!({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed_warning", "rateLimitType": "seven_day_opus", "utilization": 82}});
    let window = claude_rate_limit_window(&percent).unwrap();
    assert_eq!(
        (window.id.as_str(), window.label.as_str()),
        ("7d:opus", "Opus")
    );
    assert_eq!(
        (window.kind, window.status),
        (WindowKind::Model, WindowStatus::Warning)
    );
    assert!((window.used.unwrap() - 0.82).abs() < 1e-9);

    let rejected = json!({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "rateLimitType": "five_hour"}});
    let window = claude_rate_limit_window(&rejected).unwrap();
    assert_eq!(
        (window.used, window.status),
        (Some(1.0), WindowStatus::Exhausted)
    );

    let overage =
        json!({"type": "rate_limit_event", "rate_limit_info": {"rateLimitType": "overage"}});
    assert!(claude_rate_limit_window(&overage).is_none());
    assert!(claude_rate_limit_window(&json!({"type": "assistant"})).is_none());
}

#[test]
fn codex_snapshots_read_as_a_reading() {
    let params = json!({"rateLimits": {
        "planType": "free",
        "primary": {"usedPercent": 6.0, "windowDurationMins": 300, "resetsAt": (NOW / 1000) + 3600},
        "secondary": {"used_percent": 40.0, "window_minutes": 10080}
    }});
    let reading = codex_reading(&params, NOW).unwrap();
    assert_eq!(reading.source, UsageSource::CodexRateLimits);
    assert_eq!(
        reading.plan.as_ref().map(|plan| plan.tier),
        Some(PlanTier::Free)
    );
    let kinds: Vec<WindowKind> = reading.windows.iter().map(|w| w.kind).collect();
    assert_eq!(kinds, [WindowKind::FiveHour, WindowKind::Weekly]);
    assert!((reading.windows[0].used.unwrap() - 0.06).abs() < 1e-9);
    assert!(codex_reading(&json!({"rateLimits": {}}), NOW).is_none());
}

#[test]
fn overview_shows_only_enabled_registered_accounts() {
    let (_dir, book) = fresh_book();
    let omp = account("acc_omp", BackendId::Omp, "Main omp");
    let mut disabled = account("acc_off", CLAUDE, "Old Claude");
    disabled.enabled = false;
    book.ingest_stock(
        "acc_omp",
        stock_readings(&[claude_report("a@example.com", 0.5, 0.1, None)]),
        NOW,
    );
    book.ingest_stock(
        "acc_gone",
        stock_readings(&[claude_report("b@example.com", 0.9, 0.1, None)]),
        NOW,
    );
    book.ingest_stock(
        "acc_off",
        stock_readings(&[claude_report("c@example.com", 0.9, 0.1, None)]),
        NOW,
    );

    let overview = book.overview(&[omp.clone(), disabled.clone()], UsageSort::default(), NOW);
    assert_eq!(overview.account_count, 1);
    let keys: Vec<&str> = overview.entries.iter().map(|e| e.key.as_str()).collect();
    assert_eq!(
        keys,
        [omp_key("acc_omp", "anthropic", Some("a@example.com"))]
    );
    // The reading of the account that is gone left the book; the disabled one's stays for when it comes back.
    let again = book.overview(&[omp, disabled], UsageSort::default(), NOW);
    assert_eq!(again.entries.len(), 1);
    // Its samples left with it: registering the same id again finds none.
    let back = account("acc_gone", BackendId::Omp, "Back");
    assert!(book.history(&[back], None, 0).samples.is_empty());
}

#[test]
fn zero_accounts_is_an_empty_overview() {
    let (_dir, book) = fresh_book();
    let overview = book.overview(&[], UsageSort::default(), NOW);
    assert_eq!((overview.account_count, overview.entries.len()), (0, 0));
}

#[test]
fn states_follow_the_account_and_its_last_read() {
    let (_dir, book) = fresh_book();
    let mut expired = account("acc_cursor", CLAUDE, "Cursor-ish");
    expired.status = AccountStatus::NeedsAuth;
    let mut broken = account("acc_broken", CODEX, "Codex");
    broken.status = AccountStatus::Error {
        message: "boom".into(),
    };
    let api = account(
        "acc_api",
        BackendId::DirectApi(DirectApiProvider::Anthropic),
        "Key",
    );
    let fresh = account("acc_new", CODEX, "Codex new");
    let failed = account("acc_failed", BackendId::Omp, "omp");
    book.record_failure("acc_failed", "HTTP 500", false, NOW);
    let auth = account("acc_auth", BackendId::Omp, "omp 2");
    book.record_failure("acc_auth", "401", true, NOW);

    let overview = book.overview(
        &[expired, broken, api, fresh, failed, auth],
        UsageSort::default(),
        NOW,
    );
    let state = |id: &str| {
        overview
            .entries
            .iter()
            .find(|entry| entry.account_id == id)
            .map(|entry| entry.state.clone())
            .unwrap()
    };
    assert_eq!(state("acc_cursor"), UsageState::AuthExpired);
    assert_eq!(
        state("acc_broken"),
        UsageState::RefreshFailed {
            message: "boom".into()
        }
    );
    assert_eq!(state("acc_api"), UsageState::Unsupported);
    assert_eq!(state("acc_new"), UsageState::NoData);
    assert_eq!(
        state("acc_failed"),
        UsageState::RefreshFailed {
            message: "HTTP 500".into()
        }
    );
    assert_eq!(state("acc_auth"), UsageState::AuthExpired);
    // The unmeasured CLI names its backend's provider.
    let fresh = overview
        .entries
        .iter()
        .find(|e| e.account_id == "acc_new")
        .unwrap();
    assert_eq!(fresh.provider, "codex");

    // A read that lands clears the failure.
    book.ingest_stock(
        "acc_failed",
        stock_readings(&[claude_report("x@example.com", 0.2, 0.0, None)]),
        NOW,
    );
    let failed = account("acc_failed", BackendId::Omp, "omp");
    let overview = book.overview(&[failed], UsageSort::default(), NOW);
    assert_eq!(overview.entries[0].state, UsageState::Ok);
}

#[test]
fn one_omp_account_lists_each_sign_in_and_drops_one_it_stops_reporting() {
    let (_dir, book) = fresh_book();
    let omp = account("acc_omp", BackendId::Omp, "omp");
    book.ingest_stock(
        "acc_omp",
        stock_readings(&[
            claude_report("avery@example.com", 0.51, 0.14, Some(0.1)),
            claude_report("morgan@example.com", 0.2, 0.05, None),
        ]),
        NOW,
    );
    assert_eq!(
        book.overview(std::slice::from_ref(&omp), UsageSort::default(), NOW)
            .entries
            .len(),
        2
    );
    book.ingest_stock(
        "acc_omp",
        stock_readings(&[claude_report("avery@example.com", 0.6, 0.2, None)]),
        NOW + 1,
    );
    let overview = book.overview(std::slice::from_ref(&omp), UsageSort::default(), NOW + 1);
    assert_eq!(overview.entries.len(), 1);
    assert_eq!(
        overview.entries[0].credential.as_deref(),
        Some("avery@example.com")
    );
    // An empty read (the bridge's fetch failed) keeps what is known.
    book.ingest_stock("acc_omp", Vec::new(), NOW + 2);
    assert_eq!(
        book.overview(&[omp], UsageSort::default(), NOW + 2)
            .entries
            .len(),
        1
    );
}

#[test]
fn isolated_usage_tracks_registered_providers_and_keeps_partial_model_reports() {
    let (_dir, book) = fresh_book();
    let mut omp = account("acc_omp", BackendId::Omp, "omp");
    omp.storage = AccountStorageSummary::OmpProfile { isolated: true };
    omp.catalog.omp_providers = Some(["anthropic".into(), "google-ai-ultra".into()].into());
    let entries = |account: &RegisteredAccount| {
        book.overview(std::slice::from_ref(account), UsageSort::default(), NOW)
            .entries
    };
    book.record_failure(&omp.id, "no_report", false, NOW);
    let failed = entries(&omp);
    assert_eq!(failed.len(), 2);
    assert!(failed.iter().all(
        |r| matches!(r.provider.as_str(), "anthropic" | "google-ai-ultra")
            && !r.account_label.contains("profile")
            && matches!(r.state, UsageState::RefreshFailed { .. })
    ));
    let google = json!({"provider":"google-ai-ultra","limits":[
        {"id":"gemini-pro:tokens","label":"Pro","usedFraction":0.8,"windowId":"allowance","resetsAt":NOW+DAY},
        {"id":"gemini-flash:tokens","label":"Flash","usedFraction":0.2,"windowId":"allowance","resetsAt":NOW+HOUR}
    ]});
    let ambient = json!({"provider":"openai-codex","limits":[{"id":"5h","usedFraction":0.9}]});
    assert!(book.ingest_profile(&omp, stock_readings(&[google, ambient]), NOW));
    let measured = entries(&omp);
    assert_eq!(measured.len(), 1);
    let row = &measured[0];
    assert_eq!(row.provider, "google-ai-ultra");
    assert_eq!(row.state, UsageState::Ok);
    assert_eq!(row.windows.len(), 2);
    assert!(row.windows.iter().all(|w| w.kind == WindowKind::Model));
    assert_eq!(row.primary.as_deref(), Some("gemini-pro:tokens"));
    assert_eq!(row.next_reset_ms, Some(NOW + DAY));
    assert_eq!(row.peak, Some(0.8));
    assert!(book.ingest_profile(
        &omp,
        stock_readings(&[
            claude_report("fixture@example.invalid", 0.25, 0.0, None),
            json!({"provider":"google-ai-ultra","limits":[]})
        ]),
        NOW + 1
    ));
    assert!(entries(&omp).contains(row));
    omp.catalog
        .omp_providers
        .as_mut()
        .unwrap()
        .remove("google-ai-ultra");
    let after_sign_out = entries(&omp);
    assert_eq!(after_sign_out.len(), 1);
    assert_eq!(after_sign_out[0].provider, "anthropic");
}

/// omp 19.6.0's Google AI Ultra report, as it read the owner's account on 14 Dec 2026 (identity removed): one
/// account-wide monthly allowance; `modelUsages` is each model's share of what was spent, not a limit of its own.
#[test]
fn google_ai_ultra_reads_its_monthly_allowance_and_draws_no_model_share_as_a_limit() {
    let (_dir, book) = fresh_book();
    let mut omp = account("acc_omp", BackendId::Omp, "omp");
    omp.storage = AccountStorageSummary::OmpProfile { isolated: true };
    omp.catalog.omp_providers = Some(["google-ai-ultra".into()].into());
    let resets = NOW + 18 * DAY;
    let report = json!({"provider":"google-ai-ultra","fetchedAt":NOW,"limits":[{
        "id":"monthly","label":"Monthly allowance",
        "scope":{"provider":"google-ai-ultra","accountId":"fixture","windowId":"monthly"},
        "window":{"id":"monthly","label":"Monthly","resetsAt":resets},
        "amount":{"used":0.1,"limit":100,"remaining":99.9,"usedFraction":0.001,"remainingFraction":0.999,"unit":"percent"},
        "status":"ok",
        "modelUsages":[{"modelId":"gemini-4-neon","usedPercentage":100}]
    }],"metadata":{"accountId":"fixture","credentialId":1}});
    book.record_failure(&omp.id, "omp_update:19.6.0", false, NOW - 1);
    assert!(book.ingest_profile(&omp, stock_readings(&[report]), NOW));
    let entries = book
        .overview(std::slice::from_ref(&omp), UsageSort::default(), NOW)
        .entries;
    assert_eq!(entries.len(), 1);
    let row = &entries[0];
    assert_eq!(row.state, UsageState::Ok);
    assert_eq!(row.windows.len(), 1);
    let window = &row.windows[0];
    assert_eq!(
        (
            window.id.as_str(),
            window.kind,
            window.used,
            window.resets_at_ms
        ),
        ("monthly", WindowKind::Monthly, Some(0.001), Some(resets))
    );
    assert_eq!(row.primary.as_deref(), Some("monthly"));
    assert_eq!(row.next_reset_ms, Some(resets));
}

/// An omp too old to read Google AI Ultra is no passing hiccup: figures read before (another sign-in, an older omp)
/// stay on the row, but it says why it stopped (#595).
#[test]
fn an_omp_too_old_for_ultra_is_named_over_the_last_known_figures() {
    let (_dir, book) = fresh_book();
    let omp = account("acc_omp", BackendId::Omp, "omp");
    book.ingest_stock(
        "acc_omp",
        stock_readings(&[claude_report("a@example.com", 0.4, 0.0, None)]),
        NOW - 1,
    );
    let state = |message: &str| {
        book.record_failure("acc_omp", message, false, NOW);
        let entry = book
            .overview(std::slice::from_ref(&omp), UsageSort::default(), NOW)
            .entries
            .remove(0);
        assert!(!entry.windows.is_empty(), "{message}: the figures stay");
        entry.state
    };
    assert_eq!(
        state("omp_update:19.6.0"),
        UsageState::RefreshFailed {
            message: "omp_update:19.6.0".into()
        }
    );
    // A passing miss over the same figures stays quiet.
    assert_eq!(state("no_report"), UsageState::Ok);
}

/// An omp that now answers with nothing to measure settles the "update omp" it was asked for, as it settles a missed
/// read; a refused sign-in is the account's to settle and stays (#595).
#[test]
fn an_answered_read_retires_an_omp_update_but_not_a_refused_sign_in() {
    let (_dir, book) = fresh_book();
    let omp = account("acc_omp", BackendId::Omp, "omp");
    let state = |message: &str, auth: bool| {
        book.record_failure("acc_omp", message, auth, NOW - 1);
        let cleared = book.clear_failure("acc_omp", false);
        let state = book
            .overview(std::slice::from_ref(&omp), UsageSort::default(), NOW)
            .entries
            .remove(0)
            .state;
        (cleared, state)
    };
    assert_eq!(
        state("omp_update:19.6.0", false),
        (true, UsageState::NoData)
    );
    assert_eq!(state("omp_update", false), (true, UsageState::NoData));
    assert_eq!(state("no_report", false), (true, UsageState::NoData));
    assert_eq!(state("401", true), (false, UsageState::AuthExpired));
}

#[test]
fn primary_window_peak_and_next_reset() {
    let (_dir, book) = fresh_book();
    let omp = account("acc_omp", BackendId::Omp, "omp");
    book.ingest_stock(
        "acc_omp",
        stock_readings(&[claude_report("a@example.com", 0.51, 0.74, Some(0.2))]),
        NOW,
    );
    let entry = &book.overview(&[omp], UsageSort::default(), NOW).entries[0];
    let ids: Vec<&str> = entry.windows.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(
        ids,
        ["5h", "7d", "7d:fable"],
        "whole-account windows shortest first, then model caps"
    );
    // The model cap is the tightest, but the row leads with the tightest whole-account window.
    assert_eq!(entry.peak, Some(0.74));
    assert_eq!(entry.primary.as_deref(), Some("7d"));
    assert_eq!(entry.next_reset_ms, Some(NOW + 142 * HOUR));
    assert_eq!(
        entry.plan.as_ref().map(|p| p.label.as_str()),
        Some("Max 20x")
    );
}

#[test]
fn a_passed_reset_reads_zero_until_the_next_reading() {
    let (_dir, book) = fresh_book();
    let omp = account("acc_omp", BackendId::Omp, "omp");
    book.ingest_stock(
        "acc_omp",
        stock_readings(&[claude_report("a@example.com", 0.9, 0.1, Some(1.0))]),
        NOW,
    );
    let later = NOW + 3 * HOUR;
    let entry = &book.overview(&[omp], UsageSort::default(), later).entries[0];
    let five = entry.windows.iter().find(|w| w.id == "5h").unwrap();
    assert_eq!(
        (five.used, five.status, five.resets_at_ms),
        (Some(0.0), WindowStatus::Ok, None)
    );
    assert_eq!(entry.primary.as_deref(), Some("7d"));
}

#[test]
fn claude_stream_windows_merge_into_one_reading() {
    let (_dir, book) = fresh_book();
    let claude = account("acc_claude", CLAUDE, "Claude work");
    let event = |kind: &str, used: Value| {
        claude_rate_limit_window(&json!({"type": "rate_limit_event", "rate_limit_info": {"rateLimitType": kind, "utilization": used, "status": "allowed"}})).unwrap()
    };
    book.record_window(
        "acc_claude",
        "claude_code",
        UsageSource::ClaudeStream,
        event("five_hour", json!(0.3)),
        NOW,
    );
    book.record_window(
        "acc_claude",
        "claude_code",
        UsageSource::ClaudeStream,
        event("seven_day", json!(0.5)),
        NOW + 1,
    );
    // A status-only line keeps the measured share.
    book.record_window(
        "acc_claude",
        "claude_code",
        UsageSource::ClaudeStream,
        event("five_hour", Value::Null),
        NOW + 2,
    );
    let entry = &book
        .overview(&[claude], UsageSort::default(), NOW + 2)
        .entries[0];
    assert_eq!(entry.windows.len(), 2);
    assert_eq!(entry.windows[0].used, Some(0.3));
    assert_eq!(entry.source, Some(UsageSource::ClaudeStream));
    assert_eq!(entry.key, "acc_claude");
}

#[test]
fn codex_reading_keeps_the_last_known_plan() {
    let (_dir, book) = fresh_book();
    let codex = account("acc_codex", CODEX, "Codex");
    let with_plan = codex_reading(&json!({"rateLimits": {"planType": "pro", "primary": {"usedPercent": 10.0, "windowDurationMins": 300}}}), NOW).unwrap();
    book.record_reading("acc_codex", with_plan, NOW);
    let without = codex_reading(
        &json!({"rateLimits": {"primary": {"usedPercent": 12.0, "windowDurationMins": 300}}}),
        NOW + 1,
    )
    .unwrap();
    book.record_reading("acc_codex", without, NOW + 1);
    let entry = &book
        .overview(&[codex], UsageSort::default(), NOW + 1)
        .entries[0];
    assert_eq!(entry.plan.as_ref().map(|p| p.tier), Some(PlanTier::Pro));
    assert_eq!(entry.peak, Some(0.12));
}

fn sortable(key: &str, provider: &str, peak: Option<f64>, state: UsageState) -> UsageEntry {
    UsageEntry {
        cooldown_until_ms: None,
        next_account_id: None,
        key: key.into(),
        account_id: key.into(),
        account_label: key.into(),
        backend: CLAUDE,
        provider: provider.into(),
        credential: None,
        plan: None,
        windows: Vec::new(),
        state,
        fetched_at_ms: None,
        peak,
        primary: None,
        next_reset_ms: None,
        source: None,
        credits: None,
        active: false,
    }
}

#[test]
fn sorting_by_usage_or_name_keeps_failures_and_unmeasured_last() {
    let mut entries = vec![
        sortable("cursor", "cursor", None, UsageState::AuthExpired),
        sortable("codex", "codex", Some(0.06), UsageState::Ok),
        sortable("api", "anthropic", None, UsageState::Unsupported),
        sortable("claude", "claude_code", Some(0.51), UsageState::Ok),
        sortable(
            "opencode",
            "opencode-go",
            None,
            UsageState::RefreshFailed {
                message: "x".into(),
            },
        ),
    ];
    let order = |entries: &[UsageEntry]| entries.iter().map(|e| e.key.clone()).collect::<Vec<_>>();
    sort_entries(&mut entries, sort(SortKey::Usage, SortOrder::Desc));
    assert_eq!(
        order(&entries),
        ["claude", "codex", "cursor", "opencode", "api"]
    );
    sort_entries(&mut entries, sort(SortKey::Usage, SortOrder::Asc));
    assert_eq!(
        order(&entries),
        ["codex", "claude", "cursor", "opencode", "api"]
    );
    sort_entries(&mut entries, sort(SortKey::Name, SortOrder::Asc));
    assert_eq!(
        order(&entries),
        ["claude", "codex", "cursor", "opencode", "api"]
    );
    sort_entries(&mut entries, sort(SortKey::Name, SortOrder::Desc));
    assert_eq!(
        order(&entries),
        ["codex", "claude", "opencode", "cursor", "api"]
    );
}

#[test]
fn history_samples_changes_and_trims_old_ones() {
    let (dir, book) = fresh_book();
    let claude = account("acc_claude", CLAUDE, "Claude");
    let window = |used: f64| UsageWindow {
        id: "5h".into(),
        kind: WindowKind::FiveHour,
        label: String::new(),
        used: Some(used),
        resets_at_ms: None,
        duration_ms: Some(5 * HOUR),
        status: WindowStatus::Ok,
        group: None,
    };
    book.record_window(
        "acc_claude",
        "claude_code",
        UsageSource::ClaudeStream,
        window(0.1),
        NOW,
    );
    book.record_window(
        "acc_claude",
        "claude_code",
        UsageSource::ClaudeStream,
        window(0.101),
        NOW + 1000,
    );
    book.record_window(
        "acc_claude",
        "claude_code",
        UsageSource::ClaudeStream,
        window(0.2),
        NOW + 2000,
    );
    book.record_window(
        "acc_claude",
        "claude_code",
        UsageSource::ClaudeStream,
        window(0.2),
        NOW + 20 * 60 * 1000,
    );
    let accounts = [claude.clone()];
    let history = book.history(&accounts, Some("acc_claude"), 0);
    let shares: Vec<f64> = history.samples.iter().map(|s| s.used).collect();
    assert_eq!(
        shares,
        [0.1, 0.2, 0.2],
        "a tiny move is no sample; 15 minutes later is one"
    );
    assert_eq!(
        book.history(&accounts, Some("acc_other"), 0).samples.len(),
        0
    );
    assert_eq!(book.history(&accounts, None, NOW + 2000).samples.len(), 2);

    // The book survives a restart of the core (a fresh book on the same file).
    let reread = UsageBookProbe::reopen(dir.path());
    assert_eq!(reread.history(&accounts, None, 0).samples.len(), 3);
    assert_eq!(
        reread
            .overview(&[claude], UsageSort::default(), NOW)
            .entries[0]
            .peak,
        Some(0.2)
    );

    // Samples older than the keep window go with the next write.
    book.record_window(
        "acc_claude",
        "claude_code",
        UsageSource::ClaudeStream,
        window(0.5),
        NOW + HISTORY_KEEP_MS + DAY,
    );
    assert_eq!(book.history(&accounts, None, 0).samples.len(), 1);
}

#[test]
fn history_lists_only_enabled_registered_accounts() {
    let (_dir, book) = fresh_book();
    let omp = account("acc_omp", BackendId::Omp, "Main omp");
    let claude = account("acc_claude", CLAUDE, "Claude");
    let mut off = account("acc_off", CLAUDE, "Old Claude");
    off.enabled = false;
    for id in ["acc_omp", "acc_off", "acc_gone"] {
        book.ingest_stock(
            id,
            stock_readings(&[claude_report("a@example.com", 0.5, 0.1, None)]),
            NOW,
        );
    }
    book.record_reading(
        "acc_claude",
        codex_reading(
            &json!({"rateLimits": {"primary": {"usedPercent": 30.0, "windowDurationMins": 300}}}),
            NOW,
        )
        .unwrap(),
        NOW,
    );
    let accounts = [omp, claude, off];
    let keys = |key: Option<&str>| -> Vec<String> {
        let mut keys: Vec<String> = book
            .history(&accounts, key, 0)
            .samples
            .into_iter()
            .map(|sample| sample.key)
            .collect();
        keys.dedup();
        keys
    };
    let omp_sign_in = omp_key("acc_omp", "anthropic", Some("a@example.com"));
    let all = keys(None);
    assert!(
        all.iter()
            .all(|key| key == &omp_sign_in || key == "acc_claude"),
        "{all:?}"
    );
    assert!(all.contains(&omp_sign_in) && all.iter().any(|key| key == "acc_claude"));
    // Asking for a disabled or removed account's key by name answers nothing either.
    let off_key = omp_key("acc_off", "anthropic", Some("a@example.com"));
    let gone_key = omp_key("acc_gone", "anthropic", Some("a@example.com"));
    assert!(keys(Some(&off_key)).is_empty());
    assert!(keys(Some(&gone_key)).is_empty());
    assert!(
        book.history(&[], None, 0).samples.is_empty(),
        "no account, no history"
    );
}

#[tokio::test]
async fn usage_history_ipc_answers_only_enabled_registered_accounts() {
    let profile = tempfile::tempdir().unwrap();
    let registry = crate::accounts::registry_for_dir(profile.path());
    let omp_id = registry
        .add_omp(AddOmpRequest {
            label: "omp".into(),
            mode: OmpAddMode::ExistingHost,
        })
        .account
        .expect("omp account")
        .id;
    let book = book_for_dir(profile.path());
    let reports = json!([claude_report("a@example.com", 0.4, 0.1, None)]);
    assert!(ingest_stock(
        &registry,
        &book,
        &json!({"accountId": omp_id, "reports": reports})
    ));
    // A reading left by an account removed since (its id still in the file).
    book.ingest_stock(
        "acct_removed",
        stock_readings(&[claude_report("b@example.com", 0.9, 0.1, None)]),
        NOW,
    );
    let ctx = crate::ipc::IpcContext {
        user_data: Some(profile.path().to_path_buf()),
        ..crate::test_ipc_context(Some(1), None)
    };
    let keys = |answer: Value| -> Vec<String> {
        answer["samples"]
            .as_array()
            .unwrap()
            .iter()
            .map(|sample| sample["key"].as_str().unwrap().to_owned())
            .collect()
    };
    let all = super::ipc::ipc_usage_history(ctx.clone(), vec![json!({"sinceMs": 0})])
        .await
        .unwrap()
        .unwrap();
    let all = keys(all);
    assert!(!all.is_empty());
    assert!(
        all.iter().all(|key| key.starts_with(&format!("{omp_id}/"))),
        "{all:?}"
    );
    let removed = super::ipc::ipc_usage_history(
        ctx.clone(),
        vec![json!({"sinceMs": 0, "key": omp_key("acct_removed", "anthropic", Some("b@example.com"))})],
    )
    .await
    .unwrap()
    .unwrap();
    assert!(keys(removed).is_empty());

    let updated = registry.update(crate::accounts::types::UpdateAccountRequest {
        id: omp_id,
        label: None,
        enabled: Some(false),
        custom_base_url: None,
    });
    assert!(updated.account.is_some_and(|account| !account.enabled));
    let disabled = super::ipc::ipc_usage_history(ctx, vec![json!({"sinceMs": 0})])
        .await
        .unwrap()
        .unwrap();
    assert!(
        keys(disabled).is_empty(),
        "a disabled account's history stays in the core"
    );
}

#[test]
fn a_stock_report_without_its_read_time_was_read_now() {
    let (_dir, book) = fresh_book();
    let omp = account("acc_omp", BackendId::Omp, "Main omp");
    let mut report = claude_report("a@example.com", 0.5, 0.1, None);
    report["fetchedAt"] = json!(0);
    let mut missing = claude_report("b@example.com", 0.4, 0.1, None);
    missing.as_object_mut().unwrap().remove("fetchedAt");
    book.ingest_stock("acc_omp", stock_readings(&[report, missing]), NOW);
    let overview = book.overview(std::slice::from_ref(&omp), UsageSort::default(), NOW);
    assert_eq!(overview.entries.len(), 2);
    assert!(
        overview
            .entries
            .iter()
            .all(|entry| entry.fetched_at_ms == Some(NOW))
    );
    let history = book.history(&[omp], None, 0);
    assert!(!history.samples.is_empty());
    assert!(history.samples.iter().all(|sample| sample.at_ms == NOW));
}

#[test]
fn a_rejected_percentage_reads_as_one_full_window() {
    let line = json!({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "rateLimitType": "five_hour", "utilization": 100}});
    let window = claude_rate_limit_window(&line).unwrap();
    assert_eq!(
        (window.used, window.status),
        (Some(1.0), WindowStatus::Exhausted)
    );
}

#[test]
fn huge_window_lengths_saturate() {
    assert_eq!(
        window_kind("99999999999999999d"),
        (WindowKind::Other, Some(u64::MAX))
    );
    let params =
        json!({"rateLimits": {"primary": {"usedPercent": 6.0, "windowDurationMins": 1e30}}});
    let reading = codex_reading(&params, NOW).unwrap();
    assert_eq!(reading.windows[0].duration_ms, Some(u64::MAX));
}

#[test]
fn history_is_capped() {
    let mut samples: Vec<UsageSample> = (0..(HISTORY_CAP + 10))
        .map(|step| UsageSample {
            at_ms: NOW + step as u64,
            key: "acc".into(),
            window: "5h".into(),
            used: 0.5,
        })
        .collect();
    trim(&mut samples, NOW + HISTORY_CAP as u64 + 10);
    assert_eq!(samples.len(), HISTORY_CAP);
    assert_eq!(samples[0].at_ms, NOW + 10, "the oldest went first");
}

/// A book read from disk again, as a restarted core would (the process-wide one is kept per directory).
struct UsageBookProbe;

impl UsageBookProbe {
    fn reopen(dir: &std::path::Path) -> std::sync::Arc<UsageBook> {
        let copy = tempfile::tempdir().unwrap().keep();
        std::fs::copy(
            dir.join(super::book::BOOK_FILE),
            copy.join(super::book::BOOK_FILE),
        )
        .unwrap();
        book_for_dir(&copy)
    }
}

#[test]
fn stock_reports_are_taken_only_for_a_registered_omp_account() {
    let profile = tempfile::tempdir().unwrap();
    let registry = AccountRegistry::new(profile.path());
    let added = registry.add_omp(AddOmpRequest {
        label: "omp".into(),
        mode: OmpAddMode::ExistingHost,
    });
    let omp_id = added.account.expect("omp account").id;
    let book = book_for_dir(profile.path());
    let reports = json!([claude_report("a@example.com", 0.4, 0.1, None)]);
    assert!(ingest_stock(
        &registry,
        &book,
        &json!({"accountId": omp_id, "reports": reports})
    ));
    assert!(!ingest_stock(
        &registry,
        &book,
        &json!({"accountId": "acc_unknown", "reports": reports})
    ));
    assert!(!ingest_stock(
        &registry,
        &book,
        &json!({"reports": reports})
    ));
    let accounts = registry.list().unwrap().accounts;
    let overview = book.overview(&accounts, UsageSort::default(), NOW);
    assert_eq!(overview.entries.len(), 1);
    assert_eq!(overview.entries[0].account_id, omp_id);
}

#[test]
fn wire_shape_is_camel_case_with_tagged_state() {
    let (_dir, book) = fresh_book();
    let mut expired = account("acc_x", CLAUDE, "Claude");
    expired.status = AccountStatus::NeedsAuth;
    let value = serde_json::to_value(book.overview(&[expired], UsageSort::default(), NOW)).unwrap();
    assert_eq!(value["accountCount"], 1);
    assert_eq!(value["sort"], json!({"key": "usage", "order": "desc"}));
    let entry = &value["entries"][0];
    assert_eq!(entry["state"], json!({"state": "auth_expired"}));
    assert_eq!(
        entry["backend"],
        json!({"kind": "provider_cli", "provider": "claude_code"})
    );
    assert_eq!(entry["accountLabel"], "Claude Code");
    assert!(entry.get("peak").is_none());
}

fn codex_limits(week: u64, five: u64, reset: u64, at: u64) -> Reading {
    codex_reading(
        &json!({
            "primary":{"usedPercent":five,"windowDurationMins":300,"resetsAt":NOW+59*60_000},
            "secondary":{"usedPercent":week,"windowDurationMins":10080,"resetsAt":reset},
        }),
        at,
    )
    .unwrap()
}

fn codex_pick(book: &UsageBook, at: u64, error: Option<Value>) -> Value {
    super::rotation::decide(
        book,
        &[account("a", CODEX, "A")],
        &super::rotation::Request {
            account_id: "a".into(),
            error,
            ..Default::default()
        },
        crate::accounts::RotationStrategy::Quota,
        at,
    )
}

fn reject_codex(book: &UsageBook) {
    let reset = NOW + 3 * DAY;
    let error = json!({"code":"usageLimitExceeded","resetsAtMs":reset});
    assert_eq!(
        codex_pick(book, NOW, Some(error)),
        json!({"action":"stop","resetAtMs":reset})
    );
}

#[test]
fn early_reset_reopens_a_rejected_week_on_the_first_live_read() {
    for week in [0, 10, 18] {
        let (_dir, book) = fresh_book();
        book.record_reading("a", codex_limits(100, 0, NOW + 3 * DAY, NOW - 1), NOW);
        reject_codex(&book);
        let mut reading = codex_limits(week, 5, NOW + 165 * HOUR, NOW + 1);
        reading.source = UsageSource::CodexUsage;
        book.record_reading("a", reading, NOW + 2);
        assert_eq!(codex_pick(&book, NOW + 2, None)["action"], "stay");
        assert!(book.active_cooldowns(NOW).is_empty());
        // Another spent account can actually select the recovered sibling in both modes.
        book.record_reading("b", codex_limits(100, 0, NOW + DAY, NOW + 1), NOW + 2);
        let accounts = [account("a", CODEX, "A"), account("b", CODEX, "B")];
        let req = super::rotation::Request {
            account_id: "b".into(),
            ..Default::default()
        };
        for mode in [
            crate::accounts::RotationStrategy::Quota,
            crate::accounts::RotationStrategy::Drain,
        ] {
            let next = super::rotation::decide(&book, &accounts, &req, mode, NOW + 2);
            assert_eq!(next["accountId"], "a");
        }
    }
}

#[test]
fn early_reset_replaces_the_old_week_with_the_still_spent_five_hours() {
    let (_dir, book) = fresh_book();
    book.record_reading("a", codex_limits(100, 0, NOW + 3 * DAY, NOW - 1), NOW);
    reject_codex(&book);
    book.record_reading(
        "a",
        codex_limits(16, 100, NOW + 165 * HOUR, NOW + 1),
        NOW + 2,
    );
    let reset = NOW + 59 * 60_000;
    assert_eq!(
        codex_pick(&book, NOW + 2, None),
        json!({"action":"stop","resetAtMs":reset})
    );
    let overview = book.overview(&[account("a", CODEX, "A")], Default::default(), NOW + 2);
    assert_eq!(overview.entries[0].cooldown_until_ms, Some(reset));
    assert_eq!(codex_pick(&book, reset, None)["action"], "stay");
}

#[test]
fn early_reset_never_trusts_pre_rejection_or_replayed_usage() {
    let (_dir, book) = fresh_book();
    book.record_reading("a", codex_limits(100, 0, NOW + 3 * DAY, NOW - 2), NOW);
    reject_codex(&book);
    for at in [NOW - 1, NOW] {
        book.record_reading("a", codex_limits(0, 0, NOW + 165 * HOUR, at), NOW + 2);
        assert_eq!(codex_pick(&book, NOW + 2, None)["action"], "stop");
    }
    book.record_reading("a", codex_limits(0, 0, NOW + 165 * HOUR, NOW + 3), NOW + 4);
    assert_eq!(codex_pick(&book, NOW + 4, None)["action"], "stay");
    let (_dir, book) = fresh_book();
    let cached = |at| codex_limits(12, 5, NOW + 165 * HOUR, at);
    book.record_reading("a", cached(NOW - 1), NOW);
    reject_codex(&book);
    book.record_reading("a", cached(NOW + 1), NOW + 2);
    assert_eq!(codex_pick(&book, NOW + 2, None)["action"], "stop");
}

#[test]
fn early_reset_keeps_antigravity_pools_separate() {
    use super::rotation::{Request, decide};
    use crate::accounts::RotationStrategy;
    let (_dir, book) = fresh_book();
    let accounts = [account(
        "a",
        BackendId::ProviderCli(ProviderCliKind::Antigravity),
        "A",
    )];
    let pick = |model: &str, error: bool, now| {
        decide(
            &book,
            &accounts,
            &Request {
                account_id: "a".into(),
                model: Some(model.into()),
                error: error.then(|| json!({"code":"account_quota_exhausted"})),
                ..Default::default()
            },
            RotationStrategy::Drain,
            now,
        )
    };
    book.record_reading("a", antigravity_reading(1., 1.), NOW);
    for model in ["gemini-pro", "claude-opus"] {
        assert_eq!(pick(model, true, NOW)["action"], "stop");
    }
    let mut update = antigravity_reading(0.1, 1.);
    update.fetched_at_ms += 1;
    book.record_reading("a", update, NOW + 1);
    assert_eq!(pick("gemini-pro", false, NOW + 1)["action"], "stay");
    assert_eq!(pick("claude-opus", false, NOW + 1)["action"], "stop");
    let scopes = &book.active_cooldowns(NOW)["a"];
    assert_eq!(scopes.len(), 1);
    assert_eq!(scopes["antigravity:claude_gpt"], NOW + 4 * HOUR);
}

#[test]
fn early_reset_requires_the_rejected_omp_sign_in_and_model() {
    use super::rotation::{Request, decide};
    use crate::accounts::RotationStrategy;
    let (_dir, book) = fresh_book();
    let accounts = [account("a", BackendId::Omp, "A")];
    let report = |credential: &str, at: u64, used: f64| {
        json!({
            "provider":"google-ai-ultra","account":credential,"fetchedAt":at,"limits":[
                {"id":"gemini-pro:tokens","usedFraction":used,"windowId":"allowance","resetsAt":NOW+DAY},
                {"id":"gemini-flash:tokens","usedFraction":1.0,"windowId":"allowance","resetsAt":NOW+HOUR}
            ]
        })
    };
    let pick = |model: &str, error: bool, now| {
        decide(
            &book,
            &accounts,
            &Request {
                account_id: "a".into(),
                provider: Some("google-ai-ultra".into()),
                model: Some(model.into()),
                error: error.then(|| json!({"code":"account_quota_exhausted"})),
                ..Default::default()
            },
            RotationStrategy::Quota,
            now,
        )
    };
    book.ingest_stock("a", stock_readings(&[report("one", NOW, 1.)]), NOW);
    assert_eq!(pick("gemini-pro", true, NOW)["action"], "stop");
    book.ingest_stock(
        "a",
        stock_readings(&[report("one", NOW, 0.), report("two", NOW + HOUR / 2, 0.)]),
        NOW + HOUR / 2,
    );
    assert_eq!(
        book.active_cooldowns(NOW)["a"]["google-ai-ultra"],
        NOW + DAY
    );
    book.ingest_stock(
        "a",
        stock_readings(&[report("one", NOW + HOUR / 2 + 1, 0.1)]),
        NOW + HOUR / 2 + 1,
    );
    assert!(book.active_cooldowns(NOW).is_empty());
    assert_eq!(
        pick("gemini-pro", false, NOW + HOUR / 2 + 1)["action"],
        "stay"
    );
    assert_eq!(
        pick("gemini-flash", false, NOW + HOUR / 2 + 1)["action"],
        "stop"
    );
}

#[test]
fn early_reset_claude_stream_updates_only_the_reported_window() {
    let (_dir, book) = fresh_book();
    let accounts = [account("a", CLAUDE, "A")];
    let record = |kind, utilization, reset, at| {
        let event = json!({"type":"rate_limit_event","rate_limit_info":{
            "rateLimitType":kind, "utilization":utilization, "resetsAt":reset
        }});
        book.record_window(
            "a",
            "claude_code",
            UsageSource::ClaudeStream,
            claude_rate_limit_window(&event).unwrap(),
            at,
        );
    };
    record("seven_day", 1., NOW + DAY, NOW - 2);
    record("seven_day_opus", 1., NOW + HOUR, NOW - 1);
    let request = super::rotation::Request {
        account_id: "a".into(),
        model: Some("claude-opus-4".into()),
        error: Some(json!({"code":"usage_limit_reached"})),
        ..Default::default()
    };
    super::rotation::decide(
        &book,
        &accounts,
        &request,
        crate::accounts::RotationStrategy::Quota,
        NOW,
    );
    record("seven_day", 0., NOW + 7 * DAY, NOW + 1);
    assert_eq!(book.active_cooldowns(NOW)["a"]["claude_code"], NOW + HOUR);
    record("seven_day_opus", 0.1, NOW + 7 * DAY, NOW + 2);
    assert!(book.active_cooldowns(NOW).is_empty());
}

#[test]
fn early_reset_keeps_a_spent_window_missing_from_a_partial_read() {
    let (_dir, book) = fresh_book();
    book.record_reading("a", codex_limits(100, 100, NOW + 3 * DAY, NOW - 1), NOW);
    reject_codex(&book);
    let mut partial = codex_limits(0, 0, NOW + 165 * HOUR, NOW + 1);
    partial.windows.retain(|w| w.kind == WindowKind::Weekly);
    book.record_reading("a", partial, NOW + 2);
    assert_eq!(book.active_cooldowns(NOW)["a"]["codex"], NOW + 59 * 60_000);
    assert_eq!(codex_pick(&book, NOW + 2, None)["action"], "stop");
}

#[test]
fn auth_rejections_override_fresh_readings_until_recovery_without_spending_quota() {
    use super::rotation::{Request, RotationPhase, decide};
    use crate::accounts::RotationStrategy;
    let accounts = [account("a", CODEX, "A"), account("b", CODEX, "B")];
    let (_dir, book) = fresh_book();
    book.record_reading("a", codex_limits(0, 0, NOW + DAY, NOW - 1), NOW);
    book.record_reading("b", codex_limits(20, 24, NOW + DAY, NOW - 1), NOW);
    let pick = |phase, error| {
        decide(
            &book,
            &accounts,
            &Request {
                account_id: "a".into(),
                phase: Some(phase),
                error,
                ..Default::default()
            },
            RotationStrategy::Drain,
            NOW,
        )
    };
    for error in [
        json!({"code":"invalid_grant"}),
        json!({"code":"refresh_token_reused"}),
        json!({"code":"authentication_error"}),
        json!({"code":401}),
        json!({"message":"HTTP 401 Unauthorized"}),
        json!({"message":"Your access token could not be refreshed because your refresh token was revoked. Please log out and sign in again."}),
        json!({"message":"Your login session has expired. Please sign in again."}),
        json!({"message":"Failed to refresh access token"}),
        json!({"message":"Re-authentication required"}),
    ] {
        assert_eq!(
            pick(RotationPhase::Error, Some(error.clone()))["accountId"],
            "b",
            "{error}"
        );
        assert!(book.active_cooldowns(NOW).is_empty());
        for phase in [RotationPhase::Spawn, RotationPhase::TurnStart] {
            assert_eq!(pick(phase, None)["accountId"], "b");
        }
        assert!(book.clear_auth_failure("a"));
        assert_eq!(pick(RotationPhase::Spawn, None)["action"], "stay");
    }
    for message in [
        "Could not refresh access token: network timeout",
        "Failed to refresh access token: HTTP 503",
        "HTTP 403 Forbidden",
        "Tool failed at line 401",
        "MCP server requires authentication",
    ] {
        assert_eq!(
            pick(RotationPhase::Error, Some(json!({"message":message})))["action"],
            "stay",
            "{message}"
        );
        assert_eq!(pick(RotationPhase::Spawn, None)["action"], "stay");
    }
}

#[test]
fn auth_rejections_override_only_the_refused_omp_provider() {
    use super::rotation::{Request, decide};
    use crate::accounts::RotationStrategy;
    let [_, _, mut omp] = omp_and_cli_accounts();
    let mut second = omp.cached_models[0].clone();
    second.sub_provider = Some("second".into());
    omp.cached_models.push(second);
    omp.catalog
        .omp_providers
        .as_mut()
        .unwrap()
        .insert("second".into());
    let (_dir, book) = fresh_book();
    let pick = |provider: &str, error| {
        decide(
            &book,
            std::slice::from_ref(&omp),
            &Request {
                account_id: "omp".into(),
                provider: Some(provider.into()),
                model: Some("gemini-4-neon".into()),
                error,
                ..Default::default()
            },
            RotationStrategy::Drain,
            NOW,
        )
    };
    let first = "google-ai-ultra";
    assert_eq!(
        pick(first, Some(json!({"code":"invalid_grant"})))["subProvider"],
        "second"
    );
    assert_eq!(pick(first, None)["subProvider"], "second");
    assert_eq!(pick("second", None)["action"], "stay");
    assert!(book.ingest_profile(
        &omp,
        stock_readings(&[ultra_report_resetting(0.01, NOW + DAY)]),
        NOW + 1
    ));
    // This report predates the rejection. A newer provider reading proves recovery.
    assert_eq!(pick(first, None)["subProvider"], "second");
    let mut fresh = ultra_report(0.01);
    fresh["fetchedAt"] = json!(NOW + 2);
    assert!(book.ingest_profile(&omp, stock_readings(&[fresh]), NOW + 2));
    assert_eq!(pick(first, None)["action"], "stay");
}

#[test]
fn account_rotation_uses_whole_account_windows_and_one_explicit_cooldown() {
    use super::rotation::{Request, decide};
    use crate::accounts::RotationStrategy;
    let (_dir, book) = fresh_book();
    let mut accounts = [
        account("a", CODEX, "A"),
        account("b", CODEX, "A"),
        account("foreign", CLAUDE, "C"),
    ];
    accounts[1].identity.email = Some("next@example.test".into());
    accounts[1].identity.org_name = Some("Studio".into());
    let record = |id, percent, reset| {
        let reading = codex_reading(
            &json!({"primary":{"usedPercent":percent,"windowDurationMins":300,"resetsAt":reset}}),
            NOW,
        )
        .unwrap();
        book.record_reading(id, reading, NOW);
    };
    let pick = |error| {
        decide(
            &book,
            &accounts,
            &Request {
                account_id: "a".into(),
                provider: None,
                error,
                ..Default::default()
            },
            RotationStrategy::Quota,
            NOW,
        )
    };
    record("a", 100, NOW + HOUR);
    record("foreign", 0, NOW + HOUR);
    // Unmeasured (NoData) same-provider sibling `b` is eligible when `a` is exhausted; foreign provider is never picked.
    assert_eq!(pick(None)["accountId"], "b");
    record("b", 25, NOW + DAY);
    assert_eq!(pick(None)["accountId"], "b");
    assert_eq!(pick(None)["label"], "next@example.test");
    let mut without_email = accounts.clone();
    without_email[1].identity.email = None;
    let current = Request {
        account_id: "a".into(),
        ..Default::default()
    };
    assert_eq!(
        decide(
            &book,
            &without_email,
            &current,
            RotationStrategy::Quota,
            NOW
        )["label"],
        "Studio"
    );
    without_email[1].identity.org_name = None;
    assert_eq!(
        decide(
            &book,
            &without_email,
            &current,
            RotationStrategy::Quota,
            NOW
        )["label"],
        "Codex CLI · #b"
    );
    record("a", 10, NOW + HOUR);
    for message in [
        "429 retry-after-ms=5000",
        "All available accounts have exhausted a shared session limit",
    ] {
        assert_eq!(
            pick(Some(json!({"code":"429","message":message})))["action"],
            "stay"
        );
        assert_eq!(pick(None)["action"], "stay");
    }
    let error = json!({"code":"usageLimitExceeded","resets_at":(NOW+HOUR)/1000});
    assert_eq!(pick(Some(error))["accountId"], "b");
    assert_eq!(pick(None)["accountId"], "b");
    record("b", 100, NOW + DAY);
    assert_eq!(pick(None), json!({"action":"stop","resetAtMs":NOW+HOUR}));
    assert_eq!(
        decide(
            &book,
            &accounts,
            &Request {
                account_id: "a".into(),
                ..Default::default()
            },
            RotationStrategy::Quota,
            NOW + HOUR
        )["action"],
        "stay"
    );
}

#[test]
fn registered_rotation_is_always_on_and_handles_missing_omp_sub_provider() {
    use super::rotation::{Request, registered};
    let profile = tempfile::tempdir().unwrap();
    let bins = tempfile::tempdir().unwrap();
    let program = bins
        .path()
        .join(if cfg!(windows) { "omp.exe" } else { "omp" });
    std::fs::write(&program, b"").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut env = crate::agent::backends::detect::DiscoveryEnv::from_host();
    env.path_dirs = vec![bins.path().into()];
    env.extra_dirs.clear();
    env.managed_dirs.clear();
    let reg = AccountRegistry::new(profile.path()).with_discovery_env(env);
    let add = |label: &str| {
        reg.add_omp(AddOmpRequest {
            label: label.into(),
            mode: OmpAddMode::Isolated,
        })
        .account
        .unwrap()
        .id
    };
    let a = add("First");
    let b = add("Second");
    let now = crate::clock::now_ms();
    let book = book_for_dir(profile.path());
    for (id, percent) in [(&a, 1.0), (&b, 0.4)] {
        let env = reg.resolve_session(id).unwrap().isolated_env;
        let dir = std::path::Path::new(&env["OMP_AGENT_DIR"]);
        std::fs::write(dir.join("models.yml"), "providers: {anthropic: {}}").unwrap();
        let report = json!({"provider":"anthropic","fetchedAt":now,"limits":[{"id":"5h","windowId":"5h","usedFraction":percent,"resetsAt":now+HOUR}]});
        assert!(ingest_stock(
            &reg,
            &book,
            &json!({"accountId":id,"reports":[report]})
        ));
    }
    // Rotation is always ON by default without toggling `rotateOnUsageLimit`.
    let mut req = Request {
        account_id: a.clone(),
        provider: Some("anthropic".into()),
        ..Default::default()
    };
    assert_eq!(registered(&reg, &req).unwrap()["accountId"], b);
    // Missing `subProvider` on OMP falls back cleanly using model prefix or active entry provider instead of staying.
    req.provider = None;
    req.model = Some("anthropic/claude-sonnet-4-6".into());
    assert_eq!(registered(&reg, &req).unwrap()["accountId"], b);
    req.model = None;
    assert_eq!(registered(&reg, &req).unwrap()["accountId"], b);
    // An explicit unknown provider still stays.
    req.provider = Some("other".into());
    assert_eq!(registered(&reg, &req).unwrap()["action"], "stay");
}

const CREDIT_ERROR: &str = "Your workspace is out of credits. Add credits to continue.";

#[test]
fn credit_exhaustion_requires_a_rejection_on_every_backend() {
    use super::rotation::explicit;
    for backend in [
        CODEX,
        CLAUDE,
        BackendId::ProviderCli(ProviderCliKind::Antigravity),
        BackendId::DirectApi(DirectApiProvider::OpenAi),
        BackendId::Omp,
    ] {
        for error in [
            json!({"message": CREDIT_ERROR}),
            json!({"message":"Add credits to continue."}),
            json!({"message":"OUT OF CREDITS"}),
            json!({"message":"Your workspace is out of credits"}),
            json!({"message":"usage limit"}),
            json!({"message":"Codex error: usage limit"}),
            json!({"message":"You've hit your ChatGPT usage limit"}),
            json!({"message":"You've hit your Codex usage limit"}),
            json!({"message":"You've hit your 5-hour usage limit"}),
            json!({"message":"Your workspace has reached its usage limit"}),
            json!({"message":"API Error: You've hit your Claude limit"}),
            json!({"message":"API Error: You've hit your weekly limit"}),
            json!({"message":"no credits remaining"}),
            json!({"message":"exceeded your current quota"}),
            json!({"message":"credits exhausted"}),
            json!({"message":"Your credit balance is too low to access this API."}),
            json!({"message":"Your quota has been exceeded."}),
            json!({"code":"insufficient_quota"}),
            json!({"code":"quota_error"}),
            json!({"code":"billing_hard_limit_reached"}),
            json!({"code":"credits_exhausted"}),
            json!({"code":"HTTP_402"}),
            json!({"message":"Prepaid balance has been used up"}),
            json!({"message":"You have reached your specified workspace API usage limits."}),
        ] {
            assert!(explicit(&error, backend), "{backend:?}: {error}");
        }
        for text in [
            "The billing portal is unavailable",
            "Permission denied reading credits or quota",
            "Could not read quota_error details",
            "All available accounts have exhausted their quota",
            "Could not fetch usage limits",
        ] {
            assert!(
                !explicit(&json!({"message":text}), backend),
                "{backend:?}: {text}"
            );
        }
        assert!(!explicit(&json!({"code":"fetch_quota_error"}), backend));
        assert!(!explicit(
            &json!({"code":"quota_error","message":"All available accounts have exhausted their quota"}),
            backend
        ));
    }
}

#[test]
fn simultaneous_credit_rejections_share_cooldowns_and_use_only_live_accounts() {
    use super::rotation::{Request, decide};
    use crate::accounts::{RotationStrategy, curated_models_for, types::ModelsSource};

    let mut model = curated_models_for(CODEX).remove(0);
    model.id = "gpt-6.3-astra".into();
    model.sub_provider = Some("openai-codex".into());
    let registered = |id| {
        let mut profile = account(id, BackendId::Omp, id);
        profile.cached_models = vec![model.clone()];
        profile.catalog.models_source = ModelsSource::Live;
        profile
    };
    let accounts = [registered("a"), registered("b"), registered("c")];
    for profiles in [&accounts[..2], &accounts[..]] {
        let (_dir, book) = fresh_book();
        let reject = |id: &str| {
            decide(
                &book,
                profiles,
                &Request {
                    account_id: id.into(),
                    model: Some("openai-codex/gpt-6.3-astra".into()),
                    error: Some(json!({"message":CREDIT_ERROR, "resetsAtMs": NOW + HOUR})),
                    ..Default::default()
                },
                RotationStrategy::Quota,
                NOW,
            )
        };

        let start = std::sync::Barrier::new(4);
        let mut selected = std::thread::scope(|scope| {
            let workers = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        reject("a")
                    })
                })
                .collect::<Vec<_>>();
            workers
                .into_iter()
                .map(|worker| {
                    let result = worker.join().unwrap();
                    assert_eq!(result["action"], "switch", "{result}");
                    result["accountId"].as_str().unwrap().to_owned()
                })
                .collect::<Vec<_>>()
        });
        selected.sort();
        if profiles.len() == 2 {
            assert_eq!(selected, ["b"; 4]);
        } else {
            // Equal headroom and timestamp still take the preceding worker's pick into account.
            assert_eq!(selected, ["b", "b", "c", "c"]);
            assert_eq!(reject("c")["accountId"], "b");
        }
        let stopped = reject("b");
        assert_eq!(stopped, json!({"action":"stop", "resetAtMs":NOW+HOUR}));
        assert_eq!(reject("a")["action"], "stop");
    }
}

#[test]
fn rotation_crosses_runtimes_only_on_the_same_model_and_endpoint() {
    use super::rotation::{Request, decide};
    use crate::accounts::{RotationStrategy, curated_models_for, types::ModelsSource};
    let mut cli = account("cli", CODEX, "CLI");
    let mut api = account(
        "api",
        BackendId::DirectApi(DirectApiProvider::OpenAi),
        "API",
    );
    let mut omp = account("omp", BackendId::Omp, "Profile");
    let model = curated_models_for(CODEX).remove(0);
    cli.cached_models = vec![model.clone()];
    api.cached_models = vec![model.clone()];
    omp.cached_models = vec![model.clone(), model.clone()];
    omp.cached_models[0].sub_provider = Some("openrouter".into());
    omp.cached_models[0].id = "different".into();
    omp.cached_models[1].sub_provider = Some("openai-codex".into());
    omp.catalog.models_source = ModelsSource::Live;
    let mut other_model = api.clone();
    other_model.id = "another".into();
    other_model.cached_models[0].id = "another".into();
    let mut endpoint = api.clone();
    endpoint.id = "custom".into();
    endpoint.custom_base_url = Some("https://example.test/v1".into());
    for (source, target, skipped) in [(&cli, &omp, &api), (&omp, &api, &cli), (&api, &cli, &omp)] {
        let (_dir, book) = fresh_book();
        let accounts = [
            source.clone(),
            other_model.clone(),
            endpoint.clone(),
            target.clone(),
            skipped.clone(),
        ];
        let req = Request {
            account_id: source.id.clone(),
            model: Some(if source.backend == BackendId::Omp {
                format!("openai-codex/{}", model.id)
            } else {
                model.id.clone()
            }),
            error: Some(json!({"code":"quota_exhausted"})),
            exclude_account_ids: vec![skipped.id.clone()],
            ..Default::default()
        };
        let answer = decide(&book, &accounts, &req, RotationStrategy::Drain, NOW);
        assert_eq!(answer["accountId"], target.id);
        assert_eq!(answer["modelId"], model.id);
        assert_eq!(
            answer["subProvider"],
            json!((target.backend == BackendId::Omp).then_some("openai-codex"))
        );
    }
}

#[test]
fn gemini_rotates_across_antigravity_omp_and_api_by_availability() {
    use super::rotation::{Request, RotationPhase, decide};
    use crate::accounts::{RotationStrategy, curated_models_for, types::ModelsSource};
    let (_dir, book) = fresh_book();
    let agy = BackendId::ProviderCli(ProviderCliKind::Antigravity);
    let api = BackendId::DirectApi(DirectApiProvider::Google);
    let model = "gemini-4-neon";
    let serving = |id, backend| {
        let mut a = account(id, backend, id);
        let mut row = curated_models_for(agy).remove(0);
        row.id = model.into();
        row.reasoning_efforts = vec!["high".into()];
        a.catalog.models_source = ModelsSource::Live;
        a.cached_models.push(row);
        a
    };
    let mut disabled = serving("disabled", api);
    disabled.enabled = false;
    let mut broken = serving("broken", api);
    broken.status = AccountStatus::NeedsAuth;
    let accounts = [
        serving("agy", agy),
        serving("omp", BackendId::Omp),
        serving("api", api),
        disabled,
        broken,
        serving("expired", api),
    ];
    book.record_failure("expired", "invalid login", true, NOW);
    book.ingest_stock("omp", stock_readings(&[json!({
        "provider":"google","fetchedAt":NOW,"limits":[{"id":"5h","windowId":"5h","usedFraction":0.15,"resetsAt":NOW+HOUR}]
    })]), NOW);
    let pick = |id: &str, phase, error| {
        decide(
            &book,
            &accounts,
            &Request {
                account_id: id.into(),
                model: Some(if id == "omp" {
                    format!("google/{model}")
                } else {
                    model.into()
                }),
                phase: Some(phase),
                error,
                ..Default::default()
            },
            RotationStrategy::Quota,
            NOW,
        )
    };
    let saved = Request {
        account_id: "agy".into(),
        model: Some(format!("{model}-high")),
        ..Default::default()
    };
    assert_eq!(
        decide(&book, &accounts, &saved, RotationStrategy::Quota, NOW)["modelId"],
        model
    );
    for phase in [RotationPhase::Spawn, RotationPhase::TurnStart] {
        let best = pick("agy", phase, None);
        assert_eq!(best["accountId"], "omp");
        assert_eq!(best["subProvider"], "google");
        assert_eq!(best["modelId"], model);
    }
    let reject = |id| {
        pick(
            id,
            RotationPhase::Error,
            Some(json!({"code":"resource_exhausted"})),
        )
    };
    assert_eq!(reject("agy")["accountId"], "omp");
    let next = reject("omp");
    assert_eq!(next["accountId"], "api");
    assert!(next["subProvider"].is_null());
    assert_eq!(next["modelId"], model);
    assert_eq!(reject("api")["action"], "stop");
    assert_eq!(
        pick("agy", RotationPhase::TurnStart, None)["action"],
        "stop"
    );
}

#[test]
fn one_omp_profile_can_rotate_between_providers_of_the_same_model() {
    use super::rotation::{Request, RotationPhase, decide};
    use crate::accounts::{RotationStrategy, curated_models_for, types::ModelsSource};
    let (_dir, book) = fresh_book();
    let mut omp = account("profile", BackendId::Omp, "Profile");
    omp.catalog.models_source = ModelsSource::Live;
    for provider in ["google", "google-ai-ultra"] {
        let mut row = curated_models_for(BackendId::DirectApi(DirectApiProvider::Google)).remove(0);
        row.id = "gemini-4-carbon".into();
        row.sub_provider = Some(provider.into());
        omp.cached_models.push(row);
    }
    let profiles = [omp];
    let pick = |provider: &str, phase, error| {
        decide(
            &book,
            &profiles,
            &Request {
                account_id: "profile".into(),
                model: Some("gemini-4-carbon".into()),
                provider: Some(provider.into()),
                phase: Some(phase),
                error,
                ..Default::default()
            },
            RotationStrategy::Quota,
            NOW,
        )
    };
    let reject = |provider| {
        pick(
            provider,
            RotationPhase::Error,
            Some(json!({"code":"resource_exhausted"})),
        )
    };
    assert_eq!(reject("google")["subProvider"], "google-ai-ultra");
    let best = pick("google", RotationPhase::Spawn, None);
    assert_eq!(best["accountId"], "profile");
    assert_eq!(best["subProvider"], "google-ai-ultra");
    assert_eq!(reject("google-ai-ultra")["action"], "stop");
}

/// Stock omp's own words for a spent account cap (#610): a daily or monthly allowance, a quota that names its reset,
/// usage a plan does not include. Another sign-in serves through each, whatever runtime it is on.
const STOCK_ACCOUNT_CAPS: [&str; 8] = [
    "You've reached your monthly Google AI Ultra allowance in third-party apps; it resets in 3d 4h. Every Gemini model on the plan shares it: use a Gemini API key (GEMINI_API_KEY), or keep working in Antigravity (https://antigravity.google/) on your weekly Google AI Ultra limits. retry-after-ms=273600000",
    "You\u{2019}ve reached your monthly Google AI Ultra allowance in third-party apps.",
    "You've reached today's Gemini usage limit.",
    "Rate limit exceeded for model gemini-4-neon (limit: 1000 requests per day)",
    "Rate limit exceeded for model gemini-4-neon (allowance per month)",
    "You have exhausted your capacity on this model. Your quota will reset after 2h.",
    "usage_not_included",
    "You're out of extra usage. Add more at claude.ai/settings/usage",
];

/// Throttles and refusals no other sign-in resolves stay where they are.
const NOT_ACCOUNT_CAPS: [&str; 6] = [
    "Rate limit exceeded: 60 requests per minute",
    "Rate limit will reset in 30 seconds",
    "Model gemini-4-carbon is not supported for per-user quota requests: your Google AI Ultra plan does not cover this model or a feature the request uses. Switch to another Gemini model or use a Gemini API key (GEMINI_API_KEY).",
    "Google has turned off Gemini access for omp's sign-in right now; signing in again will not help.",
    "All available accounts have exhausted their quota (tokens per day)",
    "The plan page could not be loaded",
];

#[test]
fn stock_account_caps_are_rejections_on_every_runtime() {
    use super::rotation::{account_exhausted, explicit};
    for backend in [
        BackendId::Omp,
        CLAUDE,
        CODEX,
        BackendId::ProviderCli(ProviderCliKind::Antigravity),
        BackendId::DirectApi(DirectApiProvider::Google),
    ] {
        for text in STOCK_ACCOUNT_CAPS {
            assert!(account_exhausted("", text), "{text}");
            assert!(
                explicit(&json!({"message":text}), backend),
                "{backend:?}: {text}"
            );
        }
        for text in NOT_ACCOUNT_CAPS {
            assert!(!account_exhausted("", text), "{text}");
            if backend != BackendId::DirectApi(DirectApiProvider::Google) {
                assert!(
                    !explicit(&json!({"message":text}), backend),
                    "{backend:?}: {text}"
                );
            }
        }
    }
}

/// The owner's layout (#610): an omp profile signed in only to Google AI Ultra, the Antigravity CLI serving the same
/// Gemini and Claude models, and Claude Code.
fn omp_and_cli_accounts() -> [RegisteredAccount; 3] {
    use crate::accounts::{curated_models_for, types::ModelsSource};
    let agy_backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
    let row = |id: &str, sub_provider: Option<&str>| {
        let mut row = curated_models_for(agy_backend).remove(0);
        row.id = id.into();
        row.sub_provider = sub_provider.map(Into::into);
        row
    };
    let mut agy = account("agy", agy_backend, "Antigravity");
    agy.cached_models = vec![row("gemini-4-neon", None), row("claude-opus-5-5", None)];
    let mut cc = account("cc", CLAUDE, "Claude Code");
    cc.cached_models = vec![row("claude-opus-5-5", None)];
    let mut omp = account("omp", BackendId::Omp, "Profile");
    omp.storage = AccountStorageSummary::OmpProfile { isolated: true };
    omp.catalog.omp_providers = Some(["google-ai-ultra".into()].into());
    omp.cached_models = vec![row("gemini-4-neon", Some("google-ai-ultra"))];
    let mut accounts = [agy, cc, omp];
    for account in &mut accounts {
        account.catalog.models_source = ModelsSource::Live;
    }
    accounts
}

fn ultra_report(used: f64) -> Value {
    ultra_report_resetting(used, NOW + 18 * DAY)
}

fn ultra_report_resetting(used: f64, resets_at: u64) -> Value {
    json!({"provider":"google-ai-ultra","fetchedAt":NOW,"limits":[{
        "id":"monthly","label":"Monthly allowance",
        "scope":{"provider":"google-ai-ultra","accountId":"fixture","windowId":"monthly"},
        "window":{"id":"monthly","label":"Monthly","resetsAt":resets_at},
        "amount":{"usedFraction":used,"unit":"percent"},
        "status":if used >= 1.0 { "exhausted" } else { "ok" }
    }],"metadata":{"accountId":"fixture","credentialId":1}})
}

fn antigravity_reading(gemini_five_hour: f64, claude_five_hour: f64) -> Reading {
    let window = |id: &str, kind, used: f64, group: &str| UsageWindow {
        id: id.into(),
        kind,
        label: String::new(),
        used: Some(used),
        resets_at_ms: Some(NOW + 4 * HOUR),
        duration_ms: None,
        status: if used >= 1.0 {
            WindowStatus::Exhausted
        } else {
            WindowStatus::Ok
        },
        group: Some(group.into()),
    };
    Reading {
        provider: "antigravity".into(),
        credential: None,
        plan: None,
        windows: vec![
            window("7d:gemini", WindowKind::Weekly, 0.17, "Gemini"),
            window(
                "5h:gemini",
                WindowKind::FiveHour,
                gemini_five_hour,
                "Gemini",
            ),
            window("7d:3p", WindowKind::Weekly, 0.0, "Claude/GPT"),
            window(
                "5h:3p",
                WindowKind::FiveHour,
                claude_five_hour,
                "Claude/GPT",
            ),
        ],
        fetched_at_ms: NOW,
        source: UsageSource::AntigravityCli,
        credits: None,
        active: false,
    }
}

#[test]
fn limit_rotation_crosses_between_omp_and_provider_clis_both_ways() {
    use super::rotation::{Request, RotationPhase, decide};
    use crate::accounts::RotationStrategy;
    let accounts = omp_and_cli_accounts();
    let book_with = |ultra: f64, gemini: f64, claude: f64| {
        let (dir, book) = fresh_book();
        assert!(book.ingest_profile(&accounts[2], stock_readings(&[ultra_report(ultra)]), NOW));
        book.record_reading("agy", antigravity_reading(gemini, claude), NOW);
        (dir, book)
    };
    let pick = |book: &UsageBook, id: &str, model: &str, error: Option<Value>| {
        let omp = id == "omp";
        decide(
            book,
            &accounts,
            &Request {
                account_id: id.into(),
                provider: omp.then(|| "google-ai-ultra".into()),
                model: Some(if omp {
                    format!("google-ai-ultra/{model}")
                } else {
                    model.into()
                }),
                phase: Some(if error.is_some() {
                    RotationPhase::Error
                } else {
                    RotationPhase::TurnStart
                }),
                error,
                ..Default::default()
            },
            RotationStrategy::Quota,
            NOW,
        )
    };
    let gemini = "gemini-4-neon";

    // omp -> CLI: stock ends the turn on its own wording, never a code.
    for text in STOCK_ACCOUNT_CAPS {
        let (_dir, book) = book_with(0.001, 0.03, 0.0);
        let next = pick(&book, "omp", gemini, Some(json!({"message":text})));
        assert_eq!(next["action"], "switch", "{text}: {next}");
        assert_eq!(next["accountId"], "agy", "{text}");
        assert_eq!(next["modelId"], gemini, "{text}");
        assert!(next["subProvider"].is_null(), "{text}");
        // The spent route stays cooled: its next prompt starts on the CLI too.
        assert_eq!(
            pick(&book, "omp", gemini, None)["accountId"],
            "agy",
            "{text}"
        );
    }

    // CLI -> omp, on the CLI's code and on the same wording.
    for error in [
        json!({"code":"account_quota_exhausted"}),
        json!({"message":STOCK_ACCOUNT_CAPS[5]}),
    ] {
        let (_dir, book) = book_with(0.001, 0.03, 0.0);
        let next = pick(&book, "agy", gemini, Some(error.clone()));
        assert_eq!(next["accountId"], "omp", "{error}: {next}");
        assert_eq!(next["subProvider"], "google-ai-ultra", "{error}");
        assert_eq!(next["modelId"], gemini, "{error}");
    }

    // Before a prompt, a spent window moves the turn across runtimes either way.
    let (_dir, book) = book_with(1.0, 0.03, 0.0);
    let next = pick(&book, "omp", gemini, None);
    assert_eq!(
        (next["accountId"].as_str(), next["modelId"].as_str()),
        (Some("agy"), Some(gemini)),
        "{next}"
    );
    let (_dir, book) = book_with(0.001, 1.0, 0.0);
    let next = pick(&book, "agy", gemini, None);
    assert_eq!(
        (next["accountId"].as_str(), next["subProvider"].as_str()),
        (Some("omp"), Some("google-ai-ultra")),
        "{next}"
    );

    // The same holds between two CLIs serving one Claude model; omp serves no Claude model here.
    let (_dir, book) = book_with(0.001, 0.03, 1.0);
    assert_eq!(
        pick(&book, "agy", "claude-opus-5-5", None)["accountId"],
        "cc"
    );
    let (_dir, book) = book_with(0.001, 0.03, 0.0);
    let next = pick(
        &book,
        "cc",
        "claude-opus-5-5",
        Some(json!({"message":"You've hit your limit · resets 3pm"})),
    );
    assert_eq!(
        (next["accountId"].as_str(), next["modelId"].as_str()),
        (Some("agy"), Some("claude-opus-5-5")),
        "{next}"
    );

    // A throttle or a model the plan lacks keeps the turn where it is.
    for text in NOT_ACCOUNT_CAPS {
        let (_dir, book) = book_with(0.001, 0.03, 0.0);
        assert_eq!(
            pick(&book, "omp", gemini, Some(json!({"message":text})))["action"],
            "stay",
            "{text}"
        );
    }
}

/// The owner's report (#780): Antigravity has 4% of its Gemini week left (reset in 3d16h) while its Gemini 5h window
/// is almost untouched, and its Claude/GPT week is spent.
fn spent_week_reading(five_hour_resets_in: u64) -> Reading {
    let week = NOW + 3 * DAY + 16 * HOUR;
    let window = |id: &str, kind, used: f64, resets_at_ms: u64, group: &str| UsageWindow {
        id: id.into(),
        kind,
        label: String::new(),
        used: Some(used),
        resets_at_ms: Some(resets_at_ms),
        duration_ms: None,
        status: if used >= 1.0 {
            WindowStatus::Exhausted
        } else {
            WindowStatus::Ok
        },
        group: Some(group.into()),
    };
    Reading {
        provider: "antigravity".into(),
        credential: None,
        plan: None,
        windows: vec![
            window("7d:gemini", WindowKind::Weekly, 0.96, week, "Gemini"),
            window(
                "5h:gemini",
                WindowKind::FiveHour,
                0.06,
                NOW + five_hour_resets_in,
                "Gemini",
            ),
            window("7d:3p", WindowKind::Weekly, 1.0, week, "Claude/GPT"),
            window("5h:3p", WindowKind::FiveHour, 0.0, NOW + HOUR, "Claude/GPT"),
        ],
        fetched_at_ms: NOW,
        source: UsageSource::AntigravityCli,
        credits: None,
        active: false,
    }
}

#[test]
fn a_nearly_spent_week_moves_the_next_turn_to_a_roomy_month() {
    use super::rotation::{Request, RotationPhase, decide, quota_rank};
    use crate::accounts::RotationStrategy;
    let accounts = omp_and_cli_accounts();
    let gemini = "gemini-4-neon";
    let ask = |book: &UsageBook, id: &str, model: &str, strategy, phase| {
        let omp = id == "omp";
        decide(
            book,
            &accounts,
            &Request {
                account_id: id.into(),
                provider: omp.then(|| "google-ai-ultra".into()),
                model: Some(if omp {
                    format!("google-ai-ultra/{model}")
                } else {
                    model.into()
                }),
                phase: Some(phase),
                ..Default::default()
            },
            strategy,
            NOW,
        )
    };
    for five_hour_resets_in in [HOUR, 2 * HOUR, 5 * HOUR] {
        let (_dir, book) = fresh_book();
        let month = ultra_report_resetting(0.67, NOW + 14 * DAY + 19 * HOUR);
        assert!(book.ingest_profile(&accounts[2], stock_readings(&[month]), NOW));
        book.record_reading("agy", spent_week_reading(five_hour_resets_in), NOW);

        // The 5h window's untouched 94% cannot be spent past the week's 4%: the score is the week's, not the 5h's.
        let entries = book
            .account_overview(&accounts, Default::default(), NOW, None)
            .entries;
        let rank = |id: &str| {
            let entry = entries.iter().find(|e| e.account_id == id).unwrap();
            quota_rank(entry, Some(gemini), NOW)
        };
        let (agy, ultra) = (rank("agy"), rank("omp"));
        let week_left = 0.04 * 168.0 / 88.0;
        let five_hour_cap = 0.04 * 5.0 * HOUR as f64 / five_hour_resets_in as f64;
        assert!(
            (agy.score - (0.7 * week_left + 0.3 * five_hour_cap)).abs() < 1e-9,
            "{five_hour_resets_in}: {}",
            agy.score
        );
        assert!(
            (ultra.score - 0.33 * 720.0 / 355.0).abs() < 1e-9,
            "{}",
            ultra.score
        );
        assert!(
            ultra.score >= 2.0 * agy.score,
            "{} vs {}",
            ultra.score,
            agy.score
        );
        // 96% of a week is hot like 96% of a 5h window; the Claude/GPT pool's spent week is not Gemini's.
        assert_eq!((agy.band, ultra.band), (1, 0));
        assert!((agy.headroom - 0.04).abs() < 1e-9);

        let next = ask(
            &book,
            "agy",
            gemini,
            RotationStrategy::Quota,
            RotationPhase::TurnStart,
        );
        assert_eq!(
            (
                next["action"].as_str(),
                next["accountId"].as_str(),
                next["subProvider"].as_str(),
                next["modelId"].as_str()
            ),
            (
                Some("switch"),
                Some("omp"),
                Some("google-ai-ultra"),
                Some(gemini)
            ),
            "{five_hour_resets_in}: {next}"
        );
        // Once there, the next turn stays: the hot week never pulls it back.
        assert_eq!(
            ask(
                &book,
                "omp",
                gemini,
                RotationStrategy::Quota,
                RotationPhase::TurnStart
            )["action"],
            "stay"
        );
        // A fresh session starts on the month too.
        assert_eq!(
            ask(
                &book,
                "agy",
                gemini,
                RotationStrategy::Quota,
                RotationPhase::Spawn
            )["accountId"],
            "omp"
        );
        // Drain keeps the account until it is spent: 96% is not 100%, and the spent Claude/GPT week is another pool.
        for phase in [RotationPhase::Spawn, RotationPhase::TurnStart] {
            assert_eq!(
                ask(&book, "agy", gemini, RotationStrategy::Drain, phase)["action"],
                "stay",
                "{phase:?}"
            );
        }
        // A Claude model on the same login is spent and moves to Claude Code.
        assert_eq!(
            ask(
                &book,
                "agy",
                "claude-opus-5-5",
                RotationStrategy::Drain,
                RotationPhase::TurnStart
            )["accountId"],
            "cc"
        );
    }
}

/// A Claude Code reading with a full 5h window ahead and a week resetting at `week_resets_at`.
fn five_hour_and_week(used_5h: f64, used_week: f64, week_resets_at: u64) -> Reading {
    let window = |id: &str, kind, used: f64, resets_at_ms: u64, duration_ms: u64| UsageWindow {
        id: id.into(),
        kind,
        label: String::new(),
        used: Some(used),
        resets_at_ms: Some(resets_at_ms),
        duration_ms: Some(duration_ms),
        status: WindowStatus::Ok,
        group: None,
    };
    Reading {
        provider: "claude_code".into(),
        credential: None,
        plan: None,
        windows: vec![
            window(
                "5h",
                WindowKind::FiveHour,
                used_5h,
                NOW + 5 * HOUR,
                5 * HOUR,
            ),
            window("7d", WindowKind::Weekly, used_week, week_resets_at, 7 * DAY),
        ],
        fetched_at_ms: NOW,
        source: UsageSource::ClaudeOauth,
        credits: None,
        active: false,
    }
}

#[test]
fn long_windows_turn_hot_at_85_percent_and_hot_peers_compare_by_what_their_week_allows() {
    use super::rotation::{Request, RotationPhase, decide, quota_rank};
    use crate::accounts::RotationStrategy;
    let accounts = [account("a", CLAUDE, "A"), account("b", CLAUDE, "B")];
    let ask = |book: &UsageBook, id: &str, strategy, phase| {
        decide(
            book,
            &accounts,
            &Request {
                account_id: id.into(),
                phase: Some(phase),
                ..Default::default()
            },
            strategy,
            NOW,
        )
    };
    let turn = |book: &UsageBook, id: &str| {
        ask(book, id, RotationStrategy::Quota, RotationPhase::TurnStart)
    };
    let week = NOW + 3 * DAY;

    // The boundary: a week at 85% is hot, one at 84% is not, though their drain scores are within 7% of each other.
    let (_dir, book) = fresh_book();
    book.record_reading("a", five_hour_and_week(0.10, 0.85, week), NOW);
    book.record_reading("b", five_hour_and_week(0.10, 0.84, week), NOW);
    assert_eq!(turn(&book, "a")["accountId"], "b");
    assert_eq!(turn(&book, "b")["action"], "stay");
    assert_eq!(
        ask(&book, "b", RotationStrategy::Quota, RotationPhase::Spawn)["action"],
        "stay"
    );

    // Both weeks hot: the one with more of its week left wins, and its untouched 5h window does not hide that.
    // `a` 4% of the week and 94% of the 5h; `b` 10% of the week and 50% of the 5h.
    let week = NOW + 3 * DAY + 16 * HOUR;
    let (_dir, book) = fresh_book();
    book.record_reading("a", five_hour_and_week(0.06, 0.96, week), NOW);
    book.record_reading("b", five_hour_and_week(0.50, 0.90, week), NOW);
    assert_eq!(turn(&book, "a")["accountId"], "b");
    assert_eq!(
        ask(&book, "a", RotationStrategy::Quota, RotationPhase::Spawn)["accountId"],
        "b"
    );
    // No way back while `a` has less: no ping-pong between the two hot weeks.
    assert_eq!(turn(&book, "b")["action"], "stay");
    // Drain stays on `a` at 96%, at spawn and at turn start.
    for phase in [RotationPhase::Spawn, RotationPhase::TurnStart] {
        assert_eq!(
            ask(&book, "a", RotationStrategy::Drain, phase)["action"],
            "stay",
            "{phase:?}"
        );
    }

    // Near-equal hot weeks (90% and 91%) never swap a session.
    let (_dir, book) = fresh_book();
    book.record_reading("a", five_hour_and_week(0.20, 0.91, week), NOW);
    book.record_reading("b", five_hour_and_week(0.20, 0.90, week), NOW);
    assert_eq!(turn(&book, "a")["action"], "stay");
    assert_eq!(turn(&book, "b")["action"], "stay");

    // A week that resets before the 5h window does not cap it: its room comes back first.
    let (_dir, book) = fresh_book();
    book.record_reading("a", five_hour_and_week(0.06, 0.50, NOW + HOUR), NOW);
    let entries = book
        .account_overview(&accounts, Default::default(), NOW, None)
        .entries;
    let rank = quota_rank(
        entries.iter().find(|e| e.account_id == "a").unwrap(),
        None,
        NOW,
    );
    assert!(
        (rank.score - (0.7 * 0.5 * 168.0 + 0.3 * 0.94)).abs() < 1e-9,
        "{}",
        rank.score
    );
}

#[test]
fn quota_rotation_ranks_by_headroom_imminent_reset_drain_and_hot_demotion() {
    use super::rotation::{Request, RotationPhase, decide};
    use crate::accounts::RotationStrategy;
    let (_dir, book) = fresh_book();
    let accounts = [
        account("a", CLAUDE, "A"),
        account("b", CLAUDE, "B"),
        account("c", CLAUDE, "C"),
    ];
    let put = |id: &str, used_5h: f64, reset_5h: u64, used_7d: f64, reset_7d: u64| {
        book.record_reading(
            id,
            Reading {
                provider: "claude_code".into(),
                credential: None,
                plan: None,
                windows: vec![
                    UsageWindow {
                        id: "5h".into(),
                        kind: WindowKind::FiveHour,
                        label: String::new(),
                        used: Some(used_5h),
                        resets_at_ms: Some(reset_5h),
                        duration_ms: Some(5 * HOUR),
                        status: WindowStatus::Ok,
                        group: None,
                    },
                    UsageWindow {
                        id: "7d".into(),
                        kind: WindowKind::Weekly,
                        label: String::new(),
                        used: Some(used_7d),
                        resets_at_ms: Some(reset_7d),
                        duration_ms: Some(7 * DAY),
                        status: WindowStatus::Ok,
                        group: None,
                    },
                ],
                fetched_at_ms: NOW,
                source: UsageSource::ClaudeOauth,
                credits: None,
                active: false,
            },
            NOW,
        );
    };

    // Scenario 1: Same reset windows -> picks account with largest remaining headroom (`b`: 80% left vs `a`: 30% left).
    put("a", 0.70, NOW + 4 * HOUR, 0.70, NOW + 5 * DAY);
    put("b", 0.20, NOW + 4 * HOUR, 0.20, NOW + 5 * DAY);
    put("c", 0.50, NOW + 4 * HOUR, 0.50, NOW + 5 * DAY);
    let spawn_req = Request {
        account_id: "a".into(),
        phase: Some(RotationPhase::Spawn),
        ..Default::default()
    };
    assert_eq!(
        decide(&book, &accounts, &spawn_req, RotationStrategy::Quota, NOW)["accountId"],
        "b"
    );
    // Proactive spread at turn start before 100% exhaustion (0.8 / 0.3 = 2.67 >= 2.0 margin).
    let turn_req = Request {
        account_id: "a".into(),
        phase: Some(RotationPhase::TurnStart),
        ..Default::default()
    };
    assert_eq!(
        decide(&book, &accounts, &turn_req, RotationStrategy::Quota, NOW)["accountId"],
        "b"
    );

    // Scenario 2: Imminent reset with remaining quota (`c`: 50% left resetting in 3h) beats `b` (90% left resetting in 6d).
    put("a", 0.30, NOW + 4 * HOUR, 0.30, NOW + 6 * DAY);
    put("b", 0.10, NOW + 4 * HOUR, 0.10, NOW + 6 * DAY);
    put("c", 0.30, NOW + 4 * HOUR, 0.50, NOW + 3 * HOUR);
    assert_eq!(
        decide(&book, &accounts, &spawn_req, RotationStrategy::Quota, NOW)["accountId"],
        "c"
    );

    // Hot demotion: when `c`'s 5h window hits >= 85%, it is demoted behind cooler sibling `b`.
    put("c", 0.88, NOW + 4 * HOUR, 0.50, NOW + 3 * HOUR);
    assert_eq!(
        decide(&book, &accounts, &spawn_req, RotationStrategy::Quota, NOW)["accountId"],
        "b"
    );
    // Proactive hot->cool switch at turn start even before hitting 100%.
    let hot_turn = Request {
        account_id: "c".into(),
        phase: Some(RotationPhase::TurnStart),
        ..Default::default()
    };
    assert_eq!(
        decide(&book, &accounts, &hot_turn, RotationStrategy::Quota, NOW)["accountId"],
        "b"
    );
}

#[test]
fn drain_rotation_stays_until_exhausted_then_switches_by_quota_rank() {
    use super::rotation::{Request, RotationPhase, decide};
    use crate::accounts::RotationStrategy;
    let (_dir, book) = fresh_book();
    let accounts = [
        account("a", CODEX, "A"),
        account("b", CODEX, "B"),
        account("c", CODEX, "C"),
    ];
    // `a` is hot (90% used), `b` resets soon with 70% headroom, `c` resets much later with 80% headroom.
    book.record_reading(
        "a",
        codex_reading(
            &json!({"primary":{"usedPercent":90,"windowDurationMins":300,"resetsAt":NOW+4*HOUR}}),
            NOW,
        )
        .unwrap(),
        NOW,
    );
    book.record_reading(
        "b",
        codex_reading(
            &json!({"primary":{"usedPercent":30,"windowDurationMins":300,"resetsAt":NOW+HOUR}}),
            NOW,
        )
        .unwrap(),
        NOW,
    );
    book.record_reading(
        "c",
        codex_reading(
            &json!({"primary":{"usedPercent":20,"windowDurationMins":300,"resetsAt":NOW+5*HOUR}}),
            NOW,
        )
        .unwrap(),
        NOW,
    );
    // In Drain mode, both Spawn and TurnStart stay on `a` while it still has headroom (not exhausted/cooled down).
    for phase in [RotationPhase::Spawn, RotationPhase::TurnStart] {
        assert_eq!(
            decide(
                &book,
                &accounts,
                &Request {
                    account_id: "a".into(),
                    phase: Some(phase),
                    ..Default::default()
                },
                RotationStrategy::Drain,
                NOW,
            )["action"],
            "stay"
        );
    }

    // Once `a` is cooled down / exhausted, Drain switches to `b` (imminent reset / highest drain score).
    book.cool_down("a", "codex", NOW + HOUR);
    assert_eq!(
        decide(
            &book,
            &accounts,
            &Request {
                account_id: "a".into(),
                phase: Some(RotationPhase::Spawn),
                ..Default::default()
            },
            RotationStrategy::Drain,
            NOW,
        )["accountId"],
        "b"
    );

    // If `b` is also cooled down, Drain switches to `c`.
    book.cool_down("b", "codex", NOW + HOUR);
    assert_eq!(
        decide(
            &book,
            &accounts,
            &Request {
                account_id: "a".into(),
                phase: Some(RotationPhase::TurnStart),
                ..Default::default()
            },
            RotationStrategy::Drain,
            NOW,
        )["accountId"],
        "c"
    );
}

#[test]
fn nodata_candidates_and_antigravity_pools_and_direct_api_429_rotation() {
    use super::rotation::{Request, RotationPhase, decide};
    use crate::accounts::RotationStrategy;
    use crate::agent::types::{DirectApiProvider, ProviderCliKind};

    // 1. Measured available -> NoData -> exhausted ordering.
    let (_dir, book) = fresh_book();
    let accounts = [
        account("a", CLAUDE, "A"),
        account("b_nodata", CLAUDE, "B"),
        account("c_measured", CLAUDE, "C"),
    ];
    book.record_reading(
        "a",
        Reading {
            provider: "claude_code".into(),
            credential: None,
            plan: None,
            windows: vec![UsageWindow {
                id: "5h".into(),
                kind: WindowKind::FiveHour,
                label: String::new(),
                used: Some(1.0),
                resets_at_ms: Some(NOW + HOUR),
                duration_ms: Some(5 * HOUR),
                status: WindowStatus::Exhausted,
                group: None,
            }],
            fetched_at_ms: NOW,
            source: UsageSource::ClaudeOauth,
            credits: None,
            active: false,
        },
        NOW,
    );
    book.record_reading(
        "c_measured",
        Reading {
            provider: "claude_code".into(),
            credential: None,
            plan: None,
            windows: vec![UsageWindow {
                id: "5h".into(),
                kind: WindowKind::FiveHour,
                label: String::new(),
                used: Some(0.5),
                resets_at_ms: Some(NOW + 4 * HOUR),
                duration_ms: Some(5 * HOUR),
                status: WindowStatus::Ok,
                group: None,
            }],
            fetched_at_ms: NOW,
            source: UsageSource::ClaudeOauth,
            credits: None,
            active: false,
        },
        NOW,
    );
    let req = Request {
        account_id: "a".into(),
        ..Default::default()
    };
    // Measured available (`c_measured`) wins over `b_nodata`.
    assert_eq!(
        decide(&book, &accounts, &req, RotationStrategy::Quota, NOW)["accountId"],
        "c_measured"
    );
    // When `c_measured` is excluded or cooled down, `b_nodata` is chosen instead of stopping!
    let req_excl = Request {
        account_id: "a".into(),
        exclude_account_ids: vec!["c_measured".into()],
        ..Default::default()
    };
    assert_eq!(
        decide(&book, &accounts, &req_excl, RotationStrategy::Quota, NOW)["accountId"],
        "b_nodata"
    );

    // 2. Antigravity Gemini vs Claude/GPT pool separation (windows + pool-scoped cooldown).
    let agy = BackendId::ProviderCli(ProviderCliKind::Antigravity);
    let agy_accounts = [account("ag1", agy, "AG1"), account("ag2", agy, "AG2")];
    book.record_reading(
        "ag1",
        Reading {
            provider: "antigravity".into(),
            credential: None,
            plan: None,
            windows: vec![
                UsageWindow {
                    id: "5h:gemini".into(),
                    kind: WindowKind::FiveHour,
                    label: String::new(),
                    used: Some(1.0),
                    resets_at_ms: Some(NOW + HOUR),
                    duration_ms: Some(5 * HOUR),
                    status: WindowStatus::Exhausted,
                    group: Some("Gemini".into()),
                },
                UsageWindow {
                    id: "5h:3p".into(),
                    kind: WindowKind::FiveHour,
                    label: String::new(),
                    used: Some(0.1),
                    resets_at_ms: Some(NOW + 4 * HOUR),
                    duration_ms: Some(5 * HOUR),
                    status: WindowStatus::Ok,
                    group: Some("Claude/GPT".into()),
                },
            ],
            fetched_at_ms: NOW,
            source: UsageSource::AntigravityCli,
            credits: None,
            active: false,
        },
        NOW,
    );
    // Gemini model on ag1 is exhausted -> switches to ag2 (NoData).
    let gemini_req = Request {
        account_id: "ag1".into(),
        model: Some("gemini-4-neon".into()),
        phase: Some(RotationPhase::TurnStart),
        ..Default::default()
    };
    assert_eq!(
        decide(
            &book,
            &agy_accounts,
            &gemini_req,
            RotationStrategy::Quota,
            NOW
        )["accountId"],
        "ag2"
    );
    // Claude model on ag1 uses Claude/GPT pool (10% used) -> NOT blocked, stays on ag1!
    let claude_req = Request {
        account_id: "ag1".into(),
        model: Some("claude-sonnet-4-6".into()),
        phase: Some(RotationPhase::TurnStart),
        ..Default::default()
    };
    assert_eq!(
        decide(
            &book,
            &agy_accounts,
            &claude_req,
            RotationStrategy::Quota,
            NOW
        )["action"],
        "stay"
    );
    // RESOURCE_EXHAUSTED error on ag1 Gemini cools down only Gemini pool, not Claude/GPT pool.
    let agy_err = Request {
        account_id: "ag1".into(),
        model: Some("gemini-4-neon".into()),
        error: Some(
            json!({"code":"account_quota_exhausted","message":"RESOURCE_EXHAUSTED: Quota exceeded"}),
        ),
        ..Default::default()
    };
    assert_eq!(
        decide(&book, &agy_accounts, &agy_err, RotationStrategy::Quota, NOW)["accountId"],
        "ag2"
    );
    assert_eq!(
        decide(
            &book,
            &agy_accounts,
            &claude_req,
            RotationStrategy::Quota,
            NOW
        )["action"],
        "stay"
    );

    // 3. Direct API (UsageState::Unsupported) rotates on HTTP 429 / quota error with cooldown.
    let direct = BackendId::DirectApi(DirectApiProvider::Anthropic);
    let direct_accounts = [
        account("api1", direct, "API 1"),
        account("api2", direct, "API 2"),
    ];
    let api_err = Request {
        account_id: "api1".into(),
        error: Some(json!({"code":"rate_limit_error","message":"HTTP 429 retry-after-ms=60000"})),
        ..Default::default()
    };
    assert_eq!(
        decide(
            &book,
            &direct_accounts,
            &api_err,
            RotationStrategy::Quota,
            NOW
        )["accountId"],
        "api2"
    );
    // Once api2 also hits 429 while api1 is still in cooldown -> stops with resetAtMs.
    let api2_err = Request {
        account_id: "api2".into(),
        error: Some(json!({"code":"rate_limit_error","message":"HTTP 429 retry-after-ms=30000"})),
        exclude_account_ids: vec!["api1".into()],
        ..Default::default()
    };
    let stopped = decide(
        &book,
        &direct_accounts,
        &api2_err,
        RotationStrategy::Quota,
        NOW,
    );
    assert_eq!(stopped["action"], "stop");
    assert_eq!(stopped["resetAtMs"], NOW + 30_000);
}

/// `usage.reports`: on a computer whose tabs run Claude Code, Codex or Antigravity and no omp, `get_usage` answers the
/// book's real figures (never an empty `reports: []` while the ledger holds readings), shaped as stock's reports.
#[test]
fn the_ledger_reads_back_as_get_usage_reports() {
    let (_dir, book) = fresh_book();
    let omp = account("acc_omp", BackendId::Omp, "omp");
    let claude = account("acc_claude", CLAUDE, "Work Claude");
    book.ingest_stock(
        "acc_omp",
        stock_readings(&[claude_report("a@example.com", 0.51, 0.74, Some(0.2))]),
        NOW,
    );
    let answer = ledger_reports(&book.overview(&[omp, claude], UsageSort::default(), NOW));
    assert_eq!(answer["source"], "ledger");
    let reports = answer["reports"].as_array().unwrap();
    assert_eq!(
        reports.len(),
        1,
        "an account with no figures yet is no report: {answer}"
    );
    let report = &reports[0];
    assert_eq!(report["provider"], "anthropic");
    assert_eq!(report["account"], "a@example.com");
    assert_eq!(report["accountId"], "acc_omp");
    assert_eq!(report["plan"], "Max 20x");
    let limits = report["limits"].as_array().unwrap();
    let ids: Vec<&str> = limits
        .iter()
        .map(|l| l["windowId"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["5h", "7d", "7d:fable"]);
    assert_eq!(limits[1]["usedFraction"], 0.51);
    assert_eq!(limits[1]["resetsAt"], NOW + 142 * HOUR);
}

/// Last-Known-Good (Stale-While-Revalidate): once an account has valid measured windows, transient
/// refresh errors (429, 5xx, timeout, unreachable, Keychain busy) keep `UsageState::Ok` and the
/// persisted figures intact instead of flashing "Refresh failed"; permanent setup errors and
/// confirmed `auth` expiry still surface, and recovery clears them cleanly.
#[test]
fn last_known_good_preserved_across_transient_failures_and_clears_on_recovery() {
    let (dir, book) = fresh_book();
    let claude = account("acc_claude", CLAUDE, "Claude");
    let reading = Reading {
        provider: "claude_code".to_owned(),
        credential: None,
        plan: None,
        windows: vec![UsageWindow {
            id: "7d".to_owned(),
            kind: WindowKind::Weekly,
            label: String::new(),
            used: Some(0.42),
            resets_at_ms: Some(NOW + 24 * HOUR),
            duration_ms: Some(7 * 24 * HOUR),
            status: WindowStatus::Ok,
            group: None,
        }],
        fetched_at_ms: NOW,
        source: UsageSource::ClaudeOauth,
        credits: None,
        active: false,
    };
    book.record_reading("acc_claude", reading, NOW);

    for transient in [
        "rate_limited",
        "http:503",
        "timeout",
        "unreachable",
        "credential",
        "renews_on_run",
        "server",
    ] {
        book.record_failure("acc_claude", transient, false, NOW + 1_000);
        let overview = book.overview(
            std::slice::from_ref(&claude),
            UsageSort::default(),
            NOW + 1_000,
        );
        let entry = &overview.entries[0];
        assert_eq!(
            entry.state,
            UsageState::Ok,
            "transient `{transient}` must preserve LKG UsageState::Ok"
        );
        assert_eq!(entry.windows[0].used, Some(0.42));
    }

    // Reopening the persisted book from disk preserves the LKG snapshot and Ok state too.
    let reopened = book_for_dir(dir.path());
    let overview = reopened.overview(
        std::slice::from_ref(&claude),
        UsageSort::default(),
        NOW + 2_000,
    );
    assert_eq!(overview.entries[0].state, UsageState::Ok);
    assert_eq!(overview.entries[0].windows[0].used, Some(0.42));

    // Permanent non-auth setup failure still surfaces RefreshFailed.
    book.record_failure("acc_claude", "agy_update:1.5.22", false, NOW + 3_000);
    let perm = book.overview(
        std::slice::from_ref(&claude),
        UsageSort::default(),
        NOW + 3_000,
    );
    assert_eq!(
        perm.entries[0].state,
        UsageState::RefreshFailed {
            message: "agy_update:1.5.22".to_owned()
        }
    );

    // Confirmed auth expiry surfaces AuthExpired, then clears immediately on recovery.
    book.record_failure("acc_claude", "signed_out", true, NOW + 4_000);
    let expired = book.overview(
        std::slice::from_ref(&claude),
        UsageSort::default(),
        NOW + 4_000,
    );
    assert_eq!(expired.entries[0].state, UsageState::AuthExpired);
    assert!(book.clear_auth_failure("acc_claude"));
    let healed = book.overview(&[claude], UsageSort::default(), NOW + 5_000);
    assert_eq!(healed.entries[0].state, UsageState::Ok);
}

#[test]
fn codex_workspace_credits_block_the_next_spawn_in_both_modes() {
    use super::rotation::{Request, RotationPhase, decide};
    use crate::accounts::RotationStrategy;
    let accounts = [account("a", CODEX, "Team"), account("b", CODEX, "Pro")];
    for mode in [RotationStrategy::Quota, RotationStrategy::Drain] {
        let (_dir, book) = fresh_book();
        let choose = |id: &str, phase| {
            decide(
                &book,
                &accounts,
                &Request {
                    account_id: id.into(),
                    model: Some("gpt-6.3-astra".into()),
                    phase: Some(phase),
                    error: (phase == RotationPhase::Error)
                        .then(|| json!({"message":"Your workspace is out of credits"})),
                    ..Default::default()
                },
                mode,
                NOW,
            )
        };
        if mode == RotationStrategy::Drain {
            book.record_failure("b", "usage probe offline", false, NOW);
        }
        assert_eq!(choose("a", RotationPhase::Error)["accountId"], "b");
        for phase in [RotationPhase::Spawn, RotationPhase::TurnStart] {
            assert_eq!(choose("a", phase)["accountId"], "b");
        }
        assert_eq!(choose("b", RotationPhase::Error)["action"], "stop");
    }
}

/// The providers of one omp profile spend limits of their own: a turn that tried one still goes to the next, and never
/// back to a tried one, also once its cooldown ended.
#[test]
fn a_tried_provider_leaves_the_rest_of_its_omp_profile_open() {
    use super::rotation::{Request, RotationPhase, TriedRoute, decide};
    use crate::accounts::{RotationStrategy, curated_models_for, types::ModelsSource};
    let (_dir, book) = fresh_book();
    let mut omp = account("profile", BackendId::Omp, "Profile");
    omp.catalog.models_source = ModelsSource::Live;
    for provider in ["anthropic", "anthropic-key-2"] {
        let mut row =
            curated_models_for(BackendId::DirectApi(DirectApiProvider::Anthropic)).remove(0);
        row.id = "claude-fixture".into();
        row.sub_provider = Some(provider.into());
        omp.cached_models.push(row);
    }
    let accounts = [omp];
    let route = |provider: Option<&str>| TriedRoute {
        account_id: "profile".into(),
        provider: provider.map(str::to_owned),
        model: None,
    };
    let next = |tried: Vec<TriedRoute>| {
        decide(
            &book,
            &accounts,
            &Request {
                account_id: "profile".into(),
                model: Some("claude-fixture".into()),
                provider: Some("anthropic".into()),
                phase: Some(RotationPhase::Error),
                exclude_routes: tried,
                ..Default::default()
            },
            RotationStrategy::Quota,
            NOW,
        )
    };
    let first = next(vec![route(Some("anthropic"))]);
    assert_eq!(first["action"], "switch");
    assert_eq!(first["accountId"], "profile");
    assert_eq!(first["modelId"], "claude-fixture");
    assert_eq!(first["subProvider"], "anthropic-key-2");
    let both = vec![route(Some("anthropic")), route(Some("anthropic-key-2"))];
    assert_eq!(next(both)["action"], "stop");
    // A route whose provider is not known counts for the whole profile.
    assert_eq!(next(vec![route(None)])["action"], "stop");
}
