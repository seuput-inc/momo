//! The core's own usage reads: each provider's answer as windows (fixtures shaped as the providers answer, no network,
//! no CLI), and the host-level refresh over a registry with no OMP account and no tab.

use std::path::Path;

use serde_json::{Value, json};

use super::{
    Hold, Outcome, RefreshOptions, Target, antigravity, claude, codex, due, mark, proxy_for,
    refresh_with, targets,
};
use crate::accounts::AccountRegistry;
use crate::agent::types::{BackendId, ProviderCliKind};
use crate::usage::book::book_for_dir;
use crate::usage::model::{PlanTier, UsageSource, UsageState, WindowKind, WindowStatus};
use crate::usage::{SortKey, UsageSort};

const HOUR: u64 = 60 * 60 * 1000;

/// `agy -p /usage --output-format json` as agy 1.5.23 answers it (figures made up), with a log line before it.
fn agy_stdout() -> String {
    let envelope = json!({
        "status": "SUCCESS",
        "conversation_id": "",
        "num_turns": 0,
        "response": "",
        "command": {"name": "usage", "data": {"groups": [
            {"name": "Gemini Models", "buckets": [
                {"id": "gemini-weekly", "name": "Weekly Limit Remaining", "window": "weekly",
                 "remaining_fraction": 0.8, "reset_time": "2026-12-08T06:30:13Z"},
                {"id": "gemini-5h", "name": "Five Hour Limit Remaining", "window": "5h",
                 "remaining_fraction": 0.99, "reset_time": "2026-12-03T13:30:13Z"}
            ]},
            {"name": "Claude and GPT models", "buckets": [
                {"id": "3p-weekly", "name": "Weekly Limit Remaining", "window": "weekly",
                 "remaining_fraction": 0.5, "reset_time": "2026-12-05T14:25:27Z"},
                {"id": "3p-5h", "name": "Five Hour Limit Remaining", "window": "5h",
                 "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z"},
                {"id": "3p-daily", "name": "Daily", "window": "daily",
                 "remaining_fraction": 0.1, "disabled": true}
            ]}
        ]}}
    });
    format!("checking for updates…\n{envelope}\n")
}

#[test]
fn antigravity_reads_all_four_pool_windows_in_agy_order() {
    let windows = antigravity::parse_stdout(&agy_stdout()).expect("a /usage answer");
    let ids: Vec<&str> = windows.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(ids, ["7d:gemini", "5h:gemini", "7d:3p", "5h:3p"]);
    let groups: Vec<&str> = windows.iter().filter_map(|w| w.group.as_deref()).collect();
    assert_eq!(groups, ["Gemini", "Gemini", "Claude/GPT", "Claude/GPT"]);
    let used: Vec<f64> = windows
        .iter()
        .map(|w| (w.used.unwrap() * 100.0).round())
        .collect();
    assert_eq!(used, [20.0, 1.0, 50.0, 0.0]);
    assert_eq!(windows[0].kind, WindowKind::Weekly);
    assert_eq!(windows[1].kind, WindowKind::FiveHour);
    assert_eq!(windows[1].duration_ms, Some(5 * HOUR));
    // agy's epoch for "nothing to reset" is no reset.
    assert_eq!(windows[3].resets_at_ms, None);
    assert_eq!(
        windows[2].resets_at_ms,
        Some(crate::clock::parse_iso("2026-12-05T14:25:27Z").unwrap() as u64)
    );
    let reading = antigravity::reading(windows, 7);
    assert_eq!(reading.source, UsageSource::AntigravityCli);
    assert_eq!(reading.provider, "antigravity");
}

#[test]
fn antigravity_pool_names_shorten_like_orca() {
    assert_eq!(antigravity::short_group("Gemini Models"), "Gemini");
    assert_eq!(
        antigravity::short_group("Claude and GPT models"),
        "Claude/GPT"
    );
    assert_eq!(antigravity::short_group("Claude/GPT models"), "Claude/GPT");
    assert_eq!(antigravity::short_group("Other"), "Other");
}

#[test]
fn antigravity_failures_name_their_cause() {
    for reason in [".gemini must be an absolute path", "failed to get cs path"] {
        assert_eq!(
            antigravity::classify_failure("You are not logged into Antigravity", reason),
            Outcome::failed("credential"),
        );
    }
    assert_eq!(antigravity::parse_stdout("no json here"), None);
    let error = r#"{"status":"ERROR","error":"boom"}"#;
    assert_eq!(antigravity::parse_stdout(error), None);
    // A model turn instead of the command: an agy that does not know `/usage`.
    assert!(antigravity::ran_model_turn(
        r#"{"status":"SUCCESS","num_turns":1,"conversation_id":"c1","response":"hi"}"#
    ));
    assert!(!antigravity::ran_model_turn(&agy_stdout()));
    match antigravity::classify_failure(
        "",
        r#"AGY_ERROR: {"status":"UNAUTHENTICATED","error_code":401}"#,
    ) {
        Outcome::Failed { auth, .. } => assert!(auth),
        other => panic!("{other:?}"),
    }
    match antigravity::classify_failure(
        "",
        "Authentication required. Please visit the URL https://example.invalid",
    ) {
        Outcome::Failed { auth, hold, .. } => {
            assert!(auth);
            assert_eq!(hold, Hold::UntilAsked);
        }
        other => panic!("{other:?}"),
    }
    match antigravity::classify_failure(r#"AGY_ERROR: {"status":"RESOURCE_EXHAUSTED"}"#, "") {
        Outcome::Failed { auth, hold, .. } => {
            assert!(!auth);
            assert!(matches!(hold, Hold::RateLimited(_)));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        antigravity::classify_failure("", "something else"),
        Outcome::Failed { auth: false, .. }
    ));
}

fn claude_credentials(subscription: &str, tier: &str) -> String {
    json!({"claudeAiOauth": {
        "accessToken": "tok-SECRET-123",
        "refreshToken": "ref-SECRET-456",
        "expiresAt": 4_000_000_000_000u64,
        "subscriptionType": subscription,
        "rateLimitTier": tier,
    }})
    .to_string()
}

