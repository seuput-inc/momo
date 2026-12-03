//! The core's own usage reads: each provider's answer as windows (fixtures shaped as the providers answer, no network,
//! no CLI), and the host-level refresh over a registry with no OMP account and no tab.

use std::path::Path;

use serde_json::{Value, json};

use super::{Outcome, RefreshOptions, Target, antigravity, claude, codex, refresh_with, targets};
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
        Some(crate::agentctl::journal::items::parse_iso("2026-12-05T14:25:27Z").unwrap() as u64)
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
        Outcome::Failed {
            auth,
            retry_after_ms,
            ..
        } => {
            assert!(auth);
            assert!(retry_after_ms.is_some_and(|ms| ms > 365 * 24 * HOUR));
        }
        other => panic!("{other:?}"),
    }
    match antigravity::classify_failure(r#"AGY_ERROR: {"status":"RESOURCE_EXHAUSTED"}"#, "") {
        Outcome::Failed {
            auth,
            retry_after_ms,
            ..
        } => {
            assert!(!auth);
            assert!(retry_after_ms.is_some());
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
            retry_after_ms: Some(_),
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
    assert!(matches!(
        codex::classify(429),
        Outcome::Failed {
            retry_after_ms: Some(_),
            ..
        }
    ));
    let tokens =
        codex::parse_tokens(r#"{"tokens":{"access_token":"tok-SECRET","account_id":"org-1"}}"#)
            .unwrap();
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
    let found = targets(&registry, &[]);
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
        targets(&registry, &["acc_agy".to_owned()])
            .iter()
            .all(|t| t.account_id != "acc_agy")
    );
}

#[tokio::test]
async fn host_refresh_reads_every_cli_account_with_no_omp_tab() {
    let dir = tempfile::tempdir().unwrap();
    let registry = profile(dir.path());
    let book = book_for_dir(dir.path());
    let home_before = std::env::var_os("HOME");
    let read = |target: Target| async move {
        match target.cli {
            ProviderCliKind::Antigravity => Outcome::Reading(antigravity::reading(
                antigravity::parse_stdout(&agy_stdout()).unwrap(),
                crate::clock::now_ms(),
            )),
            ProviderCliKind::ClaudeCode => {
                Outcome::signed_out("Sign in again to use this account.")
            }
            _ => Outcome::failed("Couldn't reach ChatGPT to read Codex usage."),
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
        crate::clock::now_ms(),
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
