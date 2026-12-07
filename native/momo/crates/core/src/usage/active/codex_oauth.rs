//! Serialized, race-safe Codex (ChatGPT) OAuth credential store and token refresh.
//!
//! Mirrors [`super::claude_oauth`]:
//! 1. Reads `<codex_home>/auth.json` (preserving unknown fields across rotations) and extracts the
//!    JWT `exp` claim from `tokens.access_token` when present.
//! 2. Proactively refreshes access tokens within [`REFRESH_SKEW_MS`] (10 minutes) of expiry under a
//!    per-account in-process async mutex AND cross-process OS file lock
//!    (`<codex_home>/.momo-oauth-refresh.lock`).
//! 3. Uses double-checked re-read under lock: if an external `codex` CLI or sibling worker already
//!    rotated `auth.json`, skips the HTTP refresh and adopts the fresher token from disk.
//! 4. On `invalid_grant` / `refresh_token_reused`, re-reads `auth.json` once more to recover from a
//!    mid-refresh rotation by an external `codex` process before declaring the account signed out.
//! 5. Persists rotated tokens atomically (`0600`) to `auth.json`.
//! 6. Strictly separates transient errors (network, timeout, 429 with `Retry-After`, 5xx) from
//!    confirmed permanent OAuth expiry (`invalid_grant`, `refresh_token_expired`, `token_revoked`).

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Map, Value, json};

use super::codex::Tokens;

/// OpenAI Auth0 OAuth token endpoint used by Codex CLI.
pub(crate) const TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
/// Codex CLI's public OAuth client id.
pub(crate) const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
/// OAuth scopes requested when refreshing a Codex ChatGPT sign-in.
const REFRESH_SCOPE: &str = "openid profile email";
/// Refresh proactively when an access token is within this window of expiring (10 minutes).
pub(crate) const REFRESH_SKEW_MS: u64 = 10 * 60 * 1000;
/// Momo's cross-process exclusive file lock inside the account's `CODEX_HOME`.
const MOMO_LOCK_FILE: &str = ".momo-oauth-refresh.lock";
/// Max wait to acquire our cross-process file lock.
const FILE_LOCK_WAIT_MAX: Duration = Duration::from_secs(15);
/// Exponential backoff delays (ms) between transient refresh retries (network/timeout/5xx).
const REFRESH_BACKOFF_MS: &[u64] = &[500, 1_500];
/// Per-attempt HTTP timeout for token refresh.
const REFRESH_HTTP_TIMEOUT: Duration = Duration::from_secs(15);

/// In-process per-account async mutex table keyed by canonical `CODEX_HOME` (or `"__host_codex__"`).
static CODEX_ACCOUNT_LOCKS: LazyLock<StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

fn account_mutex(key: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut map = CODEX_ACCOUNT_LOCKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Arc::clone(
        map.entry(key.to_owned())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
    )
}

fn lock_key(codex_home: Option<&Path>) -> String {
    let Some(dir) = codex_home else {
        return "__host_codex__".to_owned();
    };
    std::fs::canonicalize(dir)
        .unwrap_or_else(|_| dir.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// Full stored Codex `auth.json` record, preserving unknown fields across token rotations.
#[derive(Clone)]
pub(crate) struct RawCodexAuth {
    pub tokens: Tokens,
    pub refresh_token: Option<String>,
    pub client_id: Option<String>,
    pub raw_doc: Value,
}

impl RawCodexAuth {
    /// Whether this sign-in is still usable (access token unexpired, or refreshable).
    pub(crate) fn usable(&self, now_ms: u64) -> bool {
        self.tokens.access_expires_ms.is_none_or(|at| at > now_ms) || self.refresh_token.is_some()
    }
}

impl std::fmt::Debug for RawCodexAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RawCodexAuth")
            .field("tokens", &self.tokens)
            .field("has_refresh_token", &self.refresh_token.is_some())
            .finish()
    }
}

/// What reading an account's stored Codex `auth.json` found.
#[derive(Debug)]
pub(crate) enum StoredCodex {
    Found(Box<RawCodexAuth>),
    /// Missing file, API-key-only login, or no ChatGPT OAuth tokens present.
    None,
}

impl StoredCodex {
    pub(crate) fn found(raw: RawCodexAuth) -> Self {
        Self::Found(Box::new(raw))
    }
}

