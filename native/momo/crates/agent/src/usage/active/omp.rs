//! Read a registered OMP profile without starting a chat. Stock owns OAuth refresh,
//! sealed credentials and provider-specific usage APIs. Never import a CLI login
//! or use an ambient provider key as the identity of an OMP account.
use std::collections::HashSet;
use std::path::Path;
use std::process::Stdio;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

use super::{Hold, Outcome, RATE_LIMIT_HOLD_MS, Target, reset_ms, send_json};
use crate::accounts::{AccountRegistry, omp_policy};
use crate::agent::backends::detect::{
    CliCommandSpec, build_tokio_command, detect_cli_in, spawn_managed_child,
};
use crate::agent::types::BackendId;
use crate::usage::{
    Reading, UsageSource, UsageWindow, WindowKind, WindowStatus, normalize::stock_readings,
};

const GEMINI: &str = "google-gemini-cli";
const QUOTA: &str = "https://cloudcode-pa.googleapis.com/v1internal:retrieveUserQuota";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Gemini {
    access: String,
    project_id: String,
    email: Option<String>,
    expires: Option<u64>,
}

#[derive(Default)]
struct Profile {
    providers: HashSet<String>,
    gemini: Vec<(i64, Gemini)>,
}

fn profile(dir: &Path) -> Option<Profile> {
    let db = omp_policy::profile_db(dir)?;
    // Only the legacy Gemini CLI route lacks a stock usage provider. Leave all
    // other credentials in stock, including every sealed value.
    let mut query = db.prepare(
        "SELECT id, provider, CASE WHEN provider = ?1 AND length(data) <= 65536 THEN data END
         FROM auth_credentials WHERE credential_type = 'oauth' AND disabled_cause IS NULL ORDER BY id"
    ).ok()?;
    let mut rows = query.query([GEMINI]).ok()?;
    let mut result = Profile::default();
    while let Some(row) = rows.next().ok()? {
        result.providers.insert(row.get(1).ok()?);
        if let Ok(raw) = row.get::<_, String>(2)
            && let Ok(credential) = serde_json::from_str::<Gemini>(&raw)
            && !credential.access.is_empty()
            && !credential.project_id.is_empty()
            && credential
                .expires
                .is_none_or(|t| t > crate::clock::now_ms())
        {
            result.gemini.push((row.get(0).ok()?, credential));
        }
    }
    Some(result)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    reports: Vec<Value>,
    // Stock only lists accounts with an actual usage adapter here. A local
    // login without an endpoint is not a failed read.
    #[serde(default)]
    accounts_without_usage: Vec<Value>,
}

fn snapshot(bytes: &[u8], success: bool) -> Result<Snapshot, &'static str> {
    // A failure beside a usable report must never discard that report.
    match serde_json::from_slice::<Snapshot>(bytes) {
        Ok(snapshot) if success || !snapshot.reports.is_empty() => Ok(snapshot),
        _ if !success => Err("no_report"),
        _ => Err("unreadable"),
    }
}

async fn stock(
    registry: &AccountRegistry,
    target: &Target,
    dir: &Path,
) -> Result<Snapshot, &'static str> {
    let mut env = target.env.clone();
    for key in ["PI_CODING_AGENT_DIR", "OMP_AGENT_DIR"] {
        env.insert(key.into(), dir.to_string_lossy().into_owned());
    }
    let (env, cwd, discovery) = registry
        .catalog_cli_env(BackendId::Omp, env)
        .await
        .map_err(|_| "credential")?;
    let binary = detect_cli_in(BackendId::Omp, &discovery)
        .binary_path
        .ok_or("binary_missing")?;
    let args = ["usage", "--json", "--no-extensions"].map(String::from);
    let spec = CliCommandSpec::new(binary, args.into(), discovery.is_windows);
    let mut cmd = build_tokio_command(
        &spec,
        Some(&cwd),
        &env,
        &["PI_PROFILE", "OMP_PROFILE", "CLAUDECODE"],
    );
    cmd.stderr(Stdio::null());
    let (mut child, mut tree) =
        spawn_managed_child(&mut cmd, "OMP usage").map_err(|_| "binary_missing")?;
    drop(child.stdin.take());
    let result = async {
        const LIMIT: u64 = 8 * 1024 * 1024;
        let mut bytes = Vec::new();
        let size = child
            .stdout
            .take()
            .ok_or("no_report")?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| "unreadable")?;
        if size as u64 > LIMIT {
            return Err("no_report");
        }
        snapshot(&bytes, child.wait().await.is_ok_and(|s| s.success()))
    }
    .await;
    tree.terminate_and_wait(&mut child).await;
    result
}