#[test]
fn claude_credentials_name_the_plan_and_never_print_the_token() {
    let ultra =
        claude::parse_credentials(&claude_credentials("max", "default_claude_max_20x")).unwrap();
    assert_eq!(ultra.token, "tok-SECRET-123");
    assert!(ultra.refreshable);
    let plan = ultra.plan.clone().unwrap();
    assert_eq!((plan.tier, plan.label.as_str()), (PlanTier::Ultra, "Ultra"));
    let debug = format!("{ultra:?}");
    assert!(!debug.contains("SECRET"), "{debug}");

    let max =
        claude::parse_credentials(&claude_credentials("max", "default_claude_max_5x")).unwrap();
    assert_eq!(max.plan.unwrap().tier, PlanTier::Max);
    let pro = claude::parse_credentials(&claude_credentials("pro", "default_claude_pro")).unwrap();
    assert_eq!(pro.plan.unwrap().tier, PlanTier::Pro);
    assert!(claude::parse_credentials(r#"{"claudeAiOauth":{}}"#).is_none());
    assert!(claude::parse_credentials("not json").is_none());
}

/// Claude's usage answer (shape of `api/oauth/usage`, figures made up).
fn claude_usage() -> Value {
    json!({
        "five_hour": {"utilization": 23.0, "resets_at": "2026-12-03T15:00:00.000000+00:00"},
        "seven_day": {"utilization": 13.0, "resets_at": "2026-12-08T20:00:00+00:00"},
        "seven_day_oauth_apps": null,
        "seven_day_opus": null,
        "seven_day_fable": {"utilization": 0.0, "resets_at": "2026-12-08T20:00:00+00:00"},
        "extra_usage": {"is_enabled": false},
        "limits": [
            {"kind": "weekly_scoped", "percent": 0.0, "resets_at": "2026-12-08T20:00:00Z",
             "scope": {"model": {"display_name": "Fable"}}}
        ]
    })
}

#[test]
fn claude_usage_reads_five_hour_weekly_and_model_caps() {
    let windows = claude::parse_usage(&claude_usage());
    let ids: Vec<&str> = windows.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(ids, ["5h", "7d", "7d:fable"]);
    assert_eq!(windows[0].used, Some(0.23));
    assert_eq!(windows[0].kind, WindowKind::FiveHour);
    assert_eq!(windows[1].kind, WindowKind::Weekly);
    assert_eq!(windows[2].kind, WindowKind::Model);
    assert_eq!(windows[2].label, "Fable");
    assert!(windows.iter().all(|w| w.resets_at_ms.is_some()));
    let full = claude::parse_usage(&json!({"five_hour": {"utilization": 100.0}}));
    assert_eq!(full[0].status, WindowStatus::Exhausted);
}

#[test]
fn claude_refusals_tell_a_lapsed_token_from_a_lost_sign_in() {
    let creds = claude::parse_credentials(&claude_credentials("max", "")).unwrap();
    assert!(matches!(
        claude::classify(401, b"{}", &creds, 1),
        Outcome::Failed { auth: false, .. }
    ));
    let revoked = br#"{"error":{"message":"OAuth token has been revoked"}}"#;
    assert!(matches!(
        claude::classify(401, revoked, &creds, 1),
        Outcome::Failed { auth: true, .. }
    ));
    let mut no_refresh = creds.clone();
    no_refresh.refreshable = false;
    assert!(matches!(
        claude::classify(401, b"{}", &no_refresh, 1),
        Outcome::Failed { auth: true, .. }
    ));
    assert!(matches!(
        claude::classify(429, b"{}", &creds, 1),
        Outcome::Failed {
            hold: Hold::RateLimited(_),
            ..
        }
    ));
}

#[test]
fn claude_keychain_item_is_scoped_by_the_config_folder() {
    // sha256("/tmp/momo-usage-test/claude")[..8], as Claude Code names the item of that CLAUDE_CONFIG_DIR.
    assert_eq!(
        claude::keychain_services(Some(Path::new("/tmp/momo-usage-test/claude"))),
        ["Claude Code-credentials-bf081024"]
    );
    assert_eq!(claude::keychain_services(None), ["Claude Code-credentials"]);
}

#[test]
fn claude_oauth_reading_merges_with_the_stream_and_keeps_its_plan() {
    let dir = tempfile::tempdir().unwrap();
    let book = book_for_dir(dir.path());
    let creds =
        claude::parse_credentials(&claude_credentials("max", "default_claude_max_20x")).unwrap();
    book.record_reading(
        "acc_claude",
        claude::reading(&claude_usage(), creds.plan.clone(), 1_000),
        1_000,
    );
    // A turn's rate_limit_event moves the 5h window; the read's other windows and plan stay.
    let line = json!({"type": "rate_limit_event", "rate_limit_info": {
        "rateLimitType": "five_hour", "utilization": 0.4, "status": "allowed", "resetsAt": 1_800_000_000u64
    }});
    let window = crate::usage::normalize::claude_rate_limit_window(&line).unwrap();
    book.record_window(
        "acc_claude",
        "claude_code",
        UsageSource::ClaudeStream,
        window,
        2_000,
    );
    let account = registered("acc_claude", ProviderCliKind::ClaudeCode);
    let overview = book.overview(&[account], UsageSort::default(), 2_000);
    let entry = &overview.entries[0];
    assert_eq!(entry.state, UsageState::Ok);
    assert_eq!(entry.plan.as_ref().unwrap().tier, PlanTier::Ultra);
    let five = entry.windows.iter().find(|w| w.id == "5h").unwrap();
    assert_eq!(five.used, Some(0.4));
    assert!(entry.windows.iter().any(|w| w.id == "7d:fable"));
    assert!(entry.windows.iter().any(|w| w.id == "7d"));
}

#[test]
fn codex_usage_reads_windows_and_plan() {
    let body = json!({
        "plan_type": "promax",
        "rate_limit": {
            "primary_window": {"used_percent": 12.0, "limit_window_seconds": 18_000, "reset_at": 1_800_000_000u64},
            "secondary_window": {"used_percent": 80.0, "limit_window_seconds": 604_800, "reset_at": 1_800_400_000u64}
        }
    });
    let reading = codex::parse_usage(&body, 5).unwrap();
    assert_eq!(reading.source, UsageSource::CodexUsage);
    assert_eq!(reading.plan.as_ref().unwrap().label, "Pro Max");
    let ids: Vec<&str> = reading.windows.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(ids, ["5h", "7d"]);
    assert_eq!(reading.windows[1].used, Some(0.8));
    assert_eq!(reading.windows[1].resets_at_ms, Some(1_800_400_000_000));
    let plus = codex::parse_usage(&json!({"plan_type": "plus", "rate_limit": null}), 5).unwrap();
    assert_eq!(plus.plan.unwrap().tier, PlanTier::Plus);
    assert!(plus.windows.is_empty());
    assert!(codex::parse_usage(&json!({"rate_limit": {}}), 5).is_none());
    let tokens =
        codex::parse_tokens(r#"{"tokens":{"access_token":"tok-SECRET","account_id":"org-1"}}"#)
            .unwrap();
    assert!(matches!(
        codex::classify(429, b"{}", &tokens),
        Outcome::Failed {
            hold: Hold::RateLimited(_),
            ..
        }
    ));
    assert!(!format!("{tokens:?}").contains("SECRET"));
    assert!(codex::parse_tokens(r#"{"OPENAI_API_KEY":"sk-x"}"#).is_none());
}

fn registered(id: &str, cli: ProviderCliKind) -> crate::accounts::RegisteredAccount {
    crate::accounts::RegisteredAccount {
        id: id.to_owned(),
        kind: crate::accounts::AccountRuntimeKind::ProviderCli,
        backend: BackendId::ProviderCli(cli),
        label: cli.to_string(),
        enabled: true,
        identity: Default::default(),
        storage: crate::accounts::AccountStorageSummary::ManagedCliHome { isolated: true },
        custom_base_url: None,
        catalog: Default::default(),
        cached_models: Vec::new(),
        status: crate::accounts::AccountStatus::Ready,
        created_at_ms: 1,
        updated_at_ms: 1,
        last_verified_at_ms: None,
    }
}

/// A profile with an isolated Claude Code, an isolated Antigravity, a Codex on this computer's own sign-in, a
/// disabled Codex and no OMP account at all.
fn profile(dir: &Path) -> std::sync::Arc<AccountRegistry> {
    let account = |id: &str, provider: &str, storage: Value, enabled: bool| {
        json!({
            "id": id,
            "kind": "provider_cli",
            "backend": {"kind": "provider_cli", "provider": provider},
            "label": provider,
            "enabled": enabled,
            "identity": {},
            "storageSpec": storage,
            "status": {"state": "ready"},
            "createdAtMs": 1,
            "updatedAtMs": 1,
        })
    };
    let isolated = |provider: &str, id: &str, var: &str| {
        std::fs::create_dir_all(dir.join("accounts").join(provider).join(id)).unwrap();
        json!({"kind": "managed_cli_home", "relative_dir": format!("{provider}/{id}"), "isolated": true, "env_var": var})
    };
    let doc = json!({"version": 2, "revision": 1, "accounts": [
        account("acc_claude", "claude_code", isolated("claude_code", "acc_claude", "CLAUDE_CONFIG_DIR"), true),
        account("acc_agy", "antigravity", isolated("antigravity", "acc_agy", "ANTIGRAVITY_GEMINI_DIR"), true),
        account("acc_codex", "codex", json!({"kind": "managed_cli_home", "isolated": false, "env_var": "CODEX_HOME"}), true),
        account("acc_off", "codex", json!({"kind": "managed_cli_home", "isolated": false, "env_var": "CODEX_HOME"}), false),
    ]});
    std::fs::write(dir.join("accounts.json"), doc.to_string()).unwrap();
    crate::accounts::registry_for_dir(dir)
}

#[test]
fn targets_carry_each_account_environment_without_touching_home() {
    let dir = tempfile::tempdir().unwrap();
    let registry = profile(dir.path());
    let found = targets(&registry, &[], false);
    let ids: Vec<&str> = found.iter().map(|t| t.account_id.as_str()).collect();
    assert_eq!(ids, ["acc_claude", "acc_agy", "acc_codex"]);
    let claude = &found[0];
    assert!(claude.env.contains_key("CLAUDE_CONFIG_DIR"));
    // Claude's Keychain lookup needs the login's own HOME: a Claude read never carries one of its own.
    assert!(!claude.env.contains_key("HOME") && !claude.env.contains_key("USERPROFILE"));
    // An account on this computer's own sign-in reads with nothing changed.
    assert!(found[2].env.is_empty());
    // The isolated agy reads with its sessions' environment: file token storage, never the Keychain.
    assert_eq!(
        found[1]
            .env
            .get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
            .map(String::as_str),
        Some("true")
    );
    assert!(
        targets(&registry, &["acc_agy".to_owned()], false)
            .iter()
            .all(|t| t.account_id != "acc_agy")
    );
}

#[tokio::test]
async fn early_reset_manual_and_background_refresh_respect_in_flight_rejections() {
    use crate::usage::rotation::{Request, decide};
    for force in [false, true] {
        for in_flight in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let registry = profile(dir.path());
            let book = book_for_dir(dir.path());
            let now = crate::clock::now_ms();
            let usage =
                |percent, at| {
                    codex::parse_usage(&json!({
                "plan_type": "plus",
                "rate_limit":{"secondary_window":{
                    "used_percent":percent,"limit_window_seconds":604800,
                    "reset_at": if percent == 100 { now + HOUR } else { now + 165 * HOUR }
                }}
            }), at).unwrap()
                };
            book.record_reading("acc_codex", usage(100, now - 10), now - 10);
            let reject = |at| {
                decide(
                    &book,
                    &registry.list().unwrap().accounts,
                    &Request {
                        account_id: "acc_codex".into(),
                        error: Some(json!({"code":"usage_limit_reached"})),
                        ..Default::default()
                    },
                    crate::accounts::RotationStrategy::Quota,
                    at,
                );
            };
            if !in_flight {
                reject(now - 5);
            }
            let options = RefreshOptions {
                force,
                exclude: vec!["acc_agy".into(), "acc_claude".into()],
            };
            let count = refresh_with(&registry, &book, &options, |_| {
                let at = crate::clock::now_ms();
                if in_flight {
                    reject(at);
                }
                let answer = usage(10, at + 1);
                async move { Outcome::Reading(answer) }
            })
            .await;
            assert_eq!(count, 1);
            assert_eq!(
                book.active_cooldowns(now).contains_key("acc_codex"),
                in_flight
            );
        }
    }
}

#[tokio::test]
async fn host_refresh_reads_every_cli_account_with_no_omp_tab() {
    const OBSERVED_AT_MS: u64 = 1_796_299_200_000; // 2026-12-03 12:00 UTC, before the fixture's quota resets.
    let dir = tempfile::tempdir().unwrap();
    let registry = profile(dir.path());
    let book = book_for_dir(dir.path());
    let home_before = std::env::var_os("HOME");
    let read = |target: Target| async move {
        match target.backend {
            BackendId::ProviderCli(ProviderCliKind::Antigravity) => {
                Outcome::Reading(antigravity::reading(
                    antigravity::parse_stdout(&agy_stdout()).unwrap(),
                    OBSERVED_AT_MS,
                ))
            }
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode) => {
                Outcome::signed_out("signed_out")
            }
            _ => Outcome::failed("unreachable"),
        }
    };
    let count = refresh_with(&registry, &book, &RefreshOptions::default(), read).await;
    assert_eq!(count, 3);
    assert_eq!(std::env::var_os("HOME"), home_before);

    let accounts = registry.list().unwrap().accounts;
    let overview = book.overview(
        &accounts,
        UsageSort {
            key: SortKey::Name,
            ..Default::default()
        },
        OBSERVED_AT_MS,
    );
    let state = |id: &str| {
        overview
            .entries
            .iter()
            .find(|e| e.account_id == id)
            .map(|e| e.state.clone())
            .unwrap()
    };
    assert_eq!(state("acc_agy"), UsageState::Ok);
    assert_eq!(state("acc_claude"), UsageState::AuthExpired);
    assert!(matches!(
        state("acc_codex"),
        UsageState::RefreshFailed { .. }
    ));
    // The refused sign-in is the account's own status: Settings › Accounts never shows it ready and no selection picks
    // it; a read that only failed leaves its account ready.
    let status = |id: &str| registry.get_account(id).unwrap().status;
    assert_eq!(
        status("acc_claude"),
        crate::accounts::AccountStatus::NeedsAuth
    );
    assert_eq!(status("acc_codex"), crate::accounts::AccountStatus::Ready);
    assert_eq!(status("acc_agy"), crate::accounts::AccountStatus::Ready);
    // It persists, and the next refresh leaves it alone until it is signed in again.
    let reopened = AccountRegistry::new(dir.path());
    assert_eq!(
        reopened.get_account("acc_claude").unwrap().status,
        crate::accounts::AccountStatus::NeedsAuth
    );
    assert!(
        targets(&registry, &[], false)
            .iter()
            .all(|t| t.account_id != "acc_claude")
    );
    let agy = overview
        .entries
        .iter()
        .find(|e| e.account_id == "acc_agy")
        .unwrap();
    // The pools keep agy's order in the overview, each pool's windows together.
    let ids: Vec<&str> = agy.windows.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(ids, ["7d:gemini", "5h:gemini", "7d:3p", "5h:3p"]);
    assert_eq!(agy.primary.as_deref(), Some("7d:3p"));
    assert_eq!(agy.source, Some(UsageSource::AntigravityCli));

    // The loop's next pass reads nothing it read moments ago; the person's refresh right after a read does neither.
    let again = refresh_with(&registry, &book, &RefreshOptions::default(), read).await;
    assert_eq!(again, 0);
    let forced = RefreshOptions {
        force: true,
        exclude: Vec::new(),
    };
    assert_eq!(refresh_with(&registry, &book, &forced, read).await, 0);
}

#[test]
fn codex_spend_only_seat_reads_its_monthly_cap() {
    // A seat with no 5-hour or weekly window, capped by monthly spend alone.
    let body = json!({
        "plan_type": "enterprise",
        "rate_limit": null,
        "spend_control": {"individual_limit": {"remaining_percent": 35.0, "reset_at": 1_800_000_000u64}}
    });
    let reading = codex::parse_usage(&body, 5).unwrap();
    assert_eq!(reading.windows.len(), 1);
    let monthly = &reading.windows[0];
    assert_eq!(monthly.id, "30d");
    assert_eq!(monthly.kind, WindowKind::Monthly);
    assert!((monthly.used.unwrap() - 0.65).abs() < 1e-9);
    assert_eq!(monthly.resets_at_ms, Some(1_800_000_000_000));
    // Beside plan windows the spend cap is not a window.
    let windowed = json!({
        "plan_type": "pro",
        "rate_limit": {"primary_window": {"used_percent": 10.0, "limit_window_seconds": 18_000}},
        "spend_control": {"individual_limit": {"remaining_percent": 35.0}}
    });
    let reading = codex::parse_usage(&windowed, 5).unwrap();
    assert!(
        reading
            .windows
            .iter()
            .all(|w| w.kind != WindowKind::Monthly)
    );

    // The book and the overview carry it (Settings › Accounts and the popover draw the entry's windows).
    let dir = tempfile::tempdir().unwrap();
    let book = book_for_dir(dir.path());
    book.record_reading(
        "acc_codex",
        codex::parse_usage(&body, 5).unwrap(),
        crate::clock::now_ms(),
    );
    let overview = book.overview(
        &[registered("acc_codex", ProviderCliKind::Codex)],
        UsageSort::default(),
        crate::clock::now_ms(),
    );
    assert_eq!(overview.entries[0].state, UsageState::Ok);
    assert_eq!(overview.entries[0].windows[0].id, "30d");
}

#[test]
fn claude_spend_only_seat_reads_its_monthly_cap() {
    let spend = json!({"spend": {
        "used": {"amount_minor": 5000, "currency": "USD", "exponent": 2},
        "limit": {"amount_minor": 20000, "currency": "USD", "exponent": 2}
    }});
    let windows = claude::parse_usage(&spend);
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].id, "30d");
    assert_eq!(windows[0].kind, WindowKind::Monthly);
    assert!((windows[0].used.unwrap() - 0.25).abs() < 1e-9);
    // The older `extra_usage` shape.
    let legacy = json!({"extra_usage": {"is_enabled": true, "monthly_limit": 10000, "used_credits": 9000, "decimal_places": 2}});
    assert!((claude::parse_usage(&legacy)[0].used.unwrap() - 0.9).abs() < 1e-9);
    // With plan windows, spend is overage: not a window.
    let mut both = claude_usage();
    both["spend"] = spend["spend"].clone();
    assert!(
        claude::parse_usage(&both)
            .iter()
            .all(|w| w.kind != WindowKind::Monthly)
    );
    // A spend object without a limit draws nothing.
    assert!(claude::parse_usage(&json!({"spend": {"used": {"amount_minor": 1}}})).is_empty());
}

#[test]
fn codex_401_tells_a_revoked_sign_in_from_a_lapsed_token() {
    let renewable = codex::parse_tokens(
        r#"{"tokens":{"access_token":"tok","refresh_token":"ref","account_id":"org-1"}}"#,
    )
    .unwrap();
    let no_refresh = codex::parse_tokens(r#"{"tokens":{"access_token":"tok"}}"#).unwrap();
    // A lapsed access token Codex renews on its next run.
    assert!(matches!(
        codex::classify(401, br#"{"error":{"code":"token_expired"}}"#, &renewable),
        Outcome::Failed { auth: false, .. }
    ));
    // The server says the sign-in itself is gone.
    for code in [
        "token_revoked",
        "invalid_token",
        "account_deactivated",
        "refresh_token_reused",
    ] {
        let body = json!({"error": {"code": code, "message": "x"}}).to_string();
        assert!(
            matches!(
                codex::classify(401, body.as_bytes(), &renewable),
                Outcome::Failed { auth: true, .. }
            ),
            "{code}"
        );
    }
    // Nothing to renew with.
    assert!(matches!(
        codex::classify(401, b"{}", &no_refresh),
        Outcome::Failed { auth: true, .. }
    ));
}

#[test]
fn an_account_waiting_for_sign_in_is_read_at_once_when_asked_but_a_rate_limit_still_binds() {
    let dir = tempfile::tempdir().unwrap();
    let target = |id: &str| Target {
        account_id: id.to_owned(),
        backend: BackendId::ProviderCli(ProviderCliKind::Antigravity),
        env: Default::default(),
        user_data: dir.path().to_path_buf(),
    };
    let now = 10 * HOUR;
    mark(dir.path(), "acc_signin", now, Hold::UntilAsked);
    // No automatic read, however long it waits; the person's refresh reads it at once.
    assert!(!due(
        dir.path(),
        &target("acc_signin"),
        false,
        now + 24 * HOUR
    ));
    assert!(due(dir.path(), &target("acc_signin"), true, now + 1));
    mark(
        dir.path(),
        "acc_limited",
        now,
        Hold::RateLimited(15 * 60 * 1000),
    );
    assert!(!due(
        dir.path(),
        &target("acc_limited"),
        true,
        now + 60 * 1000
    ));
    assert!(due(
        dir.path(),
        &target("acc_limited"),
        true,
        now + 16 * 60 * 1000
    ));
}

#[tokio::test]
async fn forced_refresh_reads_antigravity_right_after_signing_in_again() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = tempfile::tempdir().unwrap();
    let registry = profile(dir.path());
    let book = book_for_dir(dir.path());
    let signed_in = Arc::new(AtomicBool::new(false));
    let read = |target: Target| {
        let signed_in = Arc::clone(&signed_in);
        async move {
            match target.backend {
                BackendId::ProviderCli(ProviderCliKind::Antigravity)
                    if signed_in.load(Ordering::SeqCst) =>
                {
                    Outcome::Reading(antigravity::reading(
                        antigravity::parse_stdout(&agy_stdout()).unwrap(),
                        crate::clock::now_ms(),
                    ))
                }
                BackendId::ProviderCli(ProviderCliKind::Antigravity) => {
                    antigravity::classify_failure(
                        "",
                        "Authentication required. Please visit the URL https://example.invalid",
                    )
                }
                _ => Outcome::Skipped,
            }
        }
    };
    let exclude_others = vec!["acc_claude".to_owned(), "acc_codex".to_owned()];
    let auto = RefreshOptions {
        force: false,
        exclude: exclude_others.clone(),
    };
    let forced = RefreshOptions {
        force: true,
        exclude: exclude_others,
    };
    assert_eq!(refresh_with(&registry, &book, &auto, read).await, 1);
    let state = |book: &crate::usage::book::UsageBook| {
        let accounts = registry.list().unwrap().accounts;
        book.overview(&accounts, UsageSort::default(), crate::clock::now_ms())
            .entries
            .into_iter()
            .find(|e| e.account_id == "acc_agy")
            .unwrap()
            .state
    };
    assert_eq!(state(&book), UsageState::AuthExpired);
    let status = || registry.get_account("acc_agy").unwrap().status;
    assert_eq!(status(), crate::accounts::AccountStatus::NeedsAuth);
    // The loop leaves it alone.
    assert_eq!(refresh_with(&registry, &book, &auto, read).await, 0);
    // Signed in again: the person's refresh reads it now, not after any hold, and the account is ready again.
    signed_in.store(true, Ordering::SeqCst);
    assert_eq!(refresh_with(&registry, &book, &forced, read).await, 1);
    assert_eq!(state(&book), UsageState::Ok);
    assert_eq!(status(), crate::accounts::AccountStatus::Ready);
}

#[tokio::test]
async fn usage_reads_take_the_proxy_momo_is_set_to() {
    let dir = tempfile::tempdir().unwrap();
    let prefs = dir.path().join("prefs.json").to_string_lossy().into_owned();
    crate::prefs::set(&prefs, "proxyUrl", json!("http://proxy.test:3128")).unwrap();
    let picked = proxy_for(dir.path(), "https://api.anthropic.com/api/oauth/usage").await;
    assert!(
        picked
            .as_deref()
            .is_some_and(|url| url.starts_with("http://proxy.test:3128")),
        "{picked:?}"
    );
    // A change applies to the next read, no restart.
    crate::prefs::set(&prefs, "proxyUrl", json!("http://other.test:8080")).unwrap();
    let picked = proxy_for(dir.path(), "https://chatgpt.com/backend-api/wham/usage").await;
    assert!(
        picked
            .as_deref()
            .is_some_and(|url| url.starts_with("http://other.test:8080"))
    );
}

fn write_agy(dir: &Path, script: &str) -> std::path::PathBuf {
    #[cfg(unix)]
    {
        momo_base::test_script::write_script(dir, "agy", script);
        dir.join("agy")
    }
    #[cfg(windows)]
    {
        let path = dir.join("agy.cmd");
        std::fs::write(&path, script).unwrap();
        path
    }
}

/// An isolated Antigravity account imported from this computer: its sign-in is in Momo's vault and no session is open,
/// so no token file exists until the read leases it; after the read all four pools are in and the file is gone again.
#[tokio::test]
async fn isolated_antigravity_with_no_open_session_reads_all_four_pools_and_leaves_no_token_file() {
    use std::sync::Arc;

    let profile_dir = tempfile::tempdir().unwrap();
    let host_home = tempfile::tempdir().unwrap();
    let token = host_home
        .path()
        .join(".gemini")
        .join(crate::accounts::store::AGY_TOKEN);
    std::fs::create_dir_all(token.parent().unwrap()).unwrap();
    std::fs::write(
        &token,
        r#"{"token":{"access_token":"fixture","refresh_token":"fixture-refresh"}}"#,
    )
    .unwrap();
    let bin = tempfile::tempdir().unwrap();
    let envelope = bin.path().join("usage.json");
    std::fs::write(&envelope, agy_stdout()).unwrap();
    // agy answers `/usage` only with the account's token file in place, as the real one does.
    #[cfg(unix)]
    let script = format!(
        r#"#!/bin/sh
if [ "$*" != "--version" ]; then
    test -d "$ANTIGRAVITY_GEMINI_DIR/antigravity-cli/conversations" || exit 1
fi
if [ "$*" = "usage --json" ]; then
    test "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" = true && test "$USERPROFILE" = "$HOME" || exit 1
    test "$HOME/.gemini" = "$ANTIGRAVITY_GEMINI_DIR" && test -s "$HOME/.gemini/antigravity-cli/antigravity-oauth-token" || exit 1
    cat '{}'; exit 0
fi
test "$HOME/.gemini" != "$ANTIGRAVITY_GEMINI_DIR" || exit 1
if [ "$1" = "--version" ]; then echo 1.5.23; exit 0; fi
test "$1" = acp && test "$2" = --gemini-dir && test "$3" = "$ANTIGRAVITY_GEMINI_DIR" || exit 1
read -r line && echo '{{"id":1,"result":{{"protocolVersion":1}}}}'
read -r line && echo '{{"id":2,"result":{{"sessions":[]}}}}'
"#,
        envelope.display()
    );
    #[cfg(windows)]
    let script = r#"@echo off
if "%HOME%"=="" exit /b 1
if "%USERPROFILE%"=="" exit /b 1
if "%~1"=="--version" (echo 1.5.23& exit /b 0)
if not "%AGY_CLI_FORCE_FILE_TOKEN_STORAGE%"=="true" exit /b 1
if not exist "%ANTIGRAVITY_GEMINI_DIR%\antigravity-cli\antigravity-oauth-token" exit /b 1
if not exist "%ANTIGRAVITY_GEMINI_DIR%\antigravity-cli\conversations\." exit /b 1
if "%~1"=="usage" goto quota
if not "%~1"=="acp" exit /b 1
if not "%~2"=="--gemini-dir" exit /b 1
if not "%~3"=="%ANTIGRAVITY_GEMINI_DIR%" exit /b 1
if "%HOME%\.gemini"=="%~3" exit /b 1
set /p line=
echo {"id":1,"result":{"protocolVersion":1}}
set /p line=
echo {"id":2,"result":{"sessions":[]}}
exit /b 0
:quota
if not "%~2"=="--json" exit /b 1
if not "%HOME%"=="%USERPROFILE%" exit /b 1
if not "%HOMEDRIVE%%HOMEPATH%"=="%HOME%" exit /b 1
if not "%HOME%\.gemini"=="%ANTIGRAVITY_GEMINI_DIR%" exit /b 1
type "%~dp0usage.json"
"#
    .replace('\n', "\r\n");
    let agy = write_agy(bin.path(), &script);
    let discovery = crate::agent::backends::detect::DiscoveryEnv {
        path_dirs: vec![bin.path().to_path_buf()],
        extra_dirs: Vec::new(),
        managed_dirs: Vec::new(),
        managed_first: Vec::new(),
        pathext: vec![".cmd".into()],
        is_windows: cfg!(windows),
    };
    let registry = Arc::new(
        AccountRegistry::new(profile_dir.path())
            .with_discovery_env(discovery)
            .with_host_home(host_home.path()),
    );
    let account = registry
        .add_cli_start(crate::accounts::AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::Antigravity),
            label: "Agy usage".into(),
            mode: crate::accounts::CliAddMode::ImportHost,
        })
        .await
        .account
        .expect("imported");
    assert_eq!(
        account.status,
        crate::accounts::AccountStatus::Ready,
        "the imported token must pass the isolated ACP sign-in probe before usage discovery"
    );
    assert!(
        registry
            .resolve_antigravity_secret(&account.id)
            .unwrap()
            .is_some(),
        "the authenticated import must persist the sign-in before selecting a usage target"
    );
    let mut target = targets(&registry, &[], false)
        .into_iter()
        .find(|t| t.account_id == account.id)
        .expect("an Antigravity target");
    let leased = std::path::PathBuf::from(&target.env["ANTIGRAVITY_GEMINI_DIR"])
        .join("antigravity-cli/antigravity-oauth-token");
    assert!(!leased.exists(), "no session holds the token file");

    // The queued snapshot lost its account selectors. Only the registry can authorize the read.
    target.env.clear();
    let outcome = antigravity::read_with(Arc::clone(&registry), &target, &agy).await;
    let Outcome::Reading(reading) = outcome else {
        panic!("{outcome:?}");
    };
    let ids: Vec<&str> = reading.windows.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(ids, ["7d:gemini", "5h:gemini", "7d:3p", "5h:3p"]);
    assert!(!leased.exists(), "the read's lease removed the token file");
    // The sign-in stays in the vault for the next read and the next session.
    assert!(
        registry
            .resolve_antigravity_secret(&account.id)
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn an_account_turned_off_in_any_window_is_never_read() {
    let dir = tempfile::tempdir().unwrap();
    let registry = profile(dir.path());
    let book = book_for_dir(dir.path());
    // Another window turned Antigravity off: this window's request does not name it.
    let prefs = dir.path().join("prefs.json").to_string_lossy().into_owned();
    crate::prefs::set(
        &prefs,
        "usagePopover",
        json!({"mode": "detailed", "hidden": ["acc_agy"]}),
    )
    .unwrap();
    let read = |target: Target| async move {
        assert_ne!(
            target.account_id, "acc_agy",
            "a turned-off account was read"
        );
        Outcome::Skipped
    };
    let forced = RefreshOptions {
        force: true,
        exclude: Vec::new(),
    };
    assert_eq!(refresh_with(&registry, &book, &forced, read).await, 2);
}

#[test]
fn an_expired_claude_access_token_with_a_live_refresh_token_is_still_usable() {
    const NOW: u64 = 1_796_299_200_000;
    let creds = |oauth: Value| {
        claude::parse_credentials(&json!({ "claudeAiOauth": oauth }).to_string()).unwrap()
    };
    // In date.
    assert!(creds(json!({"accessToken": "a", "expiresAt": NOW + HOUR})).usable(NOW));
    // Lapsed overnight: Claude Code renews it on its next run, so the isolated home is not signed out.
    let lapsed = creds(json!({"accessToken": "a", "expiresAt": NOW - HOUR, "refreshToken": "r"}));
    assert!(lapsed.renewable(NOW) && lapsed.usable(NOW));
    // Lapsed with no refresh token, or a refresh token past its own expiry: signed out.
    assert!(!creds(json!({"accessToken": "a", "expiresAt": NOW - HOUR})).usable(NOW));
    let dead = creds(json!({
        "accessToken": "a", "expiresAt": NOW - HOUR, "refreshToken": "r", "refreshTokenExpiresAt": NOW - 1
    }));
    assert!(!dead.renewable(NOW) && !dead.usable(NOW));

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(".credentials.json");
    std::fs::write(
        &file,
        json!({"claudeAiOauth": {"accessToken": "a", "expiresAt": 1, "refreshToken": "r"}})
            .to_string(),
    )
    .unwrap();
    assert!(claude::credentials_file(&file).unwrap().usable(NOW));
    assert!(claude::credentials_file(&dir.path().join("missing.json")).is_none());
}

#[test]
fn a_keychain_that_does_not_answer_is_not_a_lost_claude_sign_in() {
    use super::claude_oauth::EnsureOutcome;
    // An isolated account whose Keychain is locked or timed out: unknown, never marked signed out.
    assert_eq!(
        *EnsureOutcome::Unknown
            .into_usage_credentials(true)
            .unwrap_err(),
        Outcome::failed("credential")
    );
    // Looked everywhere and found nothing: the sign-in is gone.
    assert_eq!(
        *EnsureOutcome::Missing
            .into_usage_credentials(true)
            .unwrap_err(),
        Outcome::signed_out("signed_out")
    );
    // This computer's own Claude may run on an API key.
    assert_eq!(
        *EnsureOutcome::Missing
            .into_usage_credentials(false)
            .unwrap_err(),
        Outcome::Skipped
    );
}

/// Concurrent token refresh across parallel tasks for the same account must send at most ONE
/// refresh request; every waiting caller reuses the newly rotated token persisted on disk.
#[tokio::test]
async fn concurrent_claude_token_refreshes_dedupe_to_a_single_http_call_and_persist_atomically() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::claude_oauth::{self, EnsureOutcome, RefreshHttpOutcome, StoredRaw};

    const NOW: u64 = 1_800_000_000_000;
    let dir = tempfile::tempdir().unwrap();
    let creds_file = dir.path().join(".credentials.json");
    let initial = json!({
        "claudeAiOauth": {
            "accessToken": "expired-access-1",
            "refreshToken": "one-time-refresh-1",
            "expiresAt": NOW - 60_000,
            "scopes": ["user:profile", "user:inference"],
            "subscriptionType": "max",
            "rateLimitTier": "default_claude_max_20x",
            "tokenAccount": {"emailAddress": "owner@example.invalid"}
        }
    });
    std::fs::write(&creds_file, initial.to_string()).unwrap();

    let refresh_calls = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    let lock_key = format!("test-concurrent-{}", dir.path().display());

    for _ in 0..6 {
        let dir_path = dir.path().to_path_buf();
        let file_path = creds_file.clone();
        let key = lock_key.clone();
        let calls = Arc::clone(&refresh_calls);
        handles.push(tokio::spawn(async move {
            claude_oauth::ensure_fresh_with(
                &key,
                Some(dir_path.as_path()),
                None,
                || NOW,
                &[1, 2],
                || {
                    let f = file_path.clone();
                    async move {
                        match claude_oauth::read_raw_file(&f) {
                            Some(raw) => StoredRaw::found(raw),
                            None => StoredRaw::None,
                        }
                    }
                },
                |updated| {
                    let f = file_path.clone();
                    async move { claude_oauth::write_credentials_file_atomic(&f, &updated.raw_doc) }
                },
                |body| {
                    let calls = Arc::clone(&calls);
                    async move {
                        let count = calls.fetch_add(1, Ordering::SeqCst) + 1;
                        let req: Value = serde_json::from_slice(&body).unwrap();
                        assert_eq!(req["grant_type"], "refresh_token");
                        assert_eq!(req["refresh_token"], "one-time-refresh-1");
                        // Hold the refresh open briefly so all sibling tasks pile onto the lock.
                        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                        RefreshHttpOutcome::Ok(json!({
                            "access_token": format!("fresh-access-{count}"),
                            "refresh_token": format!("rotated-refresh-{count}"),
                            "expires_in": 28_800,
                            "scope": "user:profile user:inference"
                        }))
                    }
                },
            )
            .await
        }));
    }

    let mut results = Vec::new();
    for handle in handles {
        results.push(handle.await.unwrap());
    }

    assert_eq!(
        refresh_calls.load(Ordering::SeqCst),
        1,
        "concurrent callers must trigger exactly one OAuth refresh"
    );
    for outcome in results {
        match outcome {
            EnsureOutcome::Ready(creds) => {
                assert_eq!(creds.token, "fresh-access-1");
                assert!(creds.access_expires_ms.unwrap() > NOW);
            }
            other => panic!("expected Ready with refreshed token, got {other:?}"),
        }
    }

    // Verify atomic file persistence kept the rotated refresh token and preserved account metadata.
    let persisted: Value =
        serde_json::from_str(&std::fs::read_to_string(&creds_file).unwrap()).unwrap();
    assert_eq!(persisted["claudeAiOauth"]["accessToken"], "fresh-access-1");
    assert_eq!(
        persisted["claudeAiOauth"]["refreshToken"],
        "rotated-refresh-1"
    );
    assert_eq!(persisted["claudeAiOauth"]["subscriptionType"], "max");
    assert_eq!(
        persisted["claudeAiOauth"]["rateLimitTier"],
        "default_claude_max_20x"
    );
    assert_eq!(
        persisted["claudeAiOauth"]["tokenAccount"]["emailAddress"],
        "owner@example.invalid"
    );
}

/// If an external `claude` CLI already wrote a fresher token to disk, Momo skips HTTP refresh
/// entirely (both on fast-path and on double-check under lock / mid-refresh `invalid_grant` race).
#[tokio::test]
async fn external_claude_cli_fresher_token_on_disk_skips_refresh_and_recovers_invalid_grant_race() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::claude_oauth::{self, EnsureOutcome, RefreshHttpOutcome, StoredRaw};

    const NOW: u64 = 1_800_000_000_000;
    let dir = tempfile::tempdir().unwrap();
    let creds_file = dir.path().join(".credentials.json");

    // 1. Disk already holds a fresh token written by external `claude` CLI: zero refresh calls.
    std::fs::write(
        &creds_file,
        json!({
            "claudeAiOauth": {
                "accessToken": "cli-fresh-access",
                "refreshToken": "cli-fresh-refresh",
                "expiresAt": NOW + 4 * HOUR,
            }
        })
        .to_string(),
    )
    .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let key = format!("test-external-fresh-{}", dir.path().display());
    let outcome = claude_oauth::ensure_fresh_with(
        &key,
        Some(dir.path()),
        None,
        || NOW,
        &[1],
        || {
            let f = creds_file.clone();
            async move { claude_oauth::read_raw_file(&f).map_or(StoredRaw::None, StoredRaw::found) }
        },
        |_| async { Ok(()) },
        |_| {
            let calls = Arc::clone(&calls);
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                RefreshHttpOutcome::Transient("should_not_be_called".into())
            }
        },
    )
    .await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(matches!(outcome, EnsureOutcome::Ready(c) if c.token == "cli-fresh-access"));

    // 2. Caller saw 401 on an old token, but disk already has the newer CLI token: zero refresh calls.
    let outcome = claude_oauth::ensure_fresh_with(
        &key,
        Some(dir.path()),
        Some("older-rejected-access"),
        || NOW,
        &[1],
        || {
            let f = creds_file.clone();
            async move { claude_oauth::read_raw_file(&f).map_or(StoredRaw::None, StoredRaw::found) }
        },
        |_| async { Ok(()) },
        |_| {
            let calls = Arc::clone(&calls);
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                RefreshHttpOutcome::Transient("should_not_be_called".into())
            }
        },
    )
    .await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(matches!(outcome, EnsureOutcome::Ready(c) if c.token == "cli-fresh-access"));

    // 3. Mid-refresh race: disk starts expired; while POST is in flight, external `claude` CLI
    // rotates the single-use refresh token and our POST receives `invalid_grant`. Re-reading disk
    // detects the rotation, discards `invalid_grant`, and returns the external CLI's fresh token.
    std::fs::write(
        &creds_file,
        json!({
            "claudeAiOauth": {
                "accessToken": "stale-access",
                "refreshToken": "raced-refresh-1",
                "expiresAt": NOW - 10_000,
            }
        })
        .to_string(),
    )
    .unwrap();
    let creds_for_race = creds_file.clone();
    let outcome = claude_oauth::ensure_fresh_with(
        &key,
        Some(dir.path()),
        None,
        || NOW,
        &[1],
        || {
            let f = creds_file.clone();
            async move {
                claude_oauth::read_raw_file(&f).map_or(StoredRaw::None, StoredRaw::found)
            }
        },
        |_| async { Ok(()) },
        move |_| {
            let f = creds_for_race.clone();
            async move {
                // Simulate external `claude` CLI winning the race and updating disk atomically.
                let external = json!({
                    "claudeAiOauth": {
                        "accessToken": "winner-cli-access",
                        "refreshToken": "winner-cli-refresh-2",
                        "expiresAt": NOW + 8 * HOUR,
                    }
                });
                claude_oauth::write_credentials_file_atomic(&f, &external).unwrap();
                claude_oauth::classify_refresh_response(
                    400,
                    br#"{"error":"invalid_grant","error_description":"refresh token already used"}"#,
                )
            }
        },
    )
    .await;
    assert!(
        matches!(outcome, EnsureOutcome::Ready(ref c) if c.token == "winner-cli-access"),
        "must recover from mid-refresh race instead of marking signed out: {outcome:?}"
    );
}