/// Outcome of ensuring fresh Codex OAuth credentials.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CodexEnsureOutcome {
    /// Ready-to-use credentials (either already fresh or successfully refreshed/re-read).
    Ready(Tokens),
    /// No ChatGPT OAuth credentials stored (e.g. API-key login or signed out).
    Missing,
    /// Temporary network / timeout / 5xx error during refresh; NEVER treated as signed out.
    Transient(String),
    /// Rate limited (HTTP 429) during refresh, with optional parsed `Retry-After` duration.
    RateLimited(Option<u64>),
    /// Confirmed permanent OAuth expiry (`invalid_grant`, revoked, or expired with no refresh token).
    AuthExpired(String),
}

/// Outcome of a single HTTP POST to the Codex OAuth token endpoint.
#[derive(Debug, Clone)]
pub(crate) enum CodexRefreshHttpOutcome {
    /// Successful HTTP 200 JSON body.
    Ok(Value),
    /// HTTP 429 rate limit with optional parsed `Retry-After` duration (ms).
    RateLimited(Option<u64>),
    /// Permanent OAuth rejection (`invalid_grant`, `refresh_token_reused`, `token_revoked`, etc.).
    PermanentAuth(String),
    /// Transient HTTP error (5xx or non-permanent 4xx) or transport/timeout failure.
    Transient(String),
}

/// Decodes the `exp` claim (Unix epoch milliseconds) from a JWT `access_token` without verifying
/// its signature. Returns `None` for non-JWT / opaque tokens or missing/invalid `exp`.
pub(crate) fn jwt_expires_at_ms(token: &str) -> Option<u64> {
    let payload_b64 = token.split('.').nth(1)?;
    if payload_b64.is_empty() {
        return None;
    }
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(payload_b64))
        .ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    let exp_secs = claims
        .get("exp")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)?;
    Some((exp_secs * 1000.0).round() as u64)
}