fn gemini_windows(body: &Value) -> Vec<UsageWindow> {
    let mut windows: Vec<_> = body["buckets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|bucket| {
            let name = bucket["modelId"].as_str()?.trim();
            let left = bucket["remainingFraction"].as_f64()?;
            if name.is_empty() || !(0.0..=1.0).contains(&left) {
                return None;
            }
            let used = 1.0 - left;
            Some(UsageWindow {
                id: name.to_owned(),
                label: name.to_owned(),
                kind: WindowKind::Model,
                used: Some(used),
                resets_at_ms: reset_ms(bucket.get("resetTime")),
                status: WindowStatus::from_used(used),
                duration_ms: None,
                group: None,
            })
        })
        .collect();
    crate::usage::normalize::dedupe_windows(&mut windows);
    windows
}

pub(super) async fn read(registry: &AccountRegistry, target: &Target) -> Outcome {
    let Some(dir) = target
        .env
        .get("OMP_AGENT_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| registry.effective_host_home().map(|h| h.join(".omp/agent")))
    else {
        return Outcome::Skipped;
    };
    let Some(profile) = profile(&dir) else {
        return Outcome::Skipped;
    };
    if profile.providers.is_empty() {
        return Outcome::Skipped;
    }

    let reports = stock(registry, target, &dir).await;
    let mut readings = reports
        .as_ref()
        .map(|s| stock_readings(&s.reports))
        .unwrap_or_default();
    readings.retain(|r| profile.providers.contains(&r.provider) && !r.windows.is_empty());
    let mut hold = Hold::None;
    if !readings.iter().any(|r| r.provider == GEMINI) {
        for (id, credential) in profile.gemini {
            let auth = format!("Bearer {}", credential.access);
            let body = json!({"project": credential.project_id}).to_string();
            let Ok(answer) = send_json(
                &target.user_data,
                QUOTA,
                &[
                    ("Authorization", &auth),
                    ("Content-Type", "application/json"),
                ],
                Some(body.as_bytes()),
            )
            .await
            else {
                continue;
            };
            if answer.status == 429 {
                if readings.is_empty() {
                    return Outcome::rate_limited_for(answer.retry_after_ms);
                }
                hold = Hold::RateLimited(answer.retry_after_ms.unwrap_or(RATE_LIMIT_HOLD_MS));
                break;
            }
            if answer.status != 200 {
                continue;
            }
            let Ok(value) = serde_json::from_slice(&answer.body) else {
                continue;
            };
            let windows = gemini_windows(&value);
            if !windows.is_empty() {
                readings.push(Reading {
                    provider: GEMINI.into(),
                    credential: Some(credential.email.unwrap_or_else(|| format!("#{id}"))),
                    plan: None,
                    windows,
                    fetched_at_ms: crate::clock::now_ms(),
                    source: UsageSource::OmpStock,
                    credits: None,
                    active: false,
                });
            }
        }
    }
    if readings.is_empty() {
        let snapshot = match reports {
            Ok(snapshot) => snapshot,
            Err(reason) => return Outcome::failed(reason),
        };
        if profile.providers.contains(GEMINI)
            || snapshot.accounts_without_usage.iter().any(|a| {
                a["provider"]
                    .as_str()
                    .is_some_and(|provider| profile.providers.contains(provider))
            })
        {
            return Outcome::failed("no_report");
        }
    }
    Outcome::Stock { readings, hold }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_partial_stock_failure_keeps_usable_reports() {
        let body = br#"{"reports":[{"provider":"google-ai-ultra"}],"accountsWithoutUsage":[{"provider":"other"}]}"#;
        let partial = snapshot(body, false).unwrap();
        assert_eq!(partial.reports[0]["provider"], "google-ai-ultra");
        assert!(snapshot(br#"{"reports":[]}"#, false).is_err());
        assert!(snapshot(b"broken", true).is_err());
    }

    // Bun's preload supplies the provider replies before stock loads. No real
    // user files, credentials, or upstream requests participate in this test.
    #[tokio::test]
    #[ignore = "requires installed stock omp with Google AI Ultra usage"]
    async fn stock_omp_measures_each_oauth_provider_without_a_tab_or_host_sign_in() {
        use crate::accounts::{AddOmpRequest, OmpAddMode};
        use crate::usage::{UsageSort, UsageState, active, book_for_dir};
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("host");
        let registry = AccountRegistry::new(home.join("momo")).with_host_home(&home);
        let account = registry
            .add_omp(AddOmpRequest {
                label: "OMP".into(),
                mode: OmpAddMode::Isolated,
            })
            .account
            .unwrap();
        let mut target = active::targets(&registry, &[], false).pop().unwrap();
        let dir = std::path::PathBuf::from(&target.env["OMP_AGENT_DIR"]);
        for name in [
            "HOME",
            "USERPROFILE",
            "LOCALAPPDATA",
            "APPDATA",
            "OMP_DAEMON_DIR",
        ] {
            target
                .env
                .insert(name.into(), home.to_string_lossy().into_owned());
        }
        for (key, value) in [
            ("OMP_AUTH_ENCRYPT", "false"),
            ("OMP_DAEMON_IDLE_GRACE_MS", "0"),
            ("OTEL_SDK_DISABLED", "true"),
            ("HTTP_PROXY", "http://127.0.0.1:1"),
            ("HTTPS_PROXY", "http://127.0.0.1:1"),
            ("ALL_PROXY", "http://127.0.0.1:1"),
        ] {
            target.env.insert(key.into(), value.into());
        }
        fs::write(dir.join("bunfig.toml"), "preload = [\"./quota.ts\"]\n").unwrap();
        fs::write(dir.join("quota.ts"), r#"
globalThis.fetch = async url => {
  const path = new URL(String(url)).pathname;
  const resetTime = "2100-01-01T00:00:00Z";
  if (path.endsWith(":getUsagePerUserQuota")) return Response.json({quotaItems:[{type:"TOKENS",resetTime,remainingPercentage:87.5}]});
  if (path.endsWith("/oauth/usage")) return Response.json({five_hour:{utilization:46,resets_at:resetTime}});
  if (path.endsWith("/wham/usage")) return Response.json({rate_limit:{primary_window:{limit_window_seconds:18000,used_percent:66,reset_at:4102444800}}});
  return Response.json({});
};
"#).unwrap();
        stock(&registry, &target, &dir).await.unwrap(); // Initialize stock's schema.
        let db = rusqlite::Connection::open(dir.join("agent.db")).unwrap();
        let add = |provider: &str| {
            db.execute("INSERT INTO auth_credentials(provider,credential_type,data) VALUES(?1,'oauth',?2)",
                [provider, r#"{"type":"oauth","access":"fixture","refresh":"fixture","expires":4102444800000,"email":"fixture@example.invalid","accountId":"fixture"}"#]).unwrap();
        };
        add("unsupported-auxiliary");
        let book = book_for_dir(registry.user_data());
        let now = crate::clock::now_ms();
        book.record_failure(&account.id, "no_report", false, now);
        let unsupported = read(&registry, &target).await;
        assert!(matches!(&unsupported, Outcome::Stock { readings, .. } if readings.is_empty()));
        active::apply(&registry, &book, &target, unsupported, now);
        let overview = || {
            book.overview(
                &registry.list().unwrap().accounts,
                UsageSort::default(),
                now,
            )
        };
        assert_eq!(overview().entries[0].state, UsageState::NoData);
        let expected = [
            ("google-ai-ultra", 0.125),
            ("anthropic", 0.46),
            ("openai-codex", 0.66),
        ];
        for (id, _) in expected {
            add(id);
        }
        drop(db);
        registry.list().unwrap();
        active::apply(
            &registry,
            &book,
            &target,
            read(&registry, &target).await,
            now,
        );
        let entries = overview().entries;
        assert_eq!(entries.len(), 3);
        for (id, used) in expected {
            let row = entries.iter().find(|r| r.provider == id).unwrap();
            assert_eq!(row.account_id, account.id);
            assert_eq!(row.state, UsageState::Ok);
            assert_eq!(row.peak, Some(used));
            assert_eq!(row.next_reset_ms, Some(4102444800000));
            if id == "google-ai-ultra" {
                assert!(row.windows.len() > 1);
            }
        }
    }

    #[test]
    fn gemini_user_quota_keeps_each_model_and_inverts_remaining_share() {
        let windows = gemini_windows(&json!({"buckets":[
            {"modelId":"gemini-pro","remainingFraction":0.25,"resetTime":"2026-12-10T00:00:00Z"},
            {"modelId":"gemini-flash","remainingFraction":0.0},
            {"modelId":"unmeasured"}, {"remainingFraction":0.75}
        ]}));
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].used, Some(0.75));
        assert!(windows[0].resets_at_ms.is_some());
        assert_eq!(windows[1].status, WindowStatus::Exhausted);
    }
}