/// Distinguishes transient network/5xx/429 failures (retried with backoff, never marking the
/// account signed out) from permanent `invalid_grant` OAuth expiry (`AuthExpired`).
#[tokio::test]
async fn claude_distinguishes_transient_and_rate_limit_errors_from_invalid_grant_expiry() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::claude_oauth::{self, EnsureOutcome, RefreshHttpOutcome, StoredRaw};

    const NOW: u64 = 1_800_000_000_000;
    let dir = tempfile::tempdir().unwrap();
    let creds_file = dir.path().join(".credentials.json");
    let expired_doc = json!({
        "claudeAiOauth": {
            "accessToken": "expired-tok",
            "refreshToken": "ref-tok",
            "expiresAt": NOW - 5_000,
            "subscriptionType": "max",
        }
    });
    std::fs::write(&creds_file, expired_doc.to_string()).unwrap();

    // 1. Transient 503 then recovery on retry: succeeds without signing out.
    let attempts = Arc::new(AtomicUsize::new(0));
    let key = format!("test-transient-{}", dir.path().display());
    let outcome = claude_oauth::ensure_fresh_with(
        &key,
        Some(dir.path()),
        None,
        || NOW,
        &[1, 2],
        || {
            let f = creds_file.clone();
            async move { claude_oauth::read_raw_file(&f).map_or(StoredRaw::None, StoredRaw::found) }
        },
        |updated| {
            let f = creds_file.clone();
            async move { claude_oauth::write_credentials_file_atomic(&f, &updated.raw_doc) }
        },
        |_| {
            let attempts = Arc::clone(&attempts);
            async move {
                let n = attempts.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    claude_oauth::classify_refresh_response(503, b"service unavailable")
                } else {
                    RefreshHttpOutcome::Ok(json!({
                        "access_token": "recovered-access",
                        "refresh_token": "recovered-refresh",
                        "expires_in": 3600
                    }))
                }
            }
        },
    )
    .await;
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert!(matches!(outcome, EnsureOutcome::Ready(c) if c.token == "recovered-access"));

    // 2. HTTP 429 on refresh: returns RateLimited (auth=false, Hold::RateLimited), never AuthExpired.
    std::fs::write(&creds_file, expired_doc.to_string()).unwrap();
    let outcome = claude_oauth::ensure_fresh_with(
        &key,
        Some(dir.path()),
        None,
        || NOW,
        &[1, 2],
        || {
            let f = creds_file.clone();
            async move { claude_oauth::read_raw_file(&f).map_or(StoredRaw::None, StoredRaw::found) }
        },
        |_| async { Ok(()) },
        |_| async { claude_oauth::classify_refresh_response(429, b"rate limited") },
    )
    .await;
    assert_eq!(outcome, EnsureOutcome::RateLimited(None));

    // 3. Persistent network failure: returns Transient (auth=false), never AuthExpired.
    let net_attempts = Arc::new(AtomicUsize::new(0));
    let outcome = claude_oauth::ensure_fresh_with(
        &key,
        Some(dir.path()),
        None,
        || NOW,
        &[1, 2],
        || {
            let f = creds_file.clone();
            async move { claude_oauth::read_raw_file(&f).map_or(StoredRaw::None, StoredRaw::found) }
        },
        |_| async { Ok(()) },
        |_| {
            let net_attempts = Arc::clone(&net_attempts);
            async move {
                net_attempts.fetch_add(1, Ordering::SeqCst);
                RefreshHttpOutcome::Transient("unreachable".to_owned())
            }
        },
    )
    .await;
    assert_eq!(net_attempts.load(Ordering::SeqCst), 3);
    assert_eq!(outcome, EnsureOutcome::Transient("unreachable".to_owned()));

    // 4. Permanent `invalid_grant` with unchanged disk credentials: returns AuthExpired (`signed_out`).
    let outcome = claude_oauth::ensure_fresh_with(
        &key,
        Some(dir.path()),
        None,
        || NOW,
        &[1, 2],
        || {
            let f = creds_file.clone();
            async move {
                claude_oauth::read_raw_file(&f).map_or(StoredRaw::None, StoredRaw::found)
            }
        },
        |_| async { Ok(()) },
        |_| async {
            claude_oauth::classify_refresh_response(
                400,
                br#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#,
            )
        },
    )
    .await;
    assert_eq!(outcome, EnsureOutcome::AuthExpired("signed_out".to_owned()));

    // 5. Usage endpoint read_with: 401 triggers one refresh and retries successfully; 429 holds
    // without auth expiry; `invalid_grant` surfaces `Outcome::Failed { auth: true }`.
    let get_calls = Arc::new(AtomicUsize::new(0));
    let usage_body = serde_json::to_vec(&claude_usage()).unwrap();
    let recovered = claude::read_with(
        true,
        || NOW,
        &[1],
        |rejected| async move {
            let tok = if rejected.is_some() {
                "fresh-tok-2"
            } else {
                "stale-tok-1"
            };
            EnsureOutcome::Ready(claude::Credentials {
                token: tok.to_owned(),
                refreshable: true,
                access_expires_ms: Some(NOW + HOUR),
                refresh_expires_ms: None,
                plan: Some(crate::usage::model::UsagePlan {
                    tier: PlanTier::Max,
                    label: "Max".to_owned(),
                }),
            })
        },
        move |tok| {
            let get_calls = Arc::clone(&get_calls);
            let usage_body = usage_body.clone();
            async move {
                get_calls.fetch_add(1, Ordering::SeqCst);
                if tok == "stale-tok-1" {
                    Ok(super::HttpAnswer {
                        status: 401,
                        body: br#"{"error":{"message":"token expired"}}"#.to_vec(),
                        retry_after_ms: None,
                    })
                } else {
                    Ok(super::HttpAnswer {
                        status: 200,
                        body: usage_body,
                        retry_after_ms: None,
                    })
                }
            }
        },
    )
    .await;
    assert!(matches!(recovered, Outcome::Reading(_)), "{recovered:?}");

    let rate_limited = claude::read_with(
        true,
        || NOW,
        &[1],
        |_| async { EnsureOutcome::RateLimited(None) },
        |_| async { unreachable!() },
    )
    .await;
    assert!(matches!(
        rate_limited,
        Outcome::Failed {
            auth: false,
            hold: Hold::RateLimited(_),
            ..
        }
    ));

    let expired = claude::read_with(
        true,
        || NOW,
        &[1],
        |_| async { EnsureOutcome::AuthExpired("signed_out".to_owned()) },
        |_| async { unreachable!() },
    )
    .await;
    assert!(matches!(expired, Outcome::Failed { auth: true, .. }));

    // 6. Exponential backoff progression for consecutive transient usage poll failures.
    assert_eq!(super::transient_backoff_ms(0), super::AUTO_EVERY_MS);
    assert_eq!(super::transient_backoff_ms(1), 60_000);
    assert_eq!(super::transient_backoff_ms(2), 120_000);
    assert_eq!(super::transient_backoff_ms(3), 240_000);
    assert_eq!(super::transient_backoff_ms(4), 480_000);
    assert_eq!(super::transient_backoff_ms(5), 900_000);
    assert_eq!(super::transient_backoff_ms(9), 900_000);
}

