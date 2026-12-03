//! The core's own usage reads (`usage:refresh`): for every enabled registered Claude Code, Codex and Antigravity
//! account, one read of that provider's quota with the account's own sign-in, recorded in the book beside what the
//! passive feeders (a turn's `rate_limit_event`, Codex's rate-limit notifications, stock's reports) record. It needs no
//! tab: the status bar, the popover's refresh and Settings › Accounts read it on a host with no OMP tab at all.
//!
//! How each provider is read follows Orca's usage readers (https://github.com/stablyai/orca, MIT, commit
//! 4db0a2f44aebac539ffb4d351a8a7ae159f41ca4, `src/main/rate-limits/providers/{claude,codex,antigravity}`):
//! - Claude: the OAuth access token Claude Code stored for the account (macOS Keychain item `Claude Code-credentials`,
//!   scoped by the account's `CLAUDE_CONFIG_DIR`, else `<config dir>/.credentials.json`) against
//!   `api.anthropic.com/api/oauth/usage` ([`claude`]);
//! - Codex: the ChatGPT access token in the account's `auth.json` against `chatgpt.com/backend-api/wham/usage`
//!   ([`codex`]);
//! - Antigravity: `agy -p /usage --output-format json` in the account's environment ([`antigravity`]).
//!
//! Nothing here refreshes a sign-in (only the provider's own CLI does, when the person runs it), changes `HOME` or
//! `USERPROFILE` of the reading process (an isolated Antigravity account's `agy` runs with the environment its sessions
//! run with, file token storage forced), or writes a token anywhere: a token lives in this process's memory for the one
//! request and never reaches a log, an error or the book.

pub(crate) mod antigravity;
pub(crate) mod claude;
pub(crate) mod codex;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use serde_json::Value;

use super::book::UsageBook;
use super::model::Reading;
use crate::accounts::{AccountRegistry, AccountRuntimeKind, AccountStatus};
use crate::agent::types::{BackendId, ProviderCliKind};

/// A refresh nobody asked for (the overview's loop) reads an account at most this often.
const AUTO_EVERY_MS: u64 = 5 * 60 * 1000;
/// A refresh the person asked for skips an account read this recently (a double click).
const FORCED_EVERY_MS: u64 = 10 * 1000;
/// How long one provider read may take, the CLI's own deadline included.
pub(crate) const READ_BOUND: std::time::Duration = std::time::Duration::from_secs(35);

/// One account to read: its id, its CLI and the environment its sessions run with (the isolated home's variables,
/// empty for an account on this computer's own sign-in).
#[derive(Clone)]
pub(crate) struct Target {
    pub account_id: String,
    pub cli: ProviderCliKind,
    pub env: BTreeMap<String, String>,
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Target")
            .field("account_id", &self.account_id)
            .field("cli", &self.cli)
            .field("env_keys", &self.env.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// What one read found.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Outcome {
    /// The account's windows and plan.
    Reading(Reading),
    /// The read failed; `auth` when the sign-in is gone and only signing in again brings usage back. `retry_after_ms`
    /// holds the next automatic read back (a provider's rate limit).
    Failed {
        message: String,
        auth: bool,
        retry_after_ms: Option<u64>,
    },
    /// Nothing to measure (an API-key login, no CLI for this account): the entry stays as it was.
    Skipped,
}

impl Outcome {
    pub(crate) fn failed(message: impl Into<String>) -> Self {
        Self::Failed {
            message: message.into(),
            auth: false,
            retry_after_ms: None,
        }
    }

