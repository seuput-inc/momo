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

async fn stock(
    registry: &AccountRegistry,
    target: &Target,
    dir: &Path,
) -> Result<Vec<Value>, &'static str> {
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
        if size as u64 > LIMIT || !child.wait().await.is_ok_and(|s| s.success()) {
            return Err("no_report");
        }
        #[derive(Deserialize)]
        struct Snapshot {
            reports: Vec<Value>,
        }
        serde_json::from_slice::<Snapshot>(&bytes)
            .map(|s| s.reports)
            .map_err(|_| "unreadable")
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
    let mut readings = stock_readings(reports.as_deref().unwrap_or_default());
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
        return Outcome::failed(reports.err().unwrap_or("no_report"));
    }
    Outcome::Stock { readings, hold }
}

#[cfg(test)]
mod tests {
    use super::*;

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