/// When both macOS Keychain and `.credentials.json` hold credentials, `pick_fresher` selects the
/// fresher expiry and keeps both store flags set so future rotations update both consistently.
#[test]
fn claude_dual_store_picks_fresher_credential_and_decodes_hex_keychain() {
    use super::claude_oauth;

    let older_json = json!({
        "claudeAiOauth": {
            "accessToken": "old-tok",
            "refreshToken": "old-ref",
            "expiresAt": 1_000_000u64,
        }
    })
    .to_string();
    let newer_json = json!({
        "claudeAiOauth": {
            "accessToken": "new-tok",
            "refreshToken": "new-ref",
            "expiresAt": 2_000_000u64,
        }
    })
    .to_string();
    // Simulate macOS `security find-generic-password -w` returning hex-encoded JSON.
    let hex_newer: String = newer_json.bytes().map(|b| format!("{b:02x}")).collect();
    let mut kc = claude_oauth::parse_raw_credentials(&hex_newer).unwrap();
    kc.had_keychain = true;
    kc.keychain_service = Some("Claude Code-credentials-12345678".to_owned());

    let mut file = claude_oauth::parse_raw_credentials(&older_json).unwrap();
    file.had_file = true;

    let picked = claude_oauth::pick_fresher(Some(kc), Some(file)).unwrap();
    assert_eq!(picked.credentials.token, "new-tok");
    assert!(picked.had_keychain && picked.had_file);
    assert_eq!(
        picked.keychain_service.as_deref(),
        Some("Claude Code-credentials-12345678")
    );
}