    pub(crate) fn signed_out(message: impl Into<String>) -> Self {
        Self::Failed {
            message: message.into(),
            auth: true,
            retry_after_ms: None,
        }
    }
}

/// When each account (of each `<userData>`) was last read, and when it may be read again on its own.
#[derive(Default)]
struct Pace {
    last: HashMap<(PathBuf, String), u64>,
    hold_until: HashMap<(PathBuf, String), u64>,
}

static PACE: LazyLock<Mutex<Pace>> = LazyLock::new(|| Mutex::new(Pace::default()));
/// One refresh at a time: a second one waits and then finds the accounts just read.
static RUNNING: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

fn pace() -> std::sync::MutexGuard<'static, Pace> {
    PACE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What `usage:refresh` was asked.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RefreshOptions {
    /// The person pressed refresh: read every account not read in the last seconds, a provider's hold aside.
    #[serde(default)]
    pub force: bool,
    /// Accounts whose usage the person turned off: never read.
    #[serde(default)]
    pub exclude: Vec<String>,
}

/// The accounts a refresh reads: enabled, registered CLI accounts of a provider with a usage reader, whose sign-in is
/// not already known to be gone.
pub(crate) fn targets(registry: &AccountRegistry, exclude: &[String]) -> Vec<Target> {
    let Ok(list) = registry.list() else {
        return Vec::new();
    };
    list.accounts
        .into_iter()
        .filter(|account| account.enabled && account.kind == AccountRuntimeKind::ProviderCli)
        .filter(|account| account.status != AccountStatus::NeedsAuth)
        .filter(|account| !exclude.contains(&account.id))
        .filter_map(|account| {
            let BackendId::ProviderCli(cli) = account.backend else {
                return None;
            };
            if !matches!(
                cli,
                ProviderCliKind::ClaudeCode | ProviderCliKind::Codex | ProviderCliKind::Antigravity
            ) {
                return None;
            }
            // The environment its sessions get: an isolated account's home, nothing for this computer's sign-in.
            let env = registry.resolve_session(&account.id).ok()?.isolated_env;
            Some(Target {
                account_id: account.id,
                cli,
                env,
            })
        })
        .collect()
}

/// Whether `target` is due: never read, read longer ago than the pace allows, and past any provider hold.
fn due(user_data: &Path, target: &Target, force: bool, now: u64) -> bool {
    let key = (user_data.to_path_buf(), target.account_id.clone());
    let pace = pace();
    if pace.hold_until.get(&key).is_some_and(|until| *until > now) {
        return false;
    }
    let every = if force {
        FORCED_EVERY_MS
    } else {
        AUTO_EVERY_MS
    };
    pace.last
        .get(&key)
        .is_none_or(|last| now.saturating_sub(*last) >= every)
}

fn mark(user_data: &Path, account_id: &str, now: u64, hold_ms: Option<u64>) {
    let key = (user_data.to_path_buf(), account_id.to_owned());
    let mut pace = pace();
    pace.last.insert(key.clone(), now);
    match hold_ms {
        Some(ms) => pace.hold_until.insert(key, now.saturating_add(ms)),
        None => pace.hold_until.remove(&key),
    };
}

/// Records one outcome in the book. A reading with a plan also names the plan on the account (Settings › Accounts).
pub(crate) fn apply(
    registry: &AccountRegistry,
    book: &UsageBook,
    target: &Target,
    outcome: Outcome,
    now: u64,
) {
    match outcome {
        Outcome::Reading(reading) => {
            if let Some(plan_tier) = reading
                .plan
                .as_ref()
                .and_then(super::normalize::account_tier)
            {
                registry.merge_identity(
                    &target.account_id,
                    target.cli,
                    crate::accounts::AccountIdentity {
                        plan_tier: Some(plan_tier),
                        ..Default::default()
                    },
                    |_, _| true,
                );
            }
            book.record_reading(&target.account_id, reading, now);
        }
        Outcome::Failed { message, auth, .. } => {
            book.record_failure(&target.account_id, &message, auth, now);
        }
        Outcome::Skipped => {}
    }
}

/// Reads every due account with `read` (each in its own task, all at once) and records what each found. Answers how
/// many accounts were read.
pub(crate) async fn refresh_with<F, Fut>(
    registry: &AccountRegistry,
    book: &UsageBook,
    options: &RefreshOptions,
    read: F,
) -> usize
where
    F: Fn(Target) -> Fut,
    Fut: Future<Output = Outcome> + Send + 'static,
{
    let _one = RUNNING.lock().await;
    let user_data = registry.user_data().to_path_buf();
    let now = crate::clock::now_ms();
    let due_targets: Vec<Target> = targets(registry, &options.exclude)
        .into_iter()
        .filter(|target| due(&user_data, target, options.force, now))
        .collect();
    let mut tasks = tokio::task::JoinSet::new();
    for target in due_targets.iter().cloned() {
        let reading = read(target.clone());
        tasks.spawn(async move {
            let outcome = tokio::time::timeout(READ_BOUND, reading)
                .await
                .unwrap_or_else(|_| Outcome::failed("The usage read did not answer in time."));
            (target, outcome)
        });
    }
    let mut read_count = 0;
    while let Some(joined) = tasks.join_next().await {
        let Ok((target, outcome)) = joined else {
            continue;
        };
        let hold = match &outcome {
            Outcome::Failed { retry_after_ms, .. } => *retry_after_ms,
            _ => None,
        };
        let at = crate::clock::now_ms();
        mark(&user_data, &target.account_id, at, hold);
        apply(registry, book, &target, outcome, at);
        read_count += 1;
    }
    read_count
}

/// The production read of one account.
pub(crate) async fn read(target: Target) -> Outcome {
    match target.cli {
        ProviderCliKind::ClaudeCode => claude::read(&target).await,
        ProviderCliKind::Codex => codex::read(&target).await,
        ProviderCliKind::Antigravity => antigravity::read(&target).await,
        ProviderCliKind::GenericPty => Outcome::Skipped,
    }
}

/// `usage:refresh`'s read: every due account of `registry`, recorded in `book`.
pub(crate) async fn refresh(
    registry: &AccountRegistry,
    book: &UsageBook,
    options: &RefreshOptions,
) -> usize {
    refresh_with(registry, book, options, read).await
}

/// A GET of `url` with `headers`, bounded, through the proxy this computer would use for it. Answers the status and
/// body; the request's headers never leave this function.
pub(crate) async fn get_json(
    url: &str,
    headers: &[(&'static str, &str)],
) -> Result<(u16, Vec<u8>), String> {
    let proxy = crate::proxy::pick(&Value::Null, |name| std::env::var(name).ok(), async {
        let url = url.to_owned();
        tokio::task::spawn_blocking(move || momo_sysproxy::resolve(&url))
            .await
            .ok()
    })
    .await
    .url;
    let request = crate::http::Request {
        url,
        headers,
        body: None,
        proxy: proxy.as_deref(),
    };
    match tokio::time::timeout(
        std::time::Duration::from_secs(15),
        crate::http::send(request),
    )
    .await
    {
        Ok(Ok(answer)) => Ok((answer.status, answer.body)),
        Ok(Err(failure)) => Err(format!("{failure:?}")),
        Err(_) => Err("timeout".to_owned()),
    }
}

/// The user's home folder as this process knows it (never changed here).
pub(crate) fn home_dir() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// An epoch ms from an ISO time or a seconds/ms number; `None` for none or the epoch itself (agy's "no reset").
pub(crate) fn reset_ms(value: Option<&Value>) -> Option<u64> {
    let ms = match value? {
        Value::Number(number) => {
            let raw = number.as_f64()?;
            if raw < 1e11 { raw * 1000.0 } else { raw }
        }
        Value::String(text) => {
            let trimmed = text.trim();
            match trimmed.parse::<f64>() {
                Ok(raw) if raw < 1e11 => raw * 1000.0,
                Ok(raw) => raw,
                Err(_) => crate::agentctl::journal::items::parse_iso(trimmed)?,
            }
        }
        _ => return None,
    };
    (ms.is_finite() && ms > 86_400_000.0).then(|| ms.round() as u64)
}
