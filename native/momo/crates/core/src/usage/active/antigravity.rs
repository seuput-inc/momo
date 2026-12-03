//! Antigravity's usage read: `agy -p /usage --output-format json` in the account's environment, its quota pools as
//! windows (Orca's `antigravity-usage-fetcher.ts`, `antigravity-usage-command.ts`, `antigravity-usage-response.ts`,
//! `antigravity-usage-error.ts` and `grouped-usage-pool.ts`, MIT; see `mod.rs`).
//!
//! agy answers `/usage` as a command from 1.1.11 on: no model turn, no quota spent. An older agy (or one that answers
//! with a conversation) is never asked again in this process. agy is only started when the account's sign-in is on
//! disk (an isolated account's file token, or this computer's Keychain item on macOS), so a read never opens agy's
//! browser sign-in; if agy still asks for one, the account is not read again until the person refreshes.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use serde_json::Value;

use super::{Outcome, Target, reset_ms};
use crate::agent::backends::detect::{CliCommandSpec, build_tokio_command, detect_cli};
use crate::agent::types::{BackendId, ProviderCliKind};
use crate::usage::model::{Reading, UsageSource, UsageWindow, WindowKind, WindowStatus};

/// `/usage` in print mode; agy's own deadline below Momo's so it can say why before it is stopped. Never add
/// `--disable-slash-commands`: agy then sends `/usage` as a (billed) prompt.
const USAGE_ARGS: [&str; 6] = [
    "-p",
    "/usage",
    "--output-format",
    "json",
    "--print-timeout",
    "20s",
];
const MIN_VERSION: (u32, u32, u32) = (1, 1, 11);
const HOUR_MS: u64 = 60 * 60 * 1000;
const WEEK_MS: u64 = 7 * 24 * HOUR_MS;

/// agy binaries (by path) that answered `/usage` with a model turn: never asked again in this process.
static UNSUPPORTED: LazyLock<Mutex<HashSet<PathBuf>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

/// A pool's short name: "Gemini Models" → "Gemini", "Claude and GPT models" → "Claude/GPT".
pub(crate) fn short_group(group: &str) -> String {
    let trimmed = group.trim();
    let lower = trimmed.to_ascii_lowercase();
    let cut = lower
        .strip_suffix(" models")
        .map_or(trimmed, |_| &trimmed[..trimmed.len() - " models".len()]);
    let short = cut.replace(" and ", "/").replace(" And ", "/");
    if short.trim().is_empty() {
        trimmed.to_owned()
    } else {
        short.trim().to_owned()
    }
}

/// The id a pool's windows share: agy's bucket id without its window (`gemini-weekly` → `gemini`, `3p-5h` → `3p`).
fn pool_key(bucket_id: &str, group: &str) -> String {
    for suffix in ["-weekly", "-5h", "_weekly", "_5h"] {
        if let Some(stem) = bucket_id.strip_suffix(suffix)
            && !stem.is_empty()
        {
            return stem.to_ascii_lowercase();
        }
    }
    if !bucket_id.is_empty() {
        return bucket_id.to_ascii_lowercase();
    }
    group
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// One envelope line's quota pools as windows, in agy's order; `None` when the line is no `/usage` answer.
pub(crate) fn parse_envelope(value: &Value) -> Option<Vec<UsageWindow>> {
    if value.get("status").and_then(Value::as_str) != Some("SUCCESS") {
        return None;
    }
    let command = value.get("command")?;
    if command.get("name").and_then(Value::as_str) != Some("usage") {
        return None;
    }
    let groups = command.pointer("/data/groups")?.as_array()?;
    let mut windows = Vec::new();
    for group in groups {
        let Some(name) = group
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
        else {
            continue;
        };
        let short = short_group(name);
        for bucket in group
            .get("buckets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            // A disabled pool is unmetered: drawing it as unused would invent headroom.
            if bucket.get("disabled").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let Some(remaining) = bucket
                .get("remaining_fraction")
                .and_then(Value::as_f64)
                .filter(|value| value.is_finite())
            else {
                continue;
            };
            let (kind, length, prefix) = match bucket.get("window").and_then(Value::as_str) {
                Some("weekly") => (WindowKind::Weekly, Some(WEEK_MS), "7d"),
                Some("5h") => (WindowKind::FiveHour, Some(5 * HOUR_MS), "5h"),
                _ => (WindowKind::Other, None, "window"),
            };
            let bucket_id = bucket.get("id").and_then(Value::as_str).unwrap_or_default();
            let used = (1.0 - remaining).clamp(0.0, 1.0);
            let label = if kind == WindowKind::Other {
                bucket
                    .get("name")
                    .and_then(Value::as_str)
                    .map(|n| n.trim_end_matches("Limit Remaining").trim().to_owned())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            windows.push(UsageWindow {
                id: format!("{prefix}:{}", pool_key(bucket_id, name)),
                kind,
                label,
                used: Some(used),
                resets_at_ms: reset_ms(bucket.get("reset_time")),
                duration_ms: length,
                status: if used >= 1.0 {
                    WindowStatus::Exhausted
                } else {
                    WindowStatus::Ok
                },
                group: Some(short.clone()),
            });
        }
    }
    if !groups.is_empty() && windows.is_empty() {
        return None;
    }
    crate::usage::normalize::dedupe_windows(&mut windows);
    Some(windows)
}

fn envelopes(stdout: &str) -> impl Iterator<Item = Value> + '_ {
    stdout
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with('{'))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
}