/// Antigravity quota classification must not falsely mark a working account `AuthExpired`
/// (`로그인 만료`) on transient transport errors, rate limits, locked Keychain, or a mid-rotation
/// 401 while a live `agy acp` session or refresh token is present; permanent `invalid_grant` and
/// browser sign-in prompts still mark `auth: true`.
#[test]
fn antigravity_live_session_or_refresh_token_does_not_false_positive_auth_expired() {
    let unauth_401 = r#"AGY_ERROR: {"status":"UNAUTHENTICATED","error_code":401}"#;
    // With a live session or refresh token and no permanent revocation, treat as recoverable.
    assert_eq!(
        antigravity::classify_failure_with_context("", unauth_401, true, false),
        Outcome::failed("renews_on_run")
    );
    assert_eq!(
        antigravity::classify_failure_with_context("", unauth_401, false, true),
        Outcome::failed("renews_on_run")
    );
    // Transient network blip during token refresh mentioning "unauthenticated": never signed out.
    assert_eq!(
        antigravity::classify_failure_with_context(
            "",
            "oauth2: token refresh failed: connection reset by peer (unauthenticated)",
            false,
            false
        ),
        Outcome::failed("unreachable")
    );
    // Transient server error and rate limit.
    assert_eq!(
        antigravity::classify_failure_with_context(
            "",
            r#"AGY_ERROR: {"status":"UNAVAILABLE","error_code":503}"#,
            true,
            true
        ),
        Outcome::failed("server")
    );
    assert!(matches!(
        antigravity::classify_failure_with_context("", "429 too many requests", true, true),
        Outcome::Failed {
            auth: false,
            hold: Hold::RateLimited(_),
            ..
        }
    ));
    // Explicit permanent OAuth revocation (`invalid_grant`) ALWAYS marks signed out, even with a
    // refresh token or live session lease.
    assert_eq!(
        antigravity::classify_failure_with_context(
            "",
            r#"AGY_ERROR: {"status":"UNAUTHENTICATED","error_code":401,"message":"oauth2: \"invalid_grant\""}"#,
            true,
            true
        ),
        Outcome::signed_out("signed_out")
    );
    // Locked/unreadable macOS Keychain must not mark a host Antigravity account signed out.
    assert_eq!(
        antigravity::without_host_sign_in(antigravity::HostSignIn::Unreadable),
        Outcome::failed("credential")
    );
    assert_eq!(
        antigravity::without_host_sign_in(antigravity::HostSignIn::Missing),
        Outcome::signed_out("signed_out")
    );

    // A stale `auth_expired` failure in UsageBook clears cleanly when a live turn succeeds.
    let dir = tempfile::tempdir().unwrap();
    let book = book_for_dir(dir.path());
    let account = registered("acc_agy", ProviderCliKind::Antigravity);
    book.record_reading(
        "acc_agy",
        antigravity::reading(antigravity::parse_stdout(&agy_stdout()).unwrap(), 1_000),
        1_000,
    );
    book.record_failure("acc_agy", "signed_out", true, 2_000);
    let before = book.overview(std::slice::from_ref(&account), UsageSort::default(), 2_000);
    assert_eq!(before.entries[0].state, UsageState::AuthExpired);
    assert!(book.clear_auth_failure("acc_agy"));
    let after = book.overview(&[account], UsageSort::default(), 3_000);
    assert_eq!(after.entries[0].state, UsageState::Ok);
}

