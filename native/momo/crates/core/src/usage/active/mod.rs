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
//! run with, file token storage forced, holding the same credential lease a session holds), or writes a token anywhere
//! else: a token lives in this process's memory for the one request and never reaches a log, an error or the book.
//! The HTTP reads go through the proxy Momo's own network setting names (`proxyUrl`), read at each request.
//!
//! A failure's message is a stable code (`unreachable`, `http:503`, …) the renderer words in the person's language
//! (`usageView.failure.*`).

pub(crate) mod antigravity;
pub(crate) mod claude;
pub(crate) mod claude_oauth;
pub(crate) mod codex;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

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

/// One account to read: its id, its CLI, the environment its sessions run with (the isolated home's variables,
/// empty for an account on this computer's own sign-in) and the `<userData>` whose settings (the proxy) apply.
#[derive(Clone)]
pub(crate) struct Target {
    pub account_id: String,
    pub cli: ProviderCliKind,
    pub env: BTreeMap<String, String>,
    pub user_data: PathBuf,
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

/// How long a failed account is left alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hold {
    /// Read again on the usual pace.
    None,
    /// The provider is limiting reads: no read, the person's refresh included, for this many ms.
    RateLimited(u64),
    /// Only the person can fix it (agy asked for its browser sign-in): no automatic read, but the person's refresh
    /// (after signing in again) reads it at once.
    UntilAsked,
}

/// What one read found.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Outcome {
    /// The account's windows and plan.
    Reading(Reading),
    /// The read failed; `auth` when the sign-in is gone and only signing in again brings usage back. `message` is a
    /// failure code (see the module doc); `hold` says when it is read again.
    Failed {
        message: String,
        auth: bool,
        hold: Hold,
    },
    /// Nothing to measure (an API-key login, no CLI for this account): the entry stays as it was.
    Skipped,
}

impl Outcome {
    pub(crate) fn failed(message: impl Into<String>) -> Self {
        Self::Failed {
            message: message.into(),
            auth: false,
            hold: Hold::None,
        }
    }

    pub(crate) fn rate_limited() -> Self {
        Self::Failed {
            message: "rate_limited".to_owned(),
            auth: false,
            hold: Hold::RateLimited(RATE_LIMIT_HOLD_MS),
        }
    }

    pub(crate) fn signed_out(message: impl Into<String>) -> Self {
        Self::Failed {
            message: message.into(),
            auth: true,
            hold: Hold::None,
        }
    }
}

/// How long a provider that answered 429 is left alone.
const RATE_LIMIT_HOLD_MS: u64 = 15 * 60 * 1000;
/// Base and ceiling for exponential backoff on consecutive transient usage read failures (1m -> 2m -> 4m -> 8m -> 15m).
const TRANSIENT_BACKOFF_BASE_MS: u64 = 60 * 1000;
const TRANSIENT_BACKOFF_MAX_MS: u64 = 15 * 60 * 1000;

/// Exponential backoff delay for consecutive transient read failures (1-based count).
pub(crate) fn transient_backoff_ms(failures: u32) -> u64 {
    if failures == 0 {
        return AUTO_EVERY_MS;
    }
    let shift = failures.saturating_sub(1).min(4);
    TRANSIENT_BACKOFF_BASE_MS
        .saturating_mul(1u64 << shift)
        .min(TRANSIENT_BACKOFF_MAX_MS)
}

/// When each account (of each `<userData>`) was last read, and when it may be read again on its own.
#[derive(Default)]
struct Pace {
    last: HashMap<(PathBuf, String), u64>,
    /// A provider's rate limit: binding on every read until then.
    hold_until: HashMap<(PathBuf, String), u64>,
    /// Waiting for the person (`Hold::UntilAsked`).
    asked: HashSet<(PathBuf, String)>,
    /// Consecutive transient failure count per account (for exponential backoff, reset on success).
    transient_failures: HashMap<(PathBuf, String), u32>,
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
    /// Accounts whose usage the person turned off: never read (with those this computer's `usagePopover.hidden`
    /// names, see [`turned_off`]).
    #[serde(default)]
    pub exclude: Vec<String>,
}

/// The accounts whose usage the person turned off on this computer (pref `usagePopover`, `hidden`), read at each
/// refresh so turning one off in any window holds for every window's next read.
pub(crate) fn turned_off(user_data: &Path) -> Vec<String> {
    let prefs = user_data.join("prefs.json");
    crate::prefs::get(&prefs.to_string_lossy(), "usagePopover")
        .ok()
        .flatten()
        .and_then(|popover| popover.get("hidden").and_then(Value::as_array).cloned())
        .map(|ids| {
            ids.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The accounts a refresh reads: enabled, registered CLI accounts of a provider with a usage reader, whose sign-in is
/// not already known to be gone, unless `signed_out` (the person's refresh, after signing in again: a reading brings
/// the account back).
pub(crate) fn targets(
    registry: &AccountRegistry,
    exclude: &[String],
    signed_out: bool,
) -> Vec<Target> {
    let Ok(list) = registry.list() else {
        return Vec::new();
    };
    list.accounts
        .into_iter()
        .filter(|account| account.enabled && account.kind == AccountRuntimeKind::ProviderCli)
        .filter(|account| signed_out || account.status != AccountStatus::NeedsAuth)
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
                user_data: registry.user_data().to_path_buf(),
            })
        })
        .collect()
}