/// The windows of agy's `/usage` output (log lines around the JSON envelope are allowed).
pub(crate) fn parse_stdout(stdout: &str) -> Option<Vec<UsageWindow>> {
    envelopes(stdout).find_map(|value| parse_envelope(&value))
}

/// Whether agy answered with a model turn instead of the command (an agy that does not know `/usage`).
pub(crate) fn ran_model_turn(stdout: &str) -> bool {
    envelopes(stdout).any(|value| {
        value
            .get("num_turns")
            .and_then(Value::as_f64)
            .is_some_and(|turns| turns > 0.0)
            && value.get("command").is_none()
    })
}

/// What agy's failing output says of the account.
pub(crate) fn classify_failure(stdout: &str, stderr: &str) -> Outcome {
    if stderr.contains("Authentication required. Please visit the URL") {
        // agy opened its browser sign-in: hold automatic reads until the person refreshes.
        return Outcome::Failed {
            message: "Sign in to Antigravity again to read its usage.".to_owned(),
            auth: true,
            retry_after_ms: Some(u64::MAX / 4),
        };
    }
    let text = format!("{stdout}\n{stderr}");
    for line in text.lines() {
        let Some(at) = line.find("AGY_ERROR:") else {
            continue;
        };
        let Ok(error) = serde_json::from_str::<Value>(line[at + "AGY_ERROR:".len()..].trim())
        else {
            continue;
        };
        let status = error
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_uppercase();
        let code = error
            .get("error_code")
            .and_then(Value::as_f64)
            .map(|c| c as u64);
        if status == "UNAUTHENTICATED" || code == Some(401) {
            return Outcome::signed_out("Sign in to Antigravity again to read its usage.");
        }
        if status == "PERMISSION_DENIED" || code == Some(403) {
            return Outcome::failed("This Antigravity account has no quota to read.");
        }
        if status == "RESOURCE_EXHAUSTED" || code == Some(429) {
            return Outcome::Failed {
                message: "Antigravity is limiting usage reads right now.".to_owned(),
                auth: false,
                retry_after_ms: Some(15 * 60 * 1000),
            };
        }
        if code.is_some_and(|code| (500..600).contains(&code)) {
            return Outcome::failed("Antigravity's server could not read usage right now.");
        }
    }
    let lower = text.to_ascii_lowercase();
    if [
        "not logged in",
        "not signed in",
        "not authenticated",
        "unauthenticated",
        "please sign in",
        "please log in",
        "no credentials",
        "authentication required",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
    {
        return Outcome::signed_out("Sign in to Antigravity again to read its usage.");
    }
    Outcome::failed("Antigravity did not report its usage.")
}

/// The reading of a successful `/usage`.
pub(crate) fn reading(windows: Vec<UsageWindow>, now: u64) -> Reading {
    Reading {
        provider: "antigravity".to_owned(),
        credential: None,
        plan: None,
        windows,
        fetched_at_ms: now,
        source: UsageSource::AntigravityCli,
        credits: None,
        active: false,
    }
}

/// Whether the account's agy has a stored sign-in to read with, without asking agy (which would open its browser).
async fn signed_in(env: &BTreeMap<String, String>) -> bool {
    let home = env.get("HOME").map(PathBuf::from).or_else(super::home_dir);
    let token_file = home.as_deref().is_some_and(|home| {
        home.join(".gemini")
            .join(crate::accounts::store::AGY_TOKEN)
            .is_file()
    });
    if token_file || env.contains_key("AGY_CLI_FORCE_FILE_TOKEN_STORAGE") {
        return token_file;
    }
    keychain_item_present().await
}

/// Whether agy's own Keychain item (`gemini` / `antigravity`) exists; its secret is not read.
#[cfg(target_os = "macos")]
async fn keychain_item_present() -> bool {
    let mut command = tokio::process::Command::new("/usr/bin/security");
    command
        .args(["find-generic-password", "-s", "gemini", "-a", "antigravity"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    matches!(
        tokio::time::timeout(std::time::Duration::from_secs(3), command.status()).await,
        Ok(Ok(status)) if status.success()
    )
}

#[cfg(not(target_os = "macos"))]
async fn keychain_item_present() -> bool {
    false
}

async fn run(binary: &Path, env: &BTreeMap<String, String>) -> Option<(bool, String, String)> {
    let spec = CliCommandSpec::new(
        binary.to_path_buf(),
        USAGE_ARGS.iter().map(|arg| (*arg).to_owned()).collect(),
        cfg!(windows),
    );
    let mut command = build_tokio_command(&spec, None, env, &["CLAUDECODE"]);
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(std::time::Duration::from_secs(30), command.output())
        .await
        .ok()?
        .ok()?;
    let cap =
        |bytes: &[u8]| String::from_utf8_lossy(&bytes[..bytes.len().min(512 * 1024)]).into_owned();
    Some((
        output.status.success(),
        cap(&output.stdout),
        cap(&output.stderr),
    ))
}

pub(crate) async fn read(target: &Target) -> Outcome {
    let Some(binary) = detect_cli(BackendId::ProviderCli(ProviderCliKind::Antigravity)).binary_path
    else {
        return Outcome::failed("The Antigravity CLI (agy) was not found on this computer.");
    };
    if UNSUPPORTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .contains(&binary)
    {
        return Outcome::failed("Update agy to read Antigravity usage.");
    }
    // The environment the account's sessions run with: an isolated account's home with agy's file token store
    // forced (no Keychain), nothing changed for this computer's own sign-in. agy's updater stays off meanwhile.
    let mut env = target.env.clone();
    env.insert("AGY_CLI_DISABLE_AUTO_UPDATE".to_owned(), "true".to_owned());
    crate::agent::backends::detect::with_login_shell_path(&mut env).await;
    if !signed_in(&env).await {
        return Outcome::signed_out("Sign in to Antigravity again to read its usage.");
    }
    let version =
        crate::agent::backends::antigravity::probe_agy_version(&binary, cfg!(windows), &env).await;
    if version.is_none_or(|found| found < MIN_VERSION) {
        return Outcome::failed("Update agy to 1.1.11 or later to read Antigravity usage.");
    }
    if env.contains_key("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
        && crate::agent::backends::antigravity::require_file_storage(version).is_err()
    {
        return Outcome::failed("Update agy to 1.5.21 or later to read this account's usage.");
    }
    let Some((_ok, stdout, stderr)) = run(&binary, &env).await else {
        return Outcome::failed("Antigravity did not answer in time.");
    };
    let now = crate::clock::now_ms();
    match parse_stdout(&stdout) {
        Some(windows) if windows.is_empty() => {
            Outcome::failed("Antigravity reported no quota for this account.")
        }
        Some(windows) => Outcome::Reading(reading(windows, now)),
        None if ran_model_turn(&stdout) => {
            UNSUPPORTED
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(binary);
            Outcome::failed("Update agy to read Antigravity usage.")
        }
        None => classify_failure(&stdout, &stderr),
    }
}