/// When an isolated Antigravity usage read hits a mid-rotation 401 while a refresh token is
/// present, `antigravity::read_with` retries once and recovers instead of surfacing `AuthExpired`.
#[cfg(unix)]
#[tokio::test]
async fn antigravity_usage_probe_retries_mid_rotation_401_and_recovers() {
    use std::sync::Arc;

    let profile_dir = tempfile::tempdir().unwrap();
    let host_home = tempfile::tempdir().unwrap();
    let token = host_home
        .path()
        .join(".gemini")
        .join(crate::accounts::store::AGY_TOKEN);
    std::fs::create_dir_all(token.parent().unwrap()).unwrap();
    std::fs::write(
        &token,
        r#"{"token":{"access_token":"fixture","refresh_token":"fixture-refresh"}}"#,
    )
    .unwrap();
    let bin = tempfile::tempdir().unwrap();
    let envelope = bin.path().join("usage.json");
    let marker = bin.path().join("first-attempt");
    std::fs::write(&envelope, agy_stdout()).unwrap();
    let script = format!(
        r#"#!/bin/sh
if [ "$*" = "usage --json" ]; then
    if [ ! -f '{marker}' ]; then
        touch '{marker}'
        echo 'AGY_ERROR: {{"status":"UNAUTHENTICATED","error_code":401}}' >&2
        exit 1
    fi
    cat '{envelope}'; exit 0
fi
if [ "$1" = "--version" ]; then echo 1.5.25; exit 0; fi
read -r line && echo '{{"id":1,"result":{{"protocolVersion":1}}}}'
read -r line && echo '{{"id":2,"result":{{"sessions":[]}}}}'
"#,
        marker = marker.display(),
        envelope = envelope.display()
    );
    let agy = write_agy(bin.path(), &script);
    let discovery = crate::agent::backends::detect::DiscoveryEnv {
        path_dirs: vec![bin.path().to_path_buf()],
        extra_dirs: Vec::new(),
        managed_dirs: Vec::new(),
        managed_first: Vec::new(),
        pathext: Vec::new(),
        is_windows: false,
    };
    let registry = Arc::new(
        AccountRegistry::new(profile_dir.path())
            .with_discovery_env(discovery)
            .with_host_home(host_home.path()),
    );
    let account = registry
        .add_cli_start(crate::accounts::AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::Antigravity),
            label: "Agy retry".into(),
            mode: crate::accounts::CliAddMode::ImportHost,
        })
        .await
        .account
        .expect("imported");
    let target = targets(&registry, &[], false)
        .into_iter()
        .find(|t| t.account_id == account.id)
        .expect("an Antigravity target");
    let outcome = antigravity::read_with(Arc::clone(&registry), &target, &agy).await;
    assert!(
        matches!(outcome, Outcome::Reading(ref r) if !r.windows.is_empty()),
        "retry should recover from a single mid-rotation 401: {outcome:?}"
    );
}

