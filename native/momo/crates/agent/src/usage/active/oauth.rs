//! Shared serialized OAuth credential locking, refresh state machine, HTTP transport, and
//! 401-refresh-retry usage fetch helpers for Claude Code and Codex.

use crate::relock::Relock;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::Duration;

use serde_json::Value;

use super::{HttpAnswer, Outcome};
use crate::usage::model::Reading;

/// Refresh proactively when an access token is within this window of expiring (10 minutes).
pub const REFRESH_SKEW_MS: u64 = 10 * 60 * 1000;
/// Momo's cross-process exclusive file lock inside an account's config/home folder.
const MOMO_LOCK_FILE: &str = ".momo-oauth-refresh.lock";
/// Max wait to acquire our cross-process file lock.
const FILE_LOCK_WAIT_MAX: Duration = Duration::from_secs(15);
/// Exponential backoff delays (ms) between transient refresh retries (network/timeout/5xx).
pub const REFRESH_BACKOFF_MS: &[u64] = &[500, 1_500];
/// Short backoff before retrying a transient network/5xx error on a usage endpoint.
pub const USAGE_TRANSIENT_RETRY_MS: &[u64] = &[500];

/// Confirmed permanent OAuth token-endpoint error needles shared by Anthropic and OpenAI Auth0.
const PERMANENT_REFRESH_ERRORS: &[&str] = &[
    "invalid_grant",
    "token_revoked",
    "revoked",
    "refresh_token_expired",
    "refresh_token_invalidated",
    "refresh_token_reused",
    "invalid_refresh_token",
    "invalid_token",
    "account_deactivated",
    "account_deleted",
];

