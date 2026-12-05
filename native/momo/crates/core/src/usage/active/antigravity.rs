//! Antigravity usage: `agy usage --json` for a registered profile or `-p /usage` for a host sign-in. Its pools become
//! windows (Orca's `antigravity-usage-fetcher.ts`, `antigravity-usage-command.ts`, `antigravity-usage-response.ts`,
//! `antigravity-usage-error.ts` and `grouped-usage-pool.ts`, MIT; see `mod.rs`).
//!
//! agy answers `/usage` as a command from 1.1.11 on: no model turn, no quota spent. An older agy (or one that answers
//! with a conversation) is never asked again in this process. agy is only started with the account's sign-in in place,
//! so a read never opens agy's browser sign-in; if agy still asks for one, the account is not read again until the
//! person refreshes.
//!
//! An isolated account's sign-in lives in Momo's vault; a session writes it to the account home's token file for as
//! long as it runs (`materialize_antigravity_auth`, a counted lease). A read takes the same lease for as long as agy
//! runs, so it reads an account with no open session and a session closing meanwhile cannot remove the file under it;
//! the last holder writes back what agy refreshed and removes the file. This computer's own sign-in is read where agy
//! keeps it (the token file or, on macOS, its Keychain item).
//!
//! agy runs as a managed process tree (`spawn_managed_child`): stdout is read up to [`OUTPUT_CAP`] and drained past it,
//! stderr keeps a bounded tail, and on the deadline the whole tree (a Windows command wrapper's children too) is ended.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use serde_json::Value;
use tokio::io::AsyncReadExt as _;

use super::{Hold, Outcome, Target, reset_ms};
use crate::accounts::AccountRegistry;
use crate::agent::backends::detect::{
    CliCommandSpec, build_tokio_command, detect_cli, finish_cli_child, spawn_bounded_stderr,
    spawn_managed_child,
};
use crate::agent::types::{AgentError, BackendId, ProviderCliKind};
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
/// How long agy may take, its own `--print-timeout` included.
const RUN_BOUND: std::time::Duration = std::time::Duration::from_secs(30);
/// The most of agy's stdout kept (the `/usage` envelope is a few KiB).
pub(crate) const OUTPUT_CAP: usize = 512 * 1024;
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
        // agy opened its browser sign-in: no automatic read until the person signs in again and refreshes.
        return Outcome::Failed {
            message: "signed_out".to_owned(),
            auth: true,
            hold: Hold::UntilAsked,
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
            return Outcome::signed_out("signed_out");
        }
        if status == "PERMISSION_DENIED" || code == Some(403) {
            return Outcome::failed("no_quota");
        }
        if status == "RESOURCE_EXHAUSTED" || code == Some(429) {
            return Outcome::rate_limited();
        }
        if code.is_some_and(|code| (500..600).contains(&code)) {
            return Outcome::failed("server");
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
        return Outcome::signed_out("signed_out");
    }
    Outcome::failed("no_report")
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

/// Whether this computer's own agy has a stored sign-in to read with, without asking agy (which would open its
/// browser): its token file, else its Keychain item.
async fn host_signed_in() -> bool {
    let token_file = super::home_dir().is_some_and(|home| {
        home.join(".gemini")
            .join(crate::accounts::store::AGY_TOKEN)
            .is_file()
    });
    token_file || keychain_item_present().await
}

/// Whether `env` is an isolated account's (its own agy home, file token storage forced).
fn isolated(env: &BTreeMap<String, String>) -> bool {
    env.contains_key("ANTIGRAVITY_GEMINI_DIR")
        && env.contains_key("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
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

/// Reads `reader` to its end, keeping the first `cap` bytes and dropping the rest (so a chatty agy never fills the
/// pipe and never grows this process's memory).
pub(crate) async fn read_capped(
    mut reader: impl tokio::io::AsyncRead + Unpin,
    cap: usize,
) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = cap.saturating_sub(kept.len());
                kept.extend_from_slice(&buf[..n.min(room)]);
            }
        }
    }
    kept
}