/// Parses raw Codex `auth.json` into [`RawCodexAuth`]; returns `None` for API-key-only logins.
pub(crate) fn parse_raw_auth(raw: &str) -> Option<RawCodexAuth> {
    let value: Value = serde_json::from_str(raw.trim()).ok()?;
    let tokens_obj = value.get("tokens")?;
    let access_token = tokens_obj
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())?
        .to_owned();
    let refresh_token = tokens_obj
        .get("refresh_token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_owned);
    let account_id = tokens_obj
        .get("account_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let client_id = tokens_obj
        .get("client_id")
        .or_else(|| value.get("client_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let access_expires_ms = jwt_expires_at_ms(&access_token);
    let tokens = Tokens {
        access_token,
        account_id,
        refreshable: refresh_token.is_some(),
        access_expires_ms,
    };
    Some(RawCodexAuth {
        tokens,
        refresh_token,
        client_id,
        raw_doc: value,
    })
}

/// Resolves the `auth.json` path for `codex_home` (isolated `CODEX_HOME`, env `$CODEX_HOME`, or `~/.codex`).
pub(crate) fn auth_file_path(codex_home: Option<&Path>) -> Option<PathBuf> {
    codex_home
        .map(Path::to_path_buf)
        .or_else(|| {
            std::env::var_os("CODEX_HOME")
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| super::home_dir().map(|home| home.join(".codex")))
        .map(|home| home.join("auth.json"))
}

/// Reads `auth.json` when it is a plain file (not a symlink) of bounded size.
pub(crate) fn read_raw_file(file: &Path) -> Option<RawCodexAuth> {
    let meta = std::fs::symlink_metadata(file).ok()?;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return None;
    }
    parse_raw_auth(&std::fs::read_to_string(file).ok()?)
}

/// Formats `now_ms` as an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`) for `auth.json`'s `last_refresh`.
fn format_iso_utc(now_ms: u64) -> String {
    let total_secs = now_ms / 1000;
    let days = (total_secs / 86_400) as i64;
    let secs_of_day = total_secs % 86_400;
    let hour = secs_of_day / 3_600;
    let min = (secs_of_day % 3_600) / 60;
    let sec = secs_of_day % 60;
    // Howard Hinnant's civil_from_days (UTC epoch 1970-01-01 = day 0).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

/// Merges a refreshed OAuth token response into the existing Codex `auth.json` document, preserving
/// all non-token fields (`OPENAI_API_KEY`, `tokens.account_id`, etc.).
pub(crate) fn merge_refreshed_doc(
    existing: &RawCodexAuth,
    response: &Value,
    now_ms: u64,
) -> Option<RawCodexAuth> {
    let access_token = response
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let new_refresh = response
        .get("refresh_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| existing.refresh_token.clone());
    let new_id_token = response
        .get("id_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let expires_at_ms = jwt_expires_at_ms(&access_token).or_else(|| {
        response
            .get("expires_in")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|secs| now_ms.saturating_add((secs * 1000.0).round() as u64))
    });

    let mut doc = existing.raw_doc.clone();
    let root = doc.as_object_mut()?;
    let tokens_obj = root
        .entry("tokens")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()?;
    tokens_obj.insert(
        "access_token".to_owned(),
        Value::String(access_token.clone()),
    );
    if let Some(ref rt) = new_refresh {
        tokens_obj.insert("refresh_token".to_owned(), Value::String(rt.clone()));
    }
    if let Some(id_tok) = new_id_token {
        tokens_obj.insert("id_token".to_owned(), Value::String(id_tok));
    }
    root.insert(
        "last_refresh".to_owned(),
        Value::String(format_iso_utc(now_ms)),
    );

    let mut updated = existing.clone();
    updated.tokens.access_token = access_token;
    updated.tokens.refreshable = new_refresh.is_some();
    updated.tokens.access_expires_ms = expires_at_ms;
    updated.refresh_token = new_refresh;
    updated.raw_doc = doc;
    Some(updated)
}

/// Atomically writes `doc` to `auth.json` (`0600` temp + atomic rename), refusing symlinks.
pub(crate) fn write_auth_file_atomic(file: &Path, doc: &Value) -> Result<(), String> {
    if let Ok(meta) = std::fs::symlink_metadata(file)
        && meta.file_type().is_symlink()
    {
        return Err("refusing to overwrite symlinked auth.json".to_owned());
    }
    let bytes = serde_json::to_vec_pretty(doc).map_err(|e| e.to_string())?;
    crate::disk::tree::write_atomic_if(file, &bytes, Some(0o600), 0o700, &|| true)
        .map_err(|fault| fault.message)?;
    Ok(())
}

/// Exclusive cross-process file lock guard; releasing drops the OS file handle and unlocks.
struct FileLockGuard {
    _file: std::fs::File,
}

async fn acquire_file_lock(codex_home: Option<&Path>) -> Option<FileLockGuard> {
    let lock_dir = codex_home
        .map(Path::to_path_buf)
        .or_else(|| {
            std::env::var_os("CODEX_HOME")
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| super::home_dir().map(|h| h.join(".codex")))?;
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

/// Classifies an HTTP response from the Codex OAuth token refresh endpoint.
///
/// Strictly separates permanent OAuth revocation/expiry (`invalid_grant`, `refresh_token_reused`,
/// `token_revoked`, etc.) from transient rate limits (`429`), server errors (`5xx`), and other
/// temporary failures.
pub(crate) fn classify_refresh_response(
    status: u16,
    body: &[u8],
    retry_after_ms: Option<u64>,
) -> CodexRefreshHttpOutcome {
    if status == 200 {
        return match serde_json::from_slice::<Value>(body) {
            Ok(value)
                if value
                    .get("access_token")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty()) =>
            {
                CodexRefreshHttpOutcome::Ok(value)
            }
            _ => CodexRefreshHttpOutcome::Transient("unreadable".to_owned()),
        };
    }
    if status == 429 {
        return CodexRefreshHttpOutcome::RateLimited(retry_after_ms);
    }
    if (500..600).contains(&status) {
        return CodexRefreshHttpOutcome::Transient(format!("http:{status}"));
    }
    if matches!(status, 400 | 401 | 403) {
        let parsed = serde_json::from_slice::<Value>(body).ok();
        let error_code = parsed
            .as_ref()
            .and_then(|v| {
                v.get("error")
                    .and_then(Value::as_str)
                    .or_else(|| v.pointer("/error/code").and_then(Value::as_str))
                    .or_else(|| v.pointer("/error/type").and_then(Value::as_str))
                    .or_else(|| v.get("code").and_then(Value::as_str))
            })
            .unwrap_or_default()
            .to_ascii_lowercase();
        let description = parsed
            .as_ref()
            .and_then(|v| {
                v.get("error_description")
                    .and_then(Value::as_str)
                    .or_else(|| v.pointer("/error/message").and_then(Value::as_str))
                    .or_else(|| v.get("message").and_then(Value::as_str))
            })
            .unwrap_or_default()
            .to_ascii_lowercase();
        let combined = format!("{error_code} {description}");
        let permanent = [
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
        ]
        .iter()
        .any(|needle| combined.contains(needle));
        if permanent {
            return CodexRefreshHttpOutcome::PermanentAuth("signed_out".to_owned());
        }
    }
    CodexRefreshHttpOutcome::Transient(format!("http:{status}"))
}

/// Builds the JSON POST body matching Codex CLI's OAuth refresh request.
pub(crate) fn build_refresh_body(raw: &RawCodexAuth) -> Option<Vec<u8>> {
    let refresh_token = raw.refresh_token.as_deref()?;
    let client_id = raw.client_id.as_deref().unwrap_or(CLIENT_ID);
    serde_json::to_vec(&json!({
        "client_id": client_id,
        "grant_type": "refresh_token",
        "refresh_token": refresh_token,
        "scope": REFRESH_SCOPE,
    }))
    .ok()
}

/// Sends one refresh POST to `url` through Momo's configured proxy with bounded timeout.
async fn post_refresh_http(user_data: &Path, url: &str, body: &[u8]) -> CodexRefreshHttpOutcome {
    let proxy = super::proxy_for(user_data, url).await;
    let request = crate::http::Request {
        url,
        headers: &[
            ("content-type", "application/json"),
            ("accept", "application/json"),
            ("user-agent", "codex-cli"),
        ],
        body: Some(body),
        proxy: proxy.as_deref(),
    };
    match tokio::time::timeout(REFRESH_HTTP_TIMEOUT, crate::http::send(request)).await {
        Ok(Ok(answer)) => {
            let retry_after_ms =
                super::parse_retry_after_ms(answer.retry_after.as_deref(), crate::clock::now_ms());
            classify_refresh_response(answer.status, &answer.body, retry_after_ms)
        }
        Ok(Err(_)) => CodexRefreshHttpOutcome::Transient("unreachable".to_owned()),
        Err(_) => CodexRefreshHttpOutcome::Transient("timeout".to_owned()),
    }
}

/// Whether `raw` is fresh enough to use without refreshing.
fn is_fresh(raw: &RawCodexAuth, now_ms: u64, force_if_token: Option<&str>) -> bool {
    if let Some(rejected) = force_if_token {
        return raw.tokens.access_token != rejected
            && raw.tokens.access_expires_ms.is_none_or(|at| at > now_ms);
    }
    raw.tokens
        .access_expires_ms
        .is_none_or(|at| at > now_ms.saturating_add(REFRESH_SKEW_MS))
}

/// Core double-checked, serialized Codex OAuth refresh algorithm with injectable I/O for unit tests.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn ensure_fresh_with<Load, LoadFut, Save, SaveFut, Post, PostFut>(
    lock_key: &str,
    codex_home: Option<&Path>,
    force_if_token: Option<&str>,
    now_ms: impl Fn() -> u64,
    backoff_ms: &[u64],
    load: Load,
    save: Save,
    post: Post,
) -> CodexEnsureOutcome
where
    Load: Fn() -> LoadFut,
    LoadFut: Future<Output = StoredCodex>,
    Save: Fn(RawCodexAuth) -> SaveFut,
    SaveFut: Future<Output = Result<(), String>>,
    Post: Fn(Vec<u8>) -> PostFut,
    PostFut: Future<Output = CodexRefreshHttpOutcome>,
{
    // Fast path: avoid locking ONLY when a valid, non-expiring token is already on disk.
    if force_if_token.is_none()
        && let StoredCodex::Found(raw) = load().await
        && is_fresh(&raw, now_ms(), None)
    {
        return CodexEnsureOutcome::Ready(raw.tokens);
    }

    // Serialize per account: in-process async mutex + cross-process OS file lock.
    let mutex = account_mutex(lock_key);
    let _in_proc_guard = mutex.lock().await;
    let _file_guard = acquire_file_lock(codex_home).await;

    // Double-checked read under the locks: another worker or external `codex` CLI may have
    // already rotated `auth.json` while we waited.
    let latest = match load().await {
        StoredCodex::Found(raw) => raw,
        StoredCodex::None => return CodexEnsureOutcome::Missing,
    };

    let now = now_ms();
    if is_fresh(&latest, now, force_if_token) {
        return CodexEnsureOutcome::Ready(latest.tokens);
    }

    if latest.refresh_token.is_none() {
        let expired =
            latest.tokens.access_expires_ms.is_some_and(|at| at <= now) || force_if_token.is_some();
        return if expired {
            CodexEnsureOutcome::AuthExpired("signed_out".to_owned())
        } else {
            // Still valid within skew window; cannot pre-refresh without a refresh token.
            CodexEnsureOutcome::Ready(latest.tokens)
        };
    }

    let Some(body) = build_refresh_body(&latest) else {
        return CodexEnsureOutcome::Transient("credential".to_owned());
    };

    let attempted_access = latest.tokens.access_token.clone();
    let attempted_refresh = latest.refresh_token.clone();

    let mut attempt = 0usize;
    loop {
        match post(body.clone()).await {
            CodexRefreshHttpOutcome::Ok(response) => {
                let Some(updated) = merge_refreshed_doc(&latest, &response, now_ms()) else {
                    return CodexEnsureOutcome::Transient("unreadable".to_owned());
                };
                if save(updated.clone()).await.is_err() {
                    eprintln!("[codex_oauth] warning: failed to persist refreshed Codex auth.json");
                }
                return CodexEnsureOutcome::Ready(updated.tokens);
            }
            CodexRefreshHttpOutcome::RateLimited(retry_after_ms) => {
                // If access token is still valid (we only tried proactive skew refresh), keep going!
                let now_after = now_ms();
                if force_if_token.is_none()
                    && latest
                        .tokens
                        .access_expires_ms
                        .is_none_or(|at| at > now_after)
                {
                    return CodexEnsureOutcome::Ready(latest.tokens);
                }
                return CodexEnsureOutcome::RateLimited(retry_after_ms);
            }
            CodexRefreshHttpOutcome::PermanentAuth(code) => {
                // Mid-refresh race recovery: an external `codex` CLI process may have rotated
                // the single-use refresh token while our POST was in flight. Re-read once before
                // declaring the account signed out!
                if let StoredCodex::Found(reread) = load().await {
                    let now_reread = now_ms();
                    let rotated = reread.refresh_token != attempted_refresh
                        || (reread.tokens.access_token != attempted_access
                            && reread
                                .tokens
                                .access_expires_ms
                                .is_none_or(|at| at > now_reread));
                    if rotated && reread.usable(now_reread) {
                        return CodexEnsureOutcome::Ready(reread.tokens);
                    }
                }
                return CodexEnsureOutcome::AuthExpired(code);
            }
            CodexRefreshHttpOutcome::Transient(code) => {
                if let Some(&delay_ms) = backoff_ms.get(attempt) {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    if let StoredCodex::Found(reread) = load().await
                        && is_fresh(&reread, now_ms(), force_if_token)
                    {
                        return CodexEnsureOutcome::Ready(reread.tokens);
                    }
                    continue;
                }
                // If access token is still valid (we only tried proactive skew refresh), keep going!
                let now_after = now_ms();
                if force_if_token.is_none()
                    && latest
                        .tokens
                        .access_expires_ms
                        .is_none_or(|at| at > now_after)
                {
                    return CodexEnsureOutcome::Ready(latest.tokens);
                }
                return CodexEnsureOutcome::Transient(code);
            }
        }
    }
}

/// Ensures the Codex account at `codex_home` holds a fresh ChatGPT OAuth access token, refreshing
/// at most once across concurrent Momo tasks and external `codex` processes.
pub(crate) async fn ensure_fresh(
    codex_home: Option<&Path>,
    user_data: &Path,
    force_if_token: Option<&str>,
) -> CodexEnsureOutcome {
    let key = lock_key(codex_home);
    let file = auth_file_path(codex_home);
    ensure_fresh_with(
        &key,
        codex_home,
        force_if_token,
        crate::clock::now_ms,
        REFRESH_BACKOFF_MS,
        || {
            let file = file.clone();
            async move {
                file.as_deref()
                    .and_then(read_raw_file)
                    .map_or(StoredCodex::None, StoredCodex::found)
            }
        },
        |updated| {
            let file = file.clone();
            async move {
                let Some(path) = file.as_deref() else {
                    return Err("no codex auth.json path".to_owned());
                };
                write_auth_file_atomic(path, &updated.raw_doc)
            }
        },
        |body| async move { post_refresh_http(user_data, TOKEN_URL, &body).await },
    )
    .await
}
