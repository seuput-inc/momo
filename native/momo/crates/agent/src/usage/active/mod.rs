//! The core's own usage reads (`usage:refresh`): for every enabled registered OMP, Claude Code, Codex and Antigravity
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

pub mod antigravity;
pub mod claude;
pub mod claude_oauth;
pub mod codex;
pub mod codex_oauth;
pub mod oauth;
mod omp;
#[cfg(test)]
mod tests;

use crate::relock::Relock;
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
pub const READ_BOUND: std::time::Duration = std::time::Duration::from_secs(35);

/// One account to read: its id, its backend, the environment its sessions run with (the isolated home's variables,
/// empty for an account on this computer's own sign-in) and the `<userData>` whose settings (the proxy) apply.
#[derive(Clone)]
pub struct Target {
    pub account_id: String,
    pub backend: BackendId,
    pub env: BTreeMap<String, String>,
    pub user_data: PathBuf,
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Target")
            .field("account_id", &self.account_id)
            .field("backend", &self.backend)
            .field("env_keys", &self.env.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// How long a failed account is left alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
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
pub enum Outcome {
    /// The account's windows and plan.
    Reading(Reading),
    /// One OMP profile can hold several provider sign-ins.
    Stock { readings: Vec<Reading>, hold: Hold },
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
    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed {
            message: message.into(),
            auth: false,
            hold: Hold::None,
        }
    }

    pub fn rate_limited() -> Self {
        Self::rate_limited_for(None)
    }

    pub fn rate_limited_for(retry_after_ms: Option<u64>) -> Self {
        Self::Failed {
            message: "rate_limited".to_owned(),
            auth: false,
            hold: Hold::RateLimited(retry_after_ms.unwrap_or(RATE_LIMIT_HOLD_MS)),
        }
    }

    pub fn signed_out(message: impl Into<String>) -> Self {
        Self::Failed {
            message: message.into(),
            auth: true,
            hold: Hold::None,
        }
    }
}

/// Default hold when a provider answers 429 without a `Retry-After` header.
const RATE_LIMIT_HOLD_MS: u64 = 15 * 60 * 1000;
/// Lower bound for a `Retry-After` hold so tiny/zero values cannot spin tight loops.
const RETRY_AFTER_MIN_MS: u64 = 10 * 1000;
/// Upper bound for a `Retry-After` hold so a bogus far-future date cannot stall forever.
const RETRY_AFTER_MAX_MS: u64 = 60 * 60 * 1000;
/// Base and ceiling for exponential backoff on consecutive transient usage read failures (1m -> 2m -> 4m -> 8m -> 15m).
const TRANSIENT_BACKOFF_BASE_MS: u64 = 60 * 1000;
const TRANSIENT_BACKOFF_MAX_MS: u64 = 15 * 60 * 1000;

/// Exponential backoff delay for consecutive transient read failures (1-based count).
pub fn transient_backoff_ms(failures: u32) -> u64 {
    if failures == 0 {
        return AUTO_EVERY_MS;
    }
    let shift = failures.saturating_sub(1).min(4);
    TRANSIENT_BACKOFF_BASE_MS
        .saturating_mul(1u64 << shift)
        .min(TRANSIENT_BACKOFF_MAX_MS)
}

/// Applies bounded ±15% jitter to [`transient_backoff_ms`] so multiple failing accounts do not
/// synchronize retries into a thundering herd.
pub fn transient_backoff_jittered_ms(failures: u32, account_id: &str, now_ms: u64) -> u64 {
    let base = transient_backoff_ms(failures);
    if failures == 0 {
        return base;
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325 ^ u64::from(failures) ^ (now_ms / 1000);
    for byte in account_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    // Map hash into [850, 1150] permille (0.85x .. 1.15x).
    let factor_permille = 850 + (hash % 301);
    base.saturating_mul(factor_permille) / 1000
}

/// Parses an HTTP `Retry-After` header (delta-seconds or RFC 7231 IMF-fixdate) into a bounded
/// hold duration in milliseconds (`[10s, 60m]`).
pub fn parse_retry_after_ms(header: Option<&str>, now_ms: u64) -> Option<u64> {
    let raw = header?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(secs) = raw.parse::<f64>()
        && secs.is_finite()
        && secs >= 0.0
    {
        let ms = (secs * 1000.0).round() as u64;
        return Some(ms.clamp(RETRY_AFTER_MIN_MS, RETRY_AFTER_MAX_MS));
    }
    let target_ms = parse_http_date_ms(raw)?;
    let delta = target_ms.saturating_sub(now_ms);
    Some(delta.clamp(RETRY_AFTER_MIN_MS, RETRY_AFTER_MAX_MS))
}

/// Parses an RFC 7231 IMF-fixdate (`"Mon, 07 Dec 2026 15:45:00 GMT"`) into Unix epoch ms.
fn parse_http_date_ms(raw: &str) -> Option<u64> {
    // Strip optional leading weekday ("Mon, ").
    let rest = raw.split_once(',').map_or(raw, |(_, after)| after).trim();
    let parts: Vec<&str> = rest.split_whitespace().collect();
    if parts.len() < 4 {
        return None;
    }
    let day: u32 = parts[0].parse().ok()?;
    let month: u32 = match parts[1].to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let year: i64 = parts[2].parse().ok()?;
    let mut hms = parts[3].split(':');
    let hour: u64 = hms.next()?.parse().ok()?;
    let min: u64 = hms.next()?.parse().ok()?;
    let sec: u64 = hms.next()?.parse().ok()?;
    if !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 || year < 1970 {
        return None;
    }
    // Howard Hinnant's civil-to-days algorithm (UTC epoch 1970-01-01 = day 0).
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    if days < 0 {
        return None;
    }
    let secs = (days as u64)
        .checked_mul(86_400)?
        .checked_add(hour * 3_600 + min * 60 + sec)?;
    secs.checked_mul(1000)
}

/// When each account (of each `<userData>`) was last read, and when it may be read again on its own.
#[derive(Default)]
struct Pace {
    last: HashMap<(PathBuf, String), u64>,
    /// A provider's rate limit: binding on every read until then.
    hold_until: HashMap<(PathBuf, String), u64>,
    /// Jittered exponential backoff deadline after consecutive transient failures (non-forced reads).
    backoff_until: HashMap<(PathBuf, String), u64>,
    /// Waiting for the person (`Hold::UntilAsked`).
    asked: HashSet<(PathBuf, String)>,
    /// Consecutive transient failure count per account (for exponential backoff, reset on success).
    transient_failures: HashMap<(PathBuf, String), u32>,
}

type AccountKey = (PathBuf, String);
type InFlightMap = HashMap<AccountKey, tokio::sync::watch::Receiver<bool>>;

static PACE: LazyLock<Mutex<Pace>> = LazyLock::new(|| Mutex::new(Pace::default()));
/// Per-account single-flight table: concurrent refreshes for the same `(user_data, account_id)`
/// coalesce onto the one in-flight read instead of firing duplicate HTTP/CLI requests.
static IN_FLIGHT: LazyLock<Mutex<InFlightMap>> = LazyLock::new(|| Mutex::new(HashMap::new()));

struct InFlightGuard {
    key: (PathBuf, String),
    tx: tokio::sync::watch::Sender<bool>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let _ = self.tx.send(true);
        IN_FLIGHT.relock().remove(&self.key);
    }
}

/// Clears any rate-limit hold, backoff, or `UntilAsked` wait for `account_id` (e.g. after a
/// successful re-authentication, verification, or live turn).
pub fn clear_account_pace(user_data: &Path, account_id: &str) {
    let key = (user_data.to_path_buf(), account_id.to_owned());
    let mut pace = pace();
    pace.hold_until.remove(&key);
    pace.backoff_until.remove(&key);
    pace.asked.remove(&key);
    pace.transient_failures.remove(&key);
}

fn pace() -> std::sync::MutexGuard<'static, Pace> {
    PACE.relock()
}