/// Whether `target` is due: past any provider rate limit, and then either waiting for the person and asked now, or
/// never read, or read longer ago than the pace allows.
fn due(user_data: &Path, target: &Target, force: bool, now: u64) -> bool {
    let key = (user_data.to_path_buf(), target.account_id.clone());
    let pace = pace();
    if pace.hold_until.get(&key).is_some_and(|until| *until > now) {
        return false;
    }
    if pace.asked.contains(&key) {
        // Signed in again and pressed refresh: read now, however recent the failed read was.
        return force;
    }
    let every = if force {
        FORCED_EVERY_MS
    } else {
        let failures = pace.transient_failures.get(&key).copied().unwrap_or(0);
        transient_backoff_ms(failures)
    };
    pace.last
        .get(&key)
        .is_none_or(|last| now.saturating_sub(*last) >= every)
}

#[cfg(test)]
fn mark(user_data: &Path, account_id: &str, now: u64, hold: Hold) {
    mark_with_transient(user_data, account_id, now, hold, false);
}

fn mark_with_transient(
    user_data: &Path,
    account_id: &str,
    now: u64,
    hold: Hold,
    transient_failure: bool,
) {
    let key = (user_data.to_path_buf(), account_id.to_owned());
    let mut pace = pace();
    pace.last.insert(key.clone(), now);
    pace.hold_until.remove(&key);
    pace.asked.remove(&key);
    if transient_failure {
        let count = pace.transient_failures.entry(key.clone()).or_insert(0);
        *count = count.saturating_add(1);
    } else {
        pace.transient_failures.remove(&key);
    }
    match hold {
        Hold::None => {}
        Hold::RateLimited(ms) => {
            pace.hold_until.insert(key, now.saturating_add(ms));
        }
        Hold::UntilAsked => {
            pace.asked.insert(key);
        }
    }
}

/// Records one outcome in the book. A reading with a plan also names the plan on the account (Settings › Accounts). The
/// account's status follows what the provider said of its sign-in: refused, it is `NeedsAuth` (its badge and every
/// selection skip it); read again, it is ready.
pub(crate) fn apply(
    registry: &AccountRegistry,
    book: &UsageBook,
    target: &Target,
    outcome: Outcome,
    now: u64,
) {
    match outcome {
        Outcome::Reading(reading) => {
            registry.record_sign_in(&target.account_id, true);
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
            if auth {
                registry.record_sign_in(&target.account_id, false);
            }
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
    let mut exclude = options.exclude.clone();
    exclude.extend(turned_off(&user_data));
    let due_targets: Vec<Target> = targets(registry, &exclude, options.force)
        .into_iter()
        .filter(|target| due(&user_data, target, options.force, now))
        .collect();
    let mut tasks = tokio::task::JoinSet::new();
    for target in due_targets.iter().cloned() {
        let reading = read(target.clone());
        tasks.spawn(async move {
            let outcome = tokio::time::timeout(READ_BOUND, reading)
                .await
                .unwrap_or_else(|_| Outcome::failed("timeout"));
            (target, outcome)
        });
    }
    let mut read_count = 0;
    while let Some(joined) = tasks.join_next().await {
        let Ok((target, outcome)) = joined else {
            continue;
        };
        let (hold, transient_failure) = match &outcome {
            Outcome::Failed {
                hold, auth: false, ..
            } => (*hold, matches!(hold, Hold::None)),
            Outcome::Failed { hold, .. } => (*hold, false),
            _ => (Hold::None, false),
        };
        let at = crate::clock::now_ms();
        mark_with_transient(&user_data, &target.account_id, at, hold, transient_failure);
        apply(registry, book, &target, outcome, at);
        read_count += 1;
    }
    read_count
}

/// The production read of one account (`registry` lends an isolated Antigravity account its credential).
pub(crate) async fn read(registry: Arc<AccountRegistry>, target: Target) -> Outcome {
    match target.cli {
        ProviderCliKind::ClaudeCode => claude::read(&target).await,
        ProviderCliKind::Codex => codex::read(&target).await,
        ProviderCliKind::Antigravity => antigravity::read(registry, &target).await,
        ProviderCliKind::GenericPty => Outcome::Skipped,
    }
}

/// `usage:refresh`'s read: every due account of `registry`, recorded in `book`.
pub(crate) async fn refresh(
    registry: &Arc<AccountRegistry>,
    book: &UsageBook,
    options: &RefreshOptions,
) -> usize {
    refresh_with(registry, book, options, |target| {
        read(Arc::clone(registry), target)
    })
    .await
}

/// The proxy a request to `url` takes: Momo's own network setting (`proxyUrl` in `<userData>/prefs.json`, read now so
/// a change applies to the next read), else the inherited environment's, else the system's for `url`.
pub(crate) async fn proxy_for(user_data: &Path, url: &str) -> Option<String> {
    let prefs = user_data.join("prefs.json");
    let setting = crate::prefs::get(&prefs.to_string_lossy(), "proxyUrl")
        .ok()
        .flatten()
        .unwrap_or(Value::Null);
    crate::proxy::pick(&setting, |name| std::env::var(name).ok(), async {
        let url = url.to_owned();
        tokio::task::spawn_blocking(move || momo_sysproxy::resolve(&url))
            .await
            .ok()
    })
    .await
    .url
}

/// A GET of `url` with `headers`, bounded, through the proxy [`proxy_for`] picks. Answers the status and body; the
/// request's headers never leave this function.
pub(crate) async fn get_json(
    user_data: &Path,
    url: &str,
    headers: &[(&'static str, &str)],
) -> Result<(u16, Vec<u8>), String> {
    let proxy = proxy_for(user_data, url).await;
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