/// Concurrent refreshes (manual clicks + auto poll + focus) for the same account must coalesce via
/// single-flight into a single provider read, and every waiting caller observes the recorded reading.
#[tokio::test]
async fn concurrent_refresh_single_flight_coalesces_duplicate_account_reads() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let dir = tempfile::tempdir().unwrap();
    let registry = profile(dir.path());
    let book = book_for_dir(dir.path());
    let calls = Arc::new(AtomicUsize::new(0));
    let exclude_others = vec!["acc_agy".to_owned(), "acc_codex".to_owned()];

    let mut handles = Vec::new();
    for i in 0..6 {
        let reg = Arc::clone(&registry);
        let b = Arc::clone(&book);
        let c = Arc::clone(&calls);
        let exclude = exclude_others.clone();
        handles.push(tokio::spawn(async move {
            let opts = RefreshOptions {
                force: i % 2 == 0,
                exclude,
            };
            refresh_with(&reg, &b, &opts, move |_target| {
                let c = Arc::clone(&c);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                    Outcome::Reading(claude::reading(
                        &claude_usage(),
                        None,
                        crate::clock::now_ms(),
                    ))
                }
            })
            .await
        }));
    }

    let mut total_executed = 0usize;
    for handle in handles {
        total_executed += handle.await.unwrap();
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "concurrent refreshes must coalesce into a single provider call"
    );
    assert_eq!(total_executed, 1);

    let accounts = registry.list().unwrap().accounts;
    let overview = book.overview(&accounts, UsageSort::default(), crate::clock::now_ms());
    let entry = overview
        .entries
        .iter()
        .find(|e| e.account_id == "acc_claude")
        .unwrap();
    assert_eq!(entry.state, UsageState::Ok);
    assert!(!entry.windows.is_empty());
}

/// `Retry-After` parsing handles delta-seconds (with [10s, 60m] clamping) and RFC 7231 HTTP-dates,
/// and 429 responses honor the parsed hold duration instead of blindly waiting 15 minutes.
#[test]
fn retry_after_header_parsing_and_rate_limit_hold_respected() {
    let now_ms = crate::clock::parse_iso("2026-12-07T12:00:00Z").unwrap() as u64;
    assert_eq!(
        super::parse_retry_after_ms(Some("45"), now_ms),
        Some(45_000)
    );
    assert_eq!(super::parse_retry_after_ms(Some("2"), now_ms), Some(10_000));
    assert_eq!(
        super::parse_retry_after_ms(Some("99999"), now_ms),
        Some(3_600_000)
    );
    assert_eq!(
        super::parse_retry_after_ms(Some("Mon, 07 Dec 2026 12:02:30 GMT"), now_ms),
        Some(150_000)
    );
    assert_eq!(super::parse_retry_after_ms(Some("invalid"), now_ms), None);
    assert_eq!(super::parse_retry_after_ms(None, now_ms), None);

    let creds = claude::parse_credentials(&claude_credentials("max", "")).unwrap();
    assert_eq!(
        claude::classify_with_retry_after(429, b"{}", Some(90_000), &creds, now_ms),
        Outcome::Failed {
            message: "rate_limited".to_owned(),
            auth: false,
            hold: Hold::RateLimited(90_000),
        }
    );

    // Jitter stays bounded within ±15% of the exponential backoff base.
    for failures in 1..=6 {
        let base = super::transient_backoff_ms(failures);
        let jittered = super::transient_backoff_jittered_ms(failures, "acc_test", now_ms);
        assert!(jittered >= base * 85 / 100 && jittered <= base * 115 / 100);
    }
}

/// Claude proactive refresh hitting 429 while the access token is still valid keeps using the valid
/// token; and a 401 with `"revoked"` body still re-reads disk under lock to recover when an external
/// CLI already rotated the token.
#[tokio::test]
async fn claude_proactive_refresh_429_and_revoked_401_recover_via_disk_token() {
    use super::claude_oauth::{self, EnsureOutcome, RefreshHttpOutcome, StoredRaw};

    const NOW: u64 = 1_800_000_000_000;
    let dir = tempfile::tempdir().unwrap();
    let creds_file = dir.path().join(".credentials.json");
    // Access token expires in 7 minutes (inside the 10-minute proactive skew window, still valid).
    std::fs::write(
        &creds_file,
        json!({
            "claudeAiOauth": {
                "accessToken": "still-valid-access",
                "refreshToken": "ref-1",
                "expiresAt": NOW + 7 * 60 * 1000,
                "subscriptionType": "max",
            }
        })
        .to_string(),
    )
    .unwrap();

    let key = format!("test-proactive-429-{}", dir.path().display());
    let outcome = claude_oauth::ensure_fresh_with(
        &key,
        Some(dir.path()),
        None,
        || NOW,
        &[1],
        || {
            let f = creds_file.clone();
            async move { claude_oauth::read_raw_file(&f).map_or(StoredRaw::None, StoredRaw::found) }
        },
        |_| async { Ok(()) },
        |_| async { RefreshHttpOutcome::RateLimited(Some(60_000)) },
    )
    .await;
    assert!(
        matches!(outcome, EnsureOutcome::Ready(ref c) if c.token == "still-valid-access"),
        "proactive 429 must fall back to still-valid access token: {outcome:?}"
    );

    // Usage endpoint returns 401 with `"revoked"` on an older token while disk holds a rotated token.
    let usage_body = serde_json::to_vec(&claude_usage()).unwrap();
    let recovered = claude::read_with(
        true,
        || NOW,
        &[1],
        |rejected| async move {
            let tok = if rejected.is_some() {
                "rotated-fresh-tok"
            } else {
                "stale-revoked-tok"
            };
            EnsureOutcome::Ready(claude::Credentials {
                token: tok.to_owned(),
                refreshable: true,
                access_expires_ms: Some(NOW + HOUR),
                refresh_expires_ms: None,
                plan: None,
            })
        },
        move |tok| {
            let usage_body = usage_body.clone();
            async move {
                if tok == "stale-revoked-tok" {
                    Ok(super::HttpAnswer {
                        status: 401,
                        body: br#"{"error":{"message":"OAuth token has been revoked"}}"#.to_vec(),
                        retry_after_ms: None,
                    })
                } else {
                    Ok(super::HttpAnswer {
                        status: 200,
                        body: usage_body,
                        retry_after_ms: None,
                    })
                }
            }
        },
    )
    .await;
    assert!(matches!(recovered, Outcome::Reading(_)), "{recovered:?}");
}

fn fake_jwt(exp_secs: u64) -> String {
    use base64::Engine as _;
    let header = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256"}"#);
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(format!(r#"{{"sub":"u1","exp":{exp_secs}}}"#));
    format!("{header}.{payload}.sig")
}

/// Codex OAuth refresh: concurrent callers dedupe to 1 POST + atomic `auth.json` write, external
/// CLI rotations skip HTTP / recover from `invalid_grant` races, HTTP 403 never falsely marks
/// `signed_out`, 429 honors `Retry-After`, and confirmed `invalid_grant` marks `AuthExpired`.
#[tokio::test]
async fn codex_oauth_refresh_dedupes_recovers_rotations_and_blocks_false_sign_out() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::codex_oauth::{self, CodexEnsureOutcome, CodexRefreshHttpOutcome, StoredCodex};

    const NOW_SECS: u64 = 1_800_000_000;
    const NOW_MS: u64 = NOW_SECS * 1000;

    let expiring_jwt = fake_jwt(NOW_SECS + 5 * 60); // 5m left -> triggers 10m proactive refresh
    let fresh_jwt = fake_jwt(NOW_SECS + 3600);
    assert_eq!(
        codex_oauth::jwt_expires_at_ms(&expiring_jwt),
        Some((NOW_SECS + 5 * 60) * 1000)
    );

    let dir = tempfile::tempdir().unwrap();
    let auth_file = dir.path().join("auth.json");
    std::fs::write(
        &auth_file,
        json!({
            "OPENAI_API_KEY": null,
            "tokens": {
                "access_token": expiring_jwt,
                "refresh_token": "codex-rt-1",
                "account_id": "acct-org-1"
            }
        })
        .to_string(),
    )
    .unwrap();

    // 1. Six concurrent callers -> exactly 1 refresh HTTP POST, atomic persistence preserves fields.
    let refresh_calls = Arc::new(AtomicUsize::new(0));
    let key = format!("test-codex-concurrent-{}", dir.path().display());
    let mut handles = Vec::new();
    for _ in 0..6 {
        let dir_path = dir.path().to_path_buf();
        let f = auth_file.clone();
        let k = key.clone();
        let calls = Arc::clone(&refresh_calls);
        let fresh = fresh_jwt.clone();
        handles.push(tokio::spawn(async move {
            codex_oauth::ensure_fresh_with(
                &k,
                Some(dir_path.as_path()),
                None,
                || NOW_MS,
                &[1],
                || {
                    let f = f.clone();
                    async move {
                        codex_oauth::read_raw_file(&f).map_or(StoredCodex::None, StoredCodex::found)
                    }
                },
                |updated| {
                    let f = f.clone();
                    async move { codex_oauth::write_auth_file_atomic(&f, &updated.raw_doc) }
                },
                |body| {
                    let calls = Arc::clone(&calls);
                    let fresh = fresh.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        let req: Value = serde_json::from_slice(&body).unwrap();
                        assert_eq!(req["grant_type"], "refresh_token");
                        assert_eq!(req["refresh_token"], "codex-rt-1");
                        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                        CodexRefreshHttpOutcome::Ok(json!({
                            "access_token": fresh,
                            "refresh_token": "codex-rt-2",
                            "expires_in": 3600
                        }))
                    }
                },
            )
            .await
        }));
    }
    for h in handles {
        let out = h.await.unwrap();
        assert!(matches!(out, CodexEnsureOutcome::Ready(t) if t.access_token == fresh_jwt));
    }
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 1);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&auth_file).unwrap()).unwrap();
    assert_eq!(saved["tokens"]["refresh_token"], "codex-rt-2");
    assert_eq!(saved["tokens"]["account_id"], "acct-org-1");
    assert_eq!(saved["last_refresh"], "2027-01-15T08:00:00Z");

    // 2. Mid-refresh `invalid_grant` race: external `codex` CLI rotates `auth.json` while POST runs.
    let expired_jwt = fake_jwt(NOW_SECS - 60);
    std::fs::write(
        &auth_file,
        json!({
            "tokens": {
                "access_token": expired_jwt,
                "refresh_token": "codex-raced-1",
                "account_id": "acct-org-1"
            }
        })
        .to_string(),
    )
    .unwrap();
    let winner_jwt = fake_jwt(NOW_SECS + 7200);
    let f_race = auth_file.clone();
    let w_race = winner_jwt.clone();
    let recovered =
        codex_oauth::ensure_fresh_with(
            &key,
            Some(dir.path()),
            None,
            || NOW_MS,
            &[1],
            || {
                let f = auth_file.clone();
                async move {
                    codex_oauth::read_raw_file(&f).map_or(StoredCodex::None, StoredCodex::found)
                }
            },
            |_| async { Ok(()) },
            move |_| {
                let f = f_race.clone();
                let w = w_race.clone();
                async move {
                    codex_oauth::write_auth_file_atomic(
                        &f,
                        &json!({
                            "tokens": {
                                "access_token": w,
                                "refresh_token": "codex-winner-2",
                                "account_id": "acct-org-1"
                            }
                        }),
                    )
                    .unwrap();
                    codex_oauth::classify_refresh_response(
                        400,
                        br#"{"error":"invalid_grant","error_description":"refresh_token_reused"}"#,
                        None,
                    )
                }
            },
        )
        .await;
    assert!(
        matches!(recovered, CodexEnsureOutcome::Ready(ref t) if t.access_token == winner_jwt),
        "external rotation must recover from invalid_grant race: {recovered:?}"
    );

    // 3. Confirmed `invalid_grant` with unchanged `auth.json` marks AuthExpired.
    std::fs::write(
        &auth_file,
        json!({
            "tokens": {
                "access_token": expired_jwt,
                "refresh_token": "codex-dead-rt"
            }
        })
        .to_string(),
    )
    .unwrap();
    let confirmed_expired =
        codex_oauth::ensure_fresh_with(
            &key,
            Some(dir.path()),
            None,
            || NOW_MS,
            &[1],
            || {
                let f = auth_file.clone();
                async move {
                    codex_oauth::read_raw_file(&f).map_or(StoredCodex::None, StoredCodex::found)
                }
            },
            |_| async { Ok(()) },
            |_| async {
                codex_oauth::classify_refresh_response(
                    400,
                    br#"{"error":"invalid_grant","error_description":"Token revoked"}"#,
                    None,
                )
            },
        )
        .await;
    assert_eq!(
        confirmed_expired,
        CodexEnsureOutcome::AuthExpired("signed_out".to_owned())
    );

    // 4. HTTP 403 without permanent auth code (e.g. Cloudflare/WAF) NEVER marks signed_out.
    let tokens = codex::parse_tokens(
        r#"{"tokens":{"access_token":"tok","refresh_token":"ref","account_id":"org-1"}}"#,
    )
    .unwrap();
    assert_eq!(
        codex::classify(403, b"<html>Attention Required! Cloudflare</html>", &tokens),
        Outcome::failed("http:403")
    );
    // HTTP 429 honors Retry-After.
    assert_eq!(
        codex::classify_with_retry_after(429, b"{}", Some(120_000), &tokens),
        Outcome::Failed {
            message: "rate_limited".to_owned(),
            auth: false,
            hold: Hold::RateLimited(120_000),
        }
    );

    // 5. `codex::read_with` refreshes on 401 and retries successfully.
    let usage_json = serde_json::to_vec(&json!({
        "plan_type": "plus",
        "rate_limit": {
            "primary_window": {"used_percent": 15.0, "limit_window_seconds": 18_000}
        }
    }))
    .unwrap();
    let read_ok = codex::read_with(
        || NOW_MS,
        &[1],
        |rejected| async move {
            let tok = if rejected.is_some() {
                "codex-fresh"
            } else {
                "codex-stale"
            };
            CodexEnsureOutcome::Ready(codex::Tokens {
                access_token: tok.to_owned(),
                account_id: Some("org-1".to_owned()),
                refreshable: true,
                access_expires_ms: Some(NOW_MS + HOUR),
            })
        },
        move |t| {
            let body = usage_json.clone();
            async move {
                if t.access_token == "codex-stale" {
                    Ok(super::HttpAnswer {
                        status: 401,
                        body: br#"{"error":{"code":"token_expired"}}"#.to_vec(),
                        retry_after_ms: None,
                    })
                } else {
                    Ok(super::HttpAnswer {
                        status: 200,
                        body,
                        retry_after_ms: None,
                    })
                }
            }
        },
    )
    .await;
    assert!(matches!(read_ok, Outcome::Reading(_)), "{read_ok:?}");
}