/// What `usage:refresh` was asked.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshOptions {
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
pub fn turned_off(user_data: &Path) -> Vec<String> {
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

/// Cheap local-only check (no network, no CLI spawn) for whether an account previously marked
/// `NeedsAuth` has freshly written, usable credentials on disk from an external CLI sign-in.
fn external_credentials_refreshed(
    cli: ProviderCliKind,
    env: &BTreeMap<String, String>,
    updated_at_ms: u64,
    now_ms: u64,
) -> bool {
    let mtime_newer = |path: &Path| -> bool {
        std::fs::symlink_metadata(path)
            .ok()
            .filter(|m| m.is_file())
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .is_some_and(|mtime| mtime > updated_at_ms)
    };
    match cli {
        ProviderCliKind::ClaudeCode => {
            let dir = env
                .get("CLAUDE_CONFIG_DIR")
                .filter(|d| !d.is_empty())
                .map(Path::new);
            let Some(path) = claude_oauth::credentials_file_path(dir) else {
                return false;
            };
            mtime_newer(&path)
                && claude_oauth::read_raw_file(&path)
                    .is_some_and(|raw| raw.credentials.usable(now_ms))
        }
        ProviderCliKind::Codex => {
            let dir = env
                .get("CODEX_HOME")
                .filter(|d| !d.is_empty())
                .map(Path::new);
            let Some(path) = codex_oauth::auth_file_path(dir) else {
                return false;
            };
            mtime_newer(&path)
                && codex_oauth::read_raw_file(&path).is_some_and(|raw| raw.usable(now_ms))
        }
        ProviderCliKind::Antigravity => {
            let path = env
                .get("ANTIGRAVITY_GEMINI_DIR")
                .filter(|d| !d.is_empty())
                .map(|d| PathBuf::from(d).join(crate::accounts::store::AGY_TOKEN))
                .or_else(|| {
                    home_dir().map(|h| h.join(".gemini").join(crate::accounts::store::AGY_TOKEN))
                });
            path.as_deref().is_some_and(|p| {
                mtime_newer(p) && crate::accounts::store::read_agy_token(p).is_some()
            })
        }
        ProviderCliKind::GenericPty => false,
    }
}

/// The accounts a refresh reads: enabled, registered OMP or CLI accounts of a provider with a usage reader, whose sign-in is
/// not already known to be gone, unless `signed_out` (the person's refresh, after signing in again: a reading brings
/// the account back) or newer usable credentials appeared on disk from an external CLI sign-in.
pub fn targets(registry: &AccountRegistry, exclude: &[String], signed_out: bool) -> Vec<Target> {
    let Ok(list) = registry.list() else {
        return Vec::new();
    };
    let now_ms = crate::clock::now_ms();
    list.accounts
        .into_iter()
        .filter(|account| account.enabled)
        .filter(|account| !exclude.contains(&account.id))
        .filter_map(|account| {
            match (account.kind, account.backend) {
                (AccountRuntimeKind::Omp, BackendId::Omp)
                | (
                    AccountRuntimeKind::ProviderCli,
                    BackendId::ProviderCli(
                        ProviderCliKind::ClaudeCode
                        | ProviderCliKind::Codex
                        | ProviderCliKind::Antigravity,
                    ),
                ) => {}
                _ => return None,
            }
            let env = registry.resolve_session(&account.id).ok()?.isolated_env;
            if !signed_out && account.status == AccountStatus::NeedsAuth {
                let BackendId::ProviderCli(cli) = account.backend else {
                    return None;
                };
                if !external_credentials_refreshed(cli, &env, account.updated_at_ms, now_ms) {
                    return None;
                }
                clear_account_pace(registry.user_data(), &account.id);
            }
            Some(Target {
                account_id: account.id,
                backend: account.backend,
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
    if !force
        && pace
            .backoff_until
            .get(&key)
            .is_some_and(|until| *until > now)
    {
        return false;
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
    pace.backoff_until.remove(&key);
    pace.asked.remove(&key);
    if transient_failure {
        let count = pace.transient_failures.entry(key.clone()).or_insert(0);
        *count = count.saturating_add(1);
        let delay = transient_backoff_jittered_ms(*count, account_id, now);
        pace.backoff_until
            .insert(key.clone(), now.saturating_add(delay));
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
pub fn apply(
    registry: &AccountRegistry,
    book: &UsageBook,
    target: &Target,
    outcome: Outcome,
    now: u64,
) {
    match outcome {
        Outcome::Stock { readings, .. } => {
            if readings.is_empty() {
                // A successful snapshot with no usage endpoint retires an
                // old no_report without fabricating quota or a sign-in.
                book.clear_failure(&target.account_id, false);
            } else if let Some(account) = registry.get_account(&target.account_id)
                && book.ingest_profile(&account, readings, now)
            {
                registry.record_sign_in(&target.account_id, true);
            }
        }
        Outcome::Reading(reading) => {
            registry.record_sign_in(&target.account_id, true);
            if let BackendId::ProviderCli(cli) = target.backend
                && let Some(plan_tier) = reading
                    .plan
                    .as_ref()
                    .and_then(super::normalize::account_tier)
            {
                registry.merge_identity(
                    &target.account_id,
                    cli,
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

/// Reads every due account with `read` (each in its own task, all at once) using per-account
/// single-flight coalescing: concurrent refreshes for the same account share the in-flight read
/// instead of triggering duplicate provider calls. Answers how many accounts this call read.
pub async fn refresh_with<F, Fut>(
    registry: &AccountRegistry,
    book: &UsageBook,
    options: &RefreshOptions,
    read: F,
) -> usize
where
    F: Fn(Target) -> Fut,
    Fut: Future<Output = Outcome> + Send + 'static,
{
    let mut exclude = options.exclude.clone();
    exclude.extend(turned_off(registry.user_data()));
    let candidates = targets(registry, &exclude, options.force);
    refresh_targets(registry, book, candidates, options.force, read).await
}

/// Start the new account's first read after the registry has committed it. Share
/// the same reader, pacing and completion signal with any open usage panel.
pub fn after_login(registry: &Arc<AccountRegistry>, account_id: &str) {
    let registry = registry.clone();
    let id = account_id.to_owned();
    tokio::spawn(async move {
        let dir = registry.user_data();
        let exclude = turned_off(dir);
        let mut candidates = targets(&registry, &exclude, false);
        candidates.retain(|target| target.account_id == id);
        let book = super::book_for_dir(dir);
        refresh_targets(&registry, &book, candidates, false, |target| {
            read(registry.clone(), target)
        })
        .await;
    });
}

async fn refresh_targets<F, Fut>(
    registry: &AccountRegistry,
    book: &UsageBook,
    candidates: Vec<Target>,
    force: bool,
    read: F,
) -> usize
where
    F: Fn(Target) -> Fut,
    Fut: Future<Output = Outcome> + Send + 'static,
{
    let user_data = registry.user_data().to_path_buf();
    let now = crate::clock::now_ms();
    let mut tasks = tokio::task::JoinSet::new();
    let mut joined_waiters = Vec::new();

    {
        let mut inflight = IN_FLIGHT.relock();
        for target in candidates {
            let key = (user_data.clone(), target.account_id.clone());
            if let Some(rx) = inflight.get(&key) {
                // Single-flight coalesce: reuse the active read for this account.
                joined_waiters.push(rx.clone());
                continue;
            }
            if !due(&user_data, &target, force, now) {
                continue;
            }
            let Some(profile) = registry.use_profile(&target.account_id) else {
                continue;
            };
            let (tx, rx) = tokio::sync::watch::channel(false);
            inflight.insert(key.clone(), rx);
            let guard = InFlightGuard { key, tx };
            let reading = read(target.clone());
            tasks.spawn(async move {
                let _profile = profile;
                let outcome = tokio::time::timeout(READ_BOUND, reading)
                    .await
                    .unwrap_or_else(|_| Outcome::failed("timeout"));
                (target, outcome, guard)
            });
        }
    }

    let mut read_count = 0;
    while let Some(joined) = tasks.join_next().await {
        let Ok((target, outcome, guard)) = joined else {
            continue;
        };
        // An empty profile can acquire its first credential during the add dialog.
        // Don't make the first real read wait five minutes, or restore a removed profile.
        if target.backend == BackendId::Omp
            && (outcome == Outcome::Skipped
                || !registry
                    .get_account(&target.account_id)
                    .is_some_and(|a| a.enabled && a.backend == BackendId::Omp))
        {
            continue;
        }
        let (hold, transient_failure) = match &outcome {
            Outcome::Failed {
                hold, auth: false, ..
            } => (*hold, matches!(hold, Hold::None)),
            Outcome::Failed { hold, .. } | Outcome::Stock { hold, .. } => (*hold, false),
            _ => (Hold::None, false),
        };
        let at = crate::clock::now_ms();
        mark_with_transient(&user_data, &target.account_id, at, hold, transient_failure);
        // A request already in flight at rejection time cannot prove recovery.
        // Some readers timestamp the reply. Stock may supply an even older cache time.
        let mut outcome = outcome;
        match &mut outcome {
            Outcome::Reading(reading) => reading.fetched_at_ms = reading.fetched_at_ms.min(now),
            Outcome::Stock { readings, .. } => {
                for reading in readings {
                    reading.fetched_at_ms = reading.fetched_at_ms.min(now);
                }
            }
            _ => {}
        }
        apply(registry, book, &target, outcome, at);
        // Drop the in-flight guard AFTER pace and UsageBook are updated so coalesced waiters
        // observe the freshly recorded reading immediately upon waking.
        drop(guard);
        read_count += 1;
    }

    for mut rx in joined_waiters {
        let _ = rx.wait_for(|done| *done).await;
    }

    read_count
}

/// The production read of one account (`registry` lends an isolated Antigravity account its credential).
pub async fn read(registry: Arc<AccountRegistry>, target: Target) -> Outcome {
    match target.backend {
        BackendId::Omp => omp::read(&registry, &target).await,
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode) => claude::read(&target).await,
        BackendId::ProviderCli(ProviderCliKind::Codex) => codex::read(&target).await,
        BackendId::ProviderCli(ProviderCliKind::Antigravity) => {
            antigravity::read(registry, &target).await
        }
        _ => Outcome::Skipped,
    }
}

/// `usage:refresh`'s read: every due account of `registry`, recorded in `book`.
pub async fn refresh(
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
pub async fn proxy_for(user_data: &Path, url: &str) -> Option<String> {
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

/// One HTTP JSON answer carrying status, body, and any parsed `Retry-After` hold duration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpAnswer {
    pub status: u16,
    pub body: Vec<u8>,
    pub retry_after_ms: Option<u64>,
}

/// Sends a bounded JSON HTTP request (GET when `body` is `None`, POST when `Some`) through the
/// proxy [`proxy_for`] picks. Answers status, body, and any `Retry-After` duration; the request's
/// headers never leave this function.
pub async fn send_json(
    user_data: &Path,
    url: &str,
    headers: &[(&'static str, &str)],
    body: Option<&[u8]>,
) -> Result<HttpAnswer, String> {
    let proxy = proxy_for(user_data, url).await;
    let request = crate::http::Request {
        url,
        headers,
        body,
        proxy: proxy.as_deref(),
    };
    match tokio::time::timeout(
        std::time::Duration::from_secs(15),
        crate::http::send(request),
    )
    .await
    {
        Ok(Ok(answer)) => {
            let retry_after_ms =
                parse_retry_after_ms(answer.retry_after.as_deref(), crate::clock::now_ms());
            Ok(HttpAnswer {
                status: answer.status,
                body: answer.body,
                retry_after_ms,
            })
        }
        Ok(Err(failure)) => Err(format!("{failure:?}")),
        Err(_) => Err("timeout".to_owned()),
    }
}

/// A GET of `url` with `headers`, bounded, through the proxy [`proxy_for`] picks.
pub async fn get_json(
    user_data: &Path,
    url: &str,
    headers: &[(&'static str, &str)],
) -> Result<HttpAnswer, String> {
    send_json(user_data, url, headers, None).await
}

/// The user's home folder as this process knows it (never changed here).
pub fn home_dir() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// An epoch ms from an ISO time or a seconds/ms number; `None` for none or the epoch itself (agy's "no reset").
pub fn reset_ms(value: Option<&Value>) -> Option<u64> {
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
                Err(_) => crate::clock::parse_iso(trimmed)?,
            }
        }
        _ => return None,
    };
    (ms.is_finite() && ms > 86_400_000.0).then(|| ms.round() as u64)
}