type LockMap = HashMap<(&'static str, String), Arc<tokio::sync::Mutex<()>>>;

/// In-process per-account async mutex table partitioned by provider namespace (`"claude"`, `"codex"`, `"agy"`).
static ACCOUNT_LOCKS: LazyLock<StdMutex<LockMap>> = LazyLock::new(|| StdMutex::new(HashMap::new()));

pub fn account_mutex(namespace: &'static str, key: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut map = ACCOUNT_LOCKS.relock();
    Arc::clone(
        map.entry((namespace, key.to_owned()))
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
    )
}

pub fn lock_key(dir: Option<&Path>, host_fallback: &str) -> String {
    let Some(dir) = dir else {
        return host_fallback.to_owned();
    };
    std::fs::canonicalize(dir)
        .unwrap_or_else(|_| dir.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// What reading an account's stored OAuth credentials found.
#[derive(Debug)]
pub enum StoredToken<R> {
    Found(Box<R>),
    /// Missing file / no OAuth sign-in present.
    None,
    /// Store could not be read (e.g. locked macOS Keychain); never taken for signed out.
    Unknown,
}

impl<R> StoredToken<R> {
    pub fn found(raw: R) -> Self {
        Self::Found(Box::new(raw))
    }
}

/// Outcome of ensuring fresh OAuth credentials for an account.
#[derive(Debug, Clone, PartialEq)]
pub enum EnsureOutcome<T> {
    /// Ready-to-use credentials (either already fresh or successfully refreshed/re-read).
    Ready(T),
    /// No OAuth credentials are stored for this account.
    Missing,
    /// Credentials could not be read (e.g. macOS Keychain locked/timed out).
    Unknown,
    /// Temporary network / timeout / 5xx error during refresh; NEVER treated as signed out.
    Transient(String),
    /// Rate limited (HTTP 429) during refresh, carrying any parsed `Retry-After` duration.
    RateLimited(Option<u64>),
    /// Confirmed permanent OAuth expiry (`invalid_grant`, revoked, or expired with no refresh token).
    AuthExpired(String),
}

impl<T> EnsureOutcome<T> {
    /// A missing sign-in has no quota to read unless the account requires OAuth (isolated Claude).
    pub(super) fn into_usage_credentials(self, requires_oauth: bool) -> Result<T, Box<Outcome>> {
        Err(Box::new(match self {
            Self::Ready(credentials) => return Ok(credentials),
            Self::Missing if requires_oauth => Outcome::signed_out("signed_out"),
            Self::Unknown if requires_oauth => Outcome::failed("credential"),
            Self::Missing | Self::Unknown => Outcome::Skipped,
            Self::RateLimited(retry_after_ms) => Outcome::rate_limited_for(retry_after_ms),
            Self::Transient(code) => Outcome::failed(code),
            Self::AuthExpired(code) => Outcome::signed_out(code),
        }))
    }
}

/// Outcome of a single HTTP POST to an OAuth token refresh endpoint.
#[derive(Debug, Clone)]
pub enum RefreshHttpOutcome {
    /// Successful HTTP 200 JSON body.
    Ok(Value),
    /// HTTP 429 rate limit with optional parsed `Retry-After` duration (ms).
    RateLimited(Option<u64>),
    /// Permanent OAuth rejection (`invalid_grant`, `token_revoked`, etc.).
    PermanentAuth(String),
    /// Transient HTTP error (5xx or non-permanent 4xx) or transport/timeout failure.
    Transient(String),
}

/// Provider-specific OAuth credential record used by [`ensure_fresh_core`].
pub trait OAuthRecord: Clone + Sized {
    type Credentials;

    fn access_token(&self) -> &str;
    fn refresh_token(&self) -> Option<&str>;
    fn access_expires_ms(&self) -> Option<u64>;
    fn renewable(&self, now_ms: u64) -> bool;
    fn usable(&self, now_ms: u64) -> bool;
    fn build_refresh_body(&self) -> Option<Vec<u8>>;
    fn merge_refreshed(&self, response: &Value, now_ms: u64) -> Option<Self>;
    fn into_credentials(self) -> Self::Credentials;
    fn log_label() -> &'static str;
}

/// Reads `file` as UTF-8 when it is a plain file (not a symlink) of at most 1 MiB.
pub fn read_plain_file(file: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(file).ok()?;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return None;
    }
    std::fs::read_to_string(file).ok()
}

/// Atomically writes `doc` to `file` (`0600` temp + atomic rename), refusing symlinks.
pub fn write_json_atomic(
    file: &Path,
    doc: &Value,
    pretty: bool,
    file_label: &str,
) -> Result<(), String> {
    if let Ok(meta) = std::fs::symlink_metadata(file)
        && meta.file_type().is_symlink()
    {
        return Err(format!("refusing to overwrite symlinked {file_label}"));
    }
    let bytes = if pretty {
        serde_json::to_vec_pretty(doc)
    } else {
        serde_json::to_vec(doc)
    }
    .map_err(|e| e.to_string())?;
    crate::disk::tree::write_atomic_if(file, &bytes, Some(0o600), 0o700, &|| true)
        .map_err(|fault| fault.message)?;
    Ok(())
}

/// Exclusive cross-process file lock guard; releasing drops the OS file handle and unlocks.
pub struct FileLockGuard {
    _file: std::fs::File,
}

pub async fn acquire_file_lock(lock_dir: Option<PathBuf>) -> Option<FileLockGuard> {
    let lock_dir = lock_dir?;
    let lock_path = lock_dir.join(MOMO_LOCK_FILE);
    tokio::task::spawn_blocking(move || {
        if std::fs::create_dir_all(&lock_dir).is_err() {
            return None;
        }
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let file = opts.open(&lock_path).ok()?;
        let deadline = std::time::Instant::now() + FILE_LOCK_WAIT_MAX;
        loop {
            match file.try_lock() {
                Ok(()) => return Some(FileLockGuard { _file: file }),
                Err(std::fs::TryLockError::WouldBlock) => {
                    if std::time::Instant::now() >= deadline {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(std::fs::TryLockError::Error(_)) => return None,
            }
        }
    })
    .await
    .ok()
    .flatten()
}

/// Classifies an HTTP response from an OAuth token refresh endpoint.
///
/// Strictly separates permanent OAuth revocation/expiry (`invalid_grant`, `token_revoked`, etc.)
/// from transient rate limits (`429`), server errors (`5xx`), and other temporary failures.
pub fn classify_refresh_response(
    status: u16,
    body: &[u8],
    retry_after_ms: Option<u64>,
) -> RefreshHttpOutcome {
    if status == 200 {
        return match serde_json::from_slice::<Value>(body) {
            Ok(value)
                if value
                    .get("access_token")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty()) =>
            {
                RefreshHttpOutcome::Ok(value)
            }
            _ => RefreshHttpOutcome::Transient("unreadable".to_owned()),
        };
    }
    if status == 429 {
        return RefreshHttpOutcome::RateLimited(retry_after_ms);
    }
    if (500..600).contains(&status) {
        return RefreshHttpOutcome::Transient(format!("http:{status}"));
    }
    if matches!(status, 400 | 401 | 403)
        && let Ok(v) = serde_json::from_slice::<Value>(body)
    {
        let fields = [
            v.get("error").and_then(Value::as_str),
            v.pointer("/error/code").and_then(Value::as_str),
            v.pointer("/error/type").and_then(Value::as_str),
            v.get("code").and_then(Value::as_str),
            v.get("error_description").and_then(Value::as_str),
            v.pointer("/error/message").and_then(Value::as_str),
            v.get("message").and_then(Value::as_str),
        ];
        let combined = fields
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase();
        if PERMANENT_REFRESH_ERRORS
            .iter()
            .any(|needle| combined.contains(needle))
        {
            return RefreshHttpOutcome::PermanentAuth("signed_out".to_owned());
        }
    }
    RefreshHttpOutcome::Transient(format!("http:{status}"))
}

/// Sends one refresh POST to `url` through Momo's configured proxy with bounded timeout.
pub async fn post_refresh_http(
    user_data: &Path,
    url: &str,
    headers: &[(&'static str, &str)],
    body: &[u8],
) -> RefreshHttpOutcome {
    match super::send_json(user_data, url, headers, Some(body)).await {
        Ok(answer) => classify_refresh_response(answer.status, &answer.body, answer.retry_after_ms),
        Err(code) if code == "timeout" => RefreshHttpOutcome::Transient("timeout".to_owned()),
        Err(_) => RefreshHttpOutcome::Transient("unreachable".to_owned()),
    }
}

/// Whether `raw` is fresh enough to use without refreshing.
pub fn is_fresh<R: OAuthRecord>(raw: &R, now_ms: u64, force_if_token: Option<&str>) -> bool {
    if let Some(rejected) = force_if_token {
        return raw.access_token() != rejected
            && raw.access_expires_ms().is_none_or(|at| at > now_ms);
    }
    raw.access_expires_ms()
        .is_none_or(|at| at > now_ms.saturating_add(REFRESH_SKEW_MS))
}

/// Core double-checked, serialized OAuth refresh algorithm shared by Claude Code and Codex.
#[allow(clippy::too_many_arguments)]
pub async fn ensure_fresh_core<R, Load, LoadFut, Save, SaveFut, Post, PostFut, Hook, HookFut>(
    namespace: &'static str,
    lock_key: &str,
    lock_dir: Option<PathBuf>,
    force_if_token: Option<&str>,
    now_ms: impl Fn() -> u64,
    backoff_ms: &[u64],
    before_recheck: Hook,
    load: Load,
    save: Save,
    post: Post,
) -> EnsureOutcome<R::Credentials>
where
    R: OAuthRecord,
    Load: Fn() -> LoadFut,
    LoadFut: Future<Output = StoredToken<R>>,
    Save: Fn(R) -> SaveFut,
    SaveFut: Future<Output = Result<(), String>>,
    Post: Fn(Vec<u8>) -> PostFut,
    PostFut: Future<Output = RefreshHttpOutcome>,
    Hook: Fn() -> HookFut,
    HookFut: Future<Output = ()>,
{
    // Fast path: avoid locking ONLY when a valid, non-expiring token is already stored.
    // Never declare Missing/Unknown outside the per-account lock (an external CLI may be mid-write).
    if force_if_token.is_none()
        && let StoredToken::Found(raw) = load().await
        && is_fresh(&*raw, now_ms(), None)
    {
        return EnsureOutcome::Ready(raw.into_credentials());
    }

    // Serialize per account: in-process async mutex + cross-process OS file lock.
    let mutex = account_mutex(namespace, lock_key);
    let _in_proc_guard = mutex.lock().await;
    let _file_guard = acquire_file_lock(lock_dir).await;
    before_recheck().await;

    // Double-checked read under the locks: another worker or external CLI may have
    // already rotated the token while we waited.
    let latest = match load().await {
        StoredToken::Found(raw) => raw,
        StoredToken::None => return EnsureOutcome::Missing,
        StoredToken::Unknown => return EnsureOutcome::Unknown,
    };

    let now = now_ms();
    if is_fresh(&*latest, now, force_if_token) {
        return EnsureOutcome::Ready(latest.into_credentials());
    }

    if !latest.renewable(now) {
        let expired =
            latest.access_expires_ms().is_some_and(|at| at <= now) || force_if_token.is_some();
        return if expired {
            EnsureOutcome::AuthExpired("signed_out".to_owned())
        } else {
            // Still valid within skew window; cannot pre-refresh without a refresh token.
            EnsureOutcome::Ready(latest.into_credentials())
        };
    }

    let Some(body) = latest.build_refresh_body() else {
        return EnsureOutcome::Transient("credential".to_owned());
    };

    let attempted_access = latest.access_token().to_owned();
    let attempted_refresh = latest.refresh_token().map(str::to_owned);

    let mut attempt = 0usize;
    loop {
        match post(body.clone()).await {
            RefreshHttpOutcome::Ok(response) => {
                let Some(updated) = latest.merge_refreshed(&response, now_ms()) else {
                    return EnsureOutcome::Transient("unreadable".to_owned());
                };
                if save(updated.clone()).await.is_err() {
                    eprintln!(
                        "[{}] warning: failed to persist refreshed credentials",
                        R::log_label()
                    );
                }
                return EnsureOutcome::Ready(updated.into_credentials());
            }
            RefreshHttpOutcome::RateLimited(retry_after_ms) => {
                // If access token is still valid (proactive skew refresh), keep going.
                if force_if_token.is_none()
                    && latest.access_expires_ms().is_none_or(|at| at > now_ms())
                {
                    return EnsureOutcome::Ready(latest.into_credentials());
                }
                return EnsureOutcome::RateLimited(retry_after_ms);
            }
            RefreshHttpOutcome::PermanentAuth(code) => {
                // Mid-refresh race recovery: an external CLI process may have rotated the
                // single-use refresh token while our POST was in flight. Re-read once before
                // declaring the account signed out.
                before_recheck().await;
                if let StoredToken::Found(reread) = load().await {
                    let now_reread = now_ms();
                    let rotated = reread.refresh_token() != attempted_refresh.as_deref()
                        || (reread.access_token() != attempted_access
                            && reread.access_expires_ms().is_none_or(|at| at > now_reread));
                    if rotated && reread.usable(now_reread) {
                        return EnsureOutcome::Ready(reread.into_credentials());
                    }
                }
                return EnsureOutcome::AuthExpired(code);
            }
            RefreshHttpOutcome::Transient(code) => {
                if let Some(&delay_ms) = backoff_ms.get(attempt) {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    if let StoredToken::Found(reread) = load().await
                        && is_fresh(&*reread, now_ms(), force_if_token)
                    {
                        return EnsureOutcome::Ready(reread.into_credentials());
                    }
                    continue;
                }
                if force_if_token.is_none()
                    && latest.access_expires_ms().is_none_or(|at| at > now_ms())
                {
                    return EnsureOutcome::Ready(latest.into_credentials());
                }
                return EnsureOutcome::Transient(code);
            }
        }
    }
}

/// Retries a usage GET on transient 5xx or transport errors according to `retry_ms`.
async fn get_usage_with_retry<T, Get, GetFut>(
    arg: &T,
    retry_ms: &[u64],
    get: &Get,
) -> Result<HttpAnswer, String>
where
    T: Clone,
    Get: Fn(T) -> GetFut,
    GetFut: Future<Output = Result<HttpAnswer, String>>,
{
    let mut attempt = 0usize;
    loop {
        let answer = get(arg.clone()).await;
        let transient = match &answer {
            Ok(ans) => (500..600).contains(&ans.status),
            Err(_) => true,
        };
        if transient && let Some(&delay_ms) = retry_ms.get(attempt) {
            attempt += 1;
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            continue;
        }
        return answer;
    }
}

fn finish_usage_answer<C>(
    answer: Result<HttpAnswer, String>,
    creds: &C,
    now: u64,
    parse: &impl Fn(&Value, &C, u64) -> Option<Reading>,
    classify: &impl Fn(u16, &[u8], Option<u64>, &C, u64) -> Outcome,
) -> Outcome {
    match answer {
        Ok(HttpAnswer {
            status: 200, body, ..
        }) => serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|value| parse(&value, creds, now))
            .map_or_else(|| Outcome::failed("unreadable"), Outcome::Reading),
        Ok(ans) => classify(ans.status, &ans.body, ans.retry_after_ms, creds, now),
        Err(code) if code == "timeout" => Outcome::failed("timeout"),
        Err(_) => Outcome::failed("unreachable"),
    }
}

/// Core OAuth-authenticated usage read: ensures fresh credentials, performs the usage GET with
/// transient 5xx/network retry, and on 401 re-reads/refreshes under lock once before classifying.
#[allow(clippy::too_many_arguments)]
pub async fn read_oauth_usage<C, Ensure, EnsureFut, Get, GetFut>(
    now_ms: impl Fn() -> u64,
    retry_ms: &[u64],
    token_of: impl Fn(&C) -> &str,
    should_retry_401: impl Fn(&[u8]) -> bool,
    parse: impl Fn(&Value, &C, u64) -> Option<Reading>,
    classify: impl Fn(u16, &[u8], Option<u64>, &C, u64) -> Outcome,
    ensure: Ensure,
    get: Get,
) -> Outcome
where
    C: Clone,
    Ensure: Fn(Option<String>) -> EnsureFut,
    EnsureFut: Future<Output = Result<C, Box<Outcome>>>,
    Get: Fn(C) -> GetFut,
    GetFut: Future<Output = Result<HttpAnswer, String>>,
{
    let creds = match ensure(None).await {
        Ok(creds) => creds,
        Err(outcome) => return *outcome,
    };
    let answer = get_usage_with_retry(&creds, retry_ms, &get).await;
    let now = now_ms();
    if let Ok(HttpAnswer {
        status: 401,
        body,
        retry_after_ms,
    }) = answer
    {
        if !should_retry_401(&body) {
            return classify(401, &body, retry_after_ms, &creds, now);
        }
        return match ensure(Some(token_of(&creds).to_owned())).await {
            Ok(refreshed) if token_of(&refreshed) != token_of(&creds) => {
                let retry = get_usage_with_retry(&refreshed, retry_ms, &get).await;
                finish_usage_answer(retry, &refreshed, now_ms(), &parse, &classify)
            }
            Ok(same) => classify(401, &body, retry_after_ms, &same, now_ms()),
            Err(outcome) => *outcome,
        };
    }
    finish_usage_answer(answer, &creds, now, &parse, &classify)
}