/// When an Antigravity account's token file rotates mid-read (e.g. live `agy acp` rotated it),
/// even an `invalid_grant` error on attempt 0 re-reads and retries instead of marking `signed_out`.
#[cfg(unix)]
#[tokio::test]
async fn antigravity_invalid_grant_recovers_when_token_rotates_mid_read() {
    use std::sync::Arc;

    let profile_dir = tempfile::tempdir().unwrap();
    let host_home = tempfile::tempdir().unwrap();
    let token = host_home
        .path()
        .join(".gemini")
        .join(crate::accounts::store::AGY_TOKEN);
    std::fs::create_dir_all(token.parent().unwrap()).unwrap();
    std::fs::write(
        &token,
        r#"{"token":{"access_token":"fixture-v1","refresh_token":"fixture-refresh-v1"}}"#,
    )
    .unwrap();
    let bin = tempfile::tempdir().unwrap();
    let envelope = bin.path().join("usage.json");
    let marker = bin.path().join("first-attempt");
    std::fs::write(&envelope, agy_stdout()).unwrap();
    // Attempt 0 simulates a concurrent rotation updating the token file while returning invalid_grant.
    let script = format!(
        r#"#!/bin/sh
if [ "$*" = "usage --json" ]; then
    if [ ! -f '{marker}' ]; then
        touch '{marker}'
        printf '{{"token":{{"access_token":"fixture-v2","refresh_token":"fixture-refresh-v2"}}}}' > "$ANTIGRAVITY_GEMINI_DIR/antigravity-cli/antigravity-oauth-token"
        echo 'AGY_ERROR: {{"status":"UNAUTHENTICATED","error_code":401,"message":"oauth2: invalid_grant"}}' >&2
        exit 1
    fi
    cat '{envelope}'; exit 0
fi
if [ "$1" = "--version" ]; then echo 1.5.25; exit 0; fi
read -r line && echo '{{"id":1,"result":{{"protocolVersion":1}}}}'
read -r line && echo '{{"id":2,"result":{{"sessions":[]}}}}'
"#,
        marker = marker.display(),
        envelope = envelope.display()
    );
    let agy = write_agy(bin.path(), &script);
    let discovery = crate::agent::backends::detect::DiscoveryEnv {
        path_dirs: vec![bin.path().to_path_buf()],
        extra_dirs: Vec::new(),
        managed_dirs: Vec::new(),
        managed_first: Vec::new(),
        pathext: Vec::new(),
        is_windows: false,
    };
    let registry = Arc::new(
        AccountRegistry::new(profile_dir.path())
            .with_discovery_env(discovery)
            .with_host_home(host_home.path()),
    );
    let account = registry
        .add_cli_start(crate::accounts::AddCliStartRequest {
            backend: BackendId::ProviderCli(ProviderCliKind::Antigravity),
            label: "Agy race".into(),
            mode: crate::accounts::CliAddMode::ImportHost,
        })
        .await
        .account
        .expect("imported");
    let target = targets(&registry, &[], false)
        .into_iter()
        .find(|t| t.account_id == account.id)
        .expect("an Antigravity target");
    let outcome = antigravity::read_with(Arc::clone(&registry), &target, &agy).await;
    assert!(
        matches!(outcome, Outcome::Reading(ref r) if !r.windows.is_empty()),
        "token rotation mid-read must recover instead of falsely marking signed_out: {outcome:?}"
    );
}

/// When an account previously marked `NeedsAuth` receives freshly written, valid credentials on disk
/// from an external CLI login, automatic background refresh detects them, reads usage, and heals
/// the account back to `Ready` + `UsageState::Ok` without manual intervention.
#[tokio::test]
async fn external_sign_in_file_update_auto_recovers_needs_auth_account() {
    let dir = tempfile::tempdir().unwrap();
    let registry = profile(dir.path());
    let book = book_for_dir(dir.path());
    // Mark acc_claude as NeedsAuth with an older updated_at_ms.
    assert!(registry.record_sign_in("acc_claude", false));
    book.record_failure("acc_claude", "signed_out", true, 1_000);
    assert_eq!(
        registry.get_account("acc_claude").unwrap().status,
        crate::accounts::AccountStatus::NeedsAuth
    );
    // Without new credentials on disk, auto-refresh leaves it alone.
    assert!(
        targets(&registry, &[], false)
            .iter()
            .all(|t| t.account_id != "acc_claude")
    );

    // Wait slightly so filesystem mtime is strictly newer than updated_at_ms, then write fresh creds.
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let claude_dir = dir.path().join("accounts/claude_code/acc_claude");
    std::fs::write(
        claude_dir.join(".credentials.json"),
        json!({
            "claudeAiOauth": {
                "accessToken": "ext-fresh-token",
                "refreshToken": "ext-fresh-refresh",
                "expiresAt": crate::clock::now_ms() + 4 * HOUR,
            }
        })
        .to_string(),
    )
    .unwrap();

    // Auto-refresh (force = false) detects the fresher external credentials and recovers!
    let auto = RefreshOptions {
        force: false,
        exclude: vec!["acc_agy".to_owned(), "acc_codex".to_owned()],
    };
    let count = refresh_with(&registry, &book, &auto, |_target| async move {
        Outcome::Reading(claude::reading(
            &claude_usage(),
            None,
            crate::clock::now_ms(),
        ))
    })
    .await;
    assert_eq!(count, 1);
    assert_eq!(
        registry.get_account("acc_claude").unwrap().status,
        crate::accounts::AccountStatus::Ready
    );
    let accounts = registry.list().unwrap().accounts;
    let overview = book.overview(&accounts, UsageSort::default(), crate::clock::now_ms());
    let entry = overview
        .entries
        .iter()
        .find(|e| e.account_id == "acc_claude")
        .unwrap();
    assert_eq!(entry.state, UsageState::Ok);
}

/// The environment decides whose sign-ins are read, so the reads run in a child of this test. The host's Keychain items
/// have one name for every profile: a private profile must not even ask for them.
#[tokio::test]
async fn a_private_profile_reads_usage_through_none_of_the_hosts_sign_ins() {
    const CHILD: &str = "MOMO_TEST_PRIVATE_USAGE_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let own = crate::private_profile::home().unwrap();
        assert_eq!(super::home_dir(), Some(own.clone()));
        assert_eq!(
            crate::agent::backends::codex_cli::codex_home(&Default::default()),
            Some(own.join(".codex"))
        );
        assert!(super::claude_oauth::keychain_services(None).is_empty());
        assert_eq!(
            antigravity::host_signed_in().await,
            antigravity::HostSignIn::Missing
        );
        return;
    }
    let (person, profile) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let token = person
        .path()
        .join(".gemini")
        .join(crate::accounts::store::AGY_TOKEN);
    std::fs::create_dir_all(token.parent().unwrap()).unwrap();
    std::fs::write(&token, "{}").unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg(std::thread::current().name().unwrap())
        .env(CHILD, "1")
        .env("HOME", person.path())
        .env("USERPROFILE", person.path())
        .env(crate::private_profile::HOME_ENV, profile.path())
        .env_remove("CODEX_HOME")
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&child.stdout);
    assert!(child.status.success() && out.contains("1 passed"), "{out}");
}