/// Runs `agy -p /usage` as a managed process tree within `bound`: its stdout (capped) and stderr tail, or `None` when
/// it could not start or did not finish (the tree is then ended).
pub(crate) async fn run_bounded(
    spec: &CliCommandSpec,
    env: &BTreeMap<String, String>,
    bound: std::time::Duration,
) -> Option<(String, String)> {
    let mut command = build_tokio_command(spec, None, env, &["CLAUDECODE"]);
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let (mut child, mut tree) = spawn_managed_child(&mut command, "agy CLI").ok()?;
    let stderr_task = spawn_bounded_stderr(child.stderr.take());
    let deadline = tokio::time::Instant::now() + bound;
    let stdout = match child.stdout.take() {
        Some(out) => tokio::time::timeout_at(deadline, read_capped(out, OUTPUT_CAP))
            .await
            .ok(),
        None => Some(Vec::new()),
    };
    // The deadline also bounds the wait for agy (and anything it left holding its pipes) to exit.
    let (cancel, mut cancelled) = tokio::sync::oneshot::channel::<()>();
    let timer = tokio::spawn(async move {
        tokio::time::sleep_until(deadline).await;
        let _ = cancel.send(());
    });
    let (interrupted, _status, stderr) = finish_cli_child(
        &mut child,
        &mut tree,
        stderr_task,
        &mut cancelled,
        stdout.is_none(),
    )
    .await;
    timer.abort();
    if interrupted {
        return None;
    }
    Some((String::from_utf8_lossy(&stdout?).into_owned(), stderr))
}

/// The account's `agy` binary, then [`read_with`].
pub(crate) async fn read(registry: Arc<AccountRegistry>, target: &Target) -> Outcome {
    let Some(binary) = detect_cli(BackendId::ProviderCli(ProviderCliKind::Antigravity)).binary_path
    else {
        return Outcome::failed("agy_missing");
    };
    read_with(registry, target, &binary).await
}

/// Reads one account's usage with `binary`.
pub(crate) async fn read_with(
    registry: Arc<AccountRegistry>,
    target: &Target,
    binary: &Path,
) -> Outcome {
    if UNSUPPORTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .contains(binary)
    {
        return Outcome::failed("agy_update");
    }
    // Version and credential checks use the ordinary session environment. Disable agy's updater for this probe.
    let mut env = target.env.clone();
    env.insert("AGY_CLI_DISABLE_AUTO_UPDATE".to_owned(), "true".to_owned());
    crate::agent::backends::detect::with_host_tool_env(&mut env).await;
    let isolated = isolated(&env);
    if !isolated && !host_signed_in().await {
        return Outcome::signed_out("signed_out");
    }
    let version =
        crate::agent::backends::antigravity::probe_agy_version(binary, cfg!(windows), &env).await;
    if version.is_none_or(|found| found < MIN_VERSION) {
        return Outcome::failed("agy_update:1.1.11");
    }
    if isolated && version.is_none_or(|v| v < (1, 5, 22)) {
        return Outcome::failed("agy_update:1.5.22");
    }
    // Held until agy has exited: the token file stays for the read, and is gone after it unless a session holds it.
    let _lease = if isolated {
        match crate::agent::backends::antigravity::materialize_antigravity_auth(
            registry,
            &target.account_id,
            &env,
        ) {
            Ok(lease) => Some(lease),
            Err(AgentError::InvalidSpec { message }) if message.starts_with("Sign in") => {
                return Outcome::signed_out("signed_out");
            }
            Err(_) => return Outcome::failed("credential"),
        }
    } else {
        None
    };
    // Only this read-only subcommand lacks ACP's --gemini-dir (agy 1.5.25).
    // It never opens a session. Keep its private home out of the shared account environment.
    let args = if isolated {
        let Some(home) = Path::new(&env["ANTIGRAVITY_GEMINI_DIR"]).parent() else {
            return Outcome::failed("credential");
        };
        let home = home.to_string_lossy().into_owned();
        env.insert("HOME".into(), home.clone());
        env.insert("USERPROFILE".into(), home);
        vec!["usage".into(), "--json".into()]
    } else {
        USAGE_ARGS.iter().map(|arg| (*arg).to_owned()).collect()
    };
    let spec = CliCommandSpec::new(binary.to_path_buf(), args, cfg!(windows));
    let Some((stdout, stderr)) = run_bounded(&spec, &env, RUN_BOUND).await else {
        return Outcome::failed("timeout");
    };
    let now = crate::clock::now_ms();
    match parse_stdout(&stdout) {
        Some(windows) if windows.is_empty() => Outcome::failed("no_quota"),
        Some(windows) => Outcome::Reading(reading(windows, now)),
        None if ran_model_turn(&stdout) => {
            UNSUPPORTED
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(binary.to_path_buf());
            Outcome::failed("agy_update")
        }
        None => classify_failure(&stdout, &stderr),
    }
}
