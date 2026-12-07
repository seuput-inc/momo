//! Serialized, race-safe Claude Code OAuth credential store and token refresh.
//!
//! Anthropic OAuth uses single-use rotating `refresh_token` values: if Momo's usage poller, a
//! parallel worker (`claude -p`), a model catalog probe, or `claude auth status` refreshes the
//! same account concurrently, one caller consumes the refresh token and the others get
//! `invalid_grant` — invalidating the login and forcing re-authentication.
//!
//! This module provides ONE shared entry point (`ensure_fresh` / `preflight_for_cli`) that:
//! 1. Reads BOTH macOS Keychain (`Claude Code-credentials[-<sha256(CLAUDE_CONFIG_DIR)[..8]>]`)
//!    and `<config_dir>/.credentials.json`, picking the fresher valid token when both exist.
//! 2. Serializes refreshes per account with an in-process async mutex AND a cross-process
//!    exclusive OS file lock (`<config_dir>/.momo-oauth-refresh.lock`), plus brief cooperation
//!    with Claude Code's own `.oauth_refresh.lock` directory.
//! 3. Uses double-checked locking: re-reads disk/Keychain AFTER acquiring the locks, skipping
//!    any HTTP refresh if another worker or external `claude` CLI already rotated the token.
//! 4. On `invalid_grant`, re-reads disk/Keychain once more to recover if an external `claude`
//!    process rotated the refresh token while our HTTP request was in flight.
//! 5. Persists rotated credentials atomically (`write_atomic_if` mode `0600`) to `.credentials.json`
//!    and/or macOS Keychain (via `security -i` stdin so tokens never appear on argv), keeping
//!    Momo and `claude` CLI consistent.
//! 6. Separates transient network / 429 / 5xx errors (retried with exponential backoff, never
//!    marking the account signed out) from confirmed permanent OAuth expiry (`invalid_grant`,
//!    revoked token, missing/expired refresh token).

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::Duration;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::claude::{Credentials, claude_plan};

/// Anthropic OAuth token endpoint used by Claude Code (`2.1.x`).
pub(crate) const TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
/// Claude Code's public OAuth client id.
pub(crate) const CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
/// Default OAuth scopes requested when the stored credentials carry none.
const DEFAULT_SCOPES: &[&str] = &[
    "user:profile",
    "user:inference",
    "user:sessions:claude_code",
    "user:mcp_servers",
    "user:file_upload",
    "user:plugins",
];
/// Refresh proactively when an access token is within this window of expiring (10 minutes).
pub(crate) const REFRESH_SKEW_MS: u64 = 10 * 60 * 1000;
/// Keychain service prefix Claude Code uses on macOS.
pub(crate) const KEYCHAIN_SERVICE: &str = "Claude Code-credentials";
/// Momo's cross-process exclusive file lock inside the account's config folder.
/// Distinct from Claude Code's `.oauth_refresh.lock` directory (`proper-lockfile`).
const MOMO_LOCK_FILE: &str = ".momo-oauth-refresh.lock";
/// Claude Code's own `proper-lockfile` directory name.
const CLAUDE_LOCK_DIR: &str = ".oauth_refresh.lock";
/// Max age at which Claude Code's `.oauth_refresh.lock` is considered live (matches `stale: 15000`).
const CLAUDE_LOCK_STALE: Duration = Duration::from_secs(15);
/// How long we wait for Claude Code's `.oauth_refresh.lock` before proceeding to re-read.
const CLAUDE_LOCK_WAIT_MAX: Duration = Duration::from_secs(5);
/// Max wait to acquire our cross-process file lock.
const FILE_LOCK_WAIT_MAX: Duration = Duration::from_secs(15);
/// Exponential backoff delays (ms) between transient refresh retries (network/timeout/5xx).
const REFRESH_BACKOFF_MS: &[u64] = &[500, 1_500];
/// Per-attempt HTTP timeout for token refresh.
const REFRESH_HTTP_TIMEOUT: Duration = Duration::from_secs(15);

/// In-process per-account async mutex table keyed by canonical config dir (or `"__host__"`).
static ACCOUNT_LOCKS: LazyLock<StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

fn account_mutex(key: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut map = ACCOUNT_LOCKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Arc::clone(
        map.entry(key.to_owned())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
    )
}

fn lock_key(config_dir: Option<&Path>) -> String {
    let Some(dir) = config_dir else {
        return "__host__".to_owned();
    };
    std::fs::canonicalize(dir)
        .unwrap_or_else(|_| dir.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// A full stored Claude Code OAuth record, preserving unknown fields across token rotations.
#[derive(Clone)]
pub(crate) struct RawCredentials {
    pub credentials: Credentials,
    pub refresh_token: Option<String>,
    pub client_id: Option<String>,
    pub scopes: Vec<String>,
    pub raw_doc: Value,
    /// Which Keychain service held this record (macOS), if any.
    pub keychain_service: Option<String>,
    /// Whether `.credentials.json` existed and was readable.
    pub had_file: bool,
    /// Whether a Keychain item existed and was readable.
    pub had_keychain: bool,
}

impl std::fmt::Debug for RawCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RawCredentials")
            .field("credentials", &self.credentials)
            .field("has_refresh_token", &self.refresh_token.is_some())
            .field("had_keychain", &self.had_keychain)
            .field("had_file", &self.had_file)
            .finish()
    }
}

/// What reading an account's stored credentials found.
#[derive(Debug)]
pub(crate) enum StoredRaw {
    Found(Box<RawCredentials>),
    /// Neither Keychain nor `.credentials.json` holds a sign-in.
    None,
    /// `.credentials.json` absent and macOS Keychain could not be read (locked/timeout).
    Unknown,
}

impl StoredRaw {
    pub(crate) fn found(raw: RawCredentials) -> Self {
        Self::Found(Box::new(raw))
    }
}

/// Outcome of ensuring fresh Claude OAuth credentials.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum EnsureOutcome {
    /// Ready-to-use credentials (either already fresh or successfully refreshed/re-read).
    Ready(Credentials),
    /// No OAuth credentials are stored for this account.
    Missing,
    /// Credentials could not be read (e.g. macOS Keychain locked/timed out).
    Unknown,
    /// Temporary network / timeout / 5xx error during refresh; NEVER treated as signed out.
    Transient(String),
    /// Rate limited (HTTP 429) during refresh, carrying any parsed `Retry-After` duration;
    /// NEVER treated as signed out.
    RateLimited(Option<u64>),
    /// Confirmed permanent OAuth expiry (`invalid_grant`, revoked, or expired with no refresh token).
    AuthExpired(String),
}

/// Outcome of a single HTTP POST to the OAuth token endpoint.
#[derive(Debug, Clone)]
pub(crate) enum RefreshHttpOutcome {
    /// Successful HTTP 200 JSON body.
    Ok(Value),
    /// HTTP 429 rate limit with optional parsed `Retry-After` duration (ms).
    RateLimited(Option<u64>),
    /// Permanent OAuth rejection (`invalid_grant`, `token_revoked`, etc.).
    PermanentAuth(String),
    /// Transient HTTP error (5xx or non-permanent 4xx) or transport/timeout failure.
    Transient(String),
}

/// Parses raw `.credentials.json` / Keychain JSON into [`RawCredentials`].
pub(crate) fn parse_raw_credentials(raw: &str) -> Option<RawCredentials> {
    let trimmed = raw.trim();
    let decoded;
    let json_text = if trimmed.starts_with('{') {
        trimmed
    } else {
        decoded = decode_hex_utf8(trimmed)?;
        decoded.trim()
    };
    let value: Value = serde_json::from_str(json_text).ok()?;
    let oauth = value.get("claudeAiOauth")?;
    let token = oauth
        .get("accessToken")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())?
        .to_owned();
    let refresh_token = oauth
        .get("refreshToken")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_owned);
    let number = |key: &str| oauth.get(key).and_then(Value::as_f64).map(|v| v as u64);
    let scopes = oauth
        .get("scopes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let client_id = oauth
        .get("clientId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let credentials = Credentials {
        token,
        refreshable: refresh_token.is_some(),
        access_expires_ms: number("expiresAt"),
        refresh_expires_ms: number("refreshTokenExpiresAt"),
        plan: claude_plan(
            oauth.get("subscriptionType").and_then(Value::as_str),
            oauth.get("rateLimitTier").and_then(Value::as_str),
        ),
    };
    Some(RawCredentials {
        credentials,
        refresh_token,
        client_id,
        scopes,
        raw_doc: value,
        keychain_service: None,
        had_file: false,
        had_keychain: false,
    })
}

/// Decodes an even-length hex string (macOS `security find-generic-password -w` hex output) into UTF-8.
fn decode_hex_utf8(hex: &str) -> Option<String> {
    if hex.len() < 2 || !hex.len().is_multiple_of(2) || !hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    for pair in hex.as_bytes().as_chunks::<2>().0 {
        let s = std::str::from_utf8(pair).ok()?;
        bytes.push(u8::from_str_radix(s, 16).ok()?);
    }
    String::from_utf8(bytes).ok()
}

#[cfg(any(target_os = "macos", test))]
fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Keychain service names Claude Code uses for `config_dir` (raw and canonicalized spellings).
pub(crate) fn keychain_services(config_dir: Option<&Path>) -> Vec<String> {
    let Some(dir) = config_dir else {
        return vec![KEYCHAIN_SERVICE.to_owned()];
    };
    let mut spellings = vec![dir.to_path_buf()];
    if let Ok(canonical) = std::fs::canonicalize(dir)
        && canonical != dir
    {
        spellings.push(canonical);
    }
    spellings
        .iter()
        .map(|dir| {
            let text = dir.to_string_lossy();
            let nfc = icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(&text);
            let digest = Sha256::digest(nfc.as_bytes());
            let hex: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
            format!("{KEYCHAIN_SERVICE}-{hex}")
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn keychain_user() -> String {
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_default();
    if !user.is_empty()
        && user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        user
    } else {
        "claude-code-user".to_owned()
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, PartialEq)]
enum KeychainRead {
    Found(String),
    Missing,
    Unreadable,
}

#[cfg(target_os = "macos")]
async fn keychain_read(service: &str) -> KeychainRead {
    let mut command = tokio::process::Command::new("/usr/bin/security");
    command
        .args(["find-generic-password", "-s", service, "-a"])
        .arg(keychain_user())
        .arg("-w")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(3), command.output()).await
    else {
        return KeychainRead::Unreadable;
    };
    if !output.status.success() {
        return if output.status.code() == Some(44) {
            KeychainRead::Missing
        } else {
            KeychainRead::Unreadable
        };
    }
    String::from_utf8(output.stdout)
        .ok()
        .filter(|text| !text.trim().is_empty())
        .map_or(KeychainRead::Missing, KeychainRead::Found)
}

#[cfg(not(target_os = "macos"))]
async fn keychain_read(_service: &str) -> KeychainRead {
    KeychainRead::Missing
}

/// Updates a macOS Keychain item via `security -i` stdin (`-X <hex>`) so no secret ever rides argv.
#[cfg(target_os = "macos")]
async fn keychain_write(service: &str, json_bytes: &[u8]) -> Result<(), String> {
    use tokio::io::AsyncWriteExt as _;
    let user = keychain_user();
    if service
        .chars()
        .any(|c| c.is_control() || matches!(c, '"' | '\\'))
        || user
            .chars()
            .any(|c| c.is_control() || matches!(c, '"' | '\\'))
    {
        return Err("invalid keychain identifier".to_owned());
    }
    let hex = encode_hex(json_bytes);
    let line = format!("add-generic-password -U -a \"{user}\" -s \"{service}\" -X \"{hex}\"\n");
    let mut command = tokio::process::Command::new("/usr/bin/security");
    command
        .arg("-i")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        let _ = stdin.shutdown().await;
    }
    let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .map_err(|_| "keychain write timeout".to_owned())?
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("security exited with {:?}", status.code()))
    }
}

#[cfg(not(target_os = "macos"))]
async fn keychain_write(_service: &str, _json_bytes: &[u8]) -> Result<(), String> {
    Err("keychain unsupported on this platform".to_owned())
}

/// The `.credentials.json` path for `config_dir` (isolated `CLAUDE_CONFIG_DIR` or `~/.claude`).
pub(crate) fn credentials_file_path(config_dir: Option<&Path>) -> Option<PathBuf> {
    config_dir
        .map(Path::to_path_buf)
        .or_else(|| super::home_dir().map(|home| home.join(".claude")))
        .map(|folder| folder.join(".credentials.json"))
}

/// Reads `.credentials.json` when it is a plain file (not a symlink) of bounded size.
pub(crate) fn read_raw_file(file: &Path) -> Option<RawCredentials> {
    let meta = std::fs::symlink_metadata(file).ok()?;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return None;
    }
    let mut parsed = parse_raw_credentials(&std::fs::read_to_string(file).ok()?)?;
    parsed.had_file = true;
    Some(parsed)
}

/// Picks the fresher credential when both macOS Keychain and `.credentials.json` exist.
pub(crate) fn pick_fresher(
    keychain: Option<RawCredentials>,
    file: Option<RawCredentials>,
) -> Option<RawCredentials> {
    match (keychain, file) {
        (Some(mut kc), Some(mut f)) => {
            let service = kc.keychain_service.clone();
            let kc_exp = kc.credentials.access_expires_ms.unwrap_or(0);
            let f_exp = f.credentials.access_expires_ms.unwrap_or(0);
            let file_wins = f_exp > kc_exp
                || (f_exp == kc_exp && f.refresh_token.is_some() && kc.refresh_token.is_none());
            if file_wins {
                f.had_keychain = true;
                f.had_file = true;
                f.keychain_service = service;
                Some(f)
            } else {
                kc.had_keychain = true;
                kc.had_file = true;
                Some(kc)
            }
        }
        (Some(kc), None) => Some(kc),
        (None, Some(f)) => Some(f),
        (None, None) => None,
    }
}

/// Reads the latest stored Claude Code credentials from macOS Keychain and `.credentials.json`.
pub(crate) async fn load_stored(config_dir: Option<&Path>) -> StoredRaw {
    let mut unreadable = false;
    let mut from_keychain: Option<RawCredentials> = None;
    for service in keychain_services(config_dir) {
        match keychain_read(&service).await {
            KeychainRead::Found(raw) => {
                if let Some(mut parsed) = parse_raw_credentials(&raw) {
                    parsed.had_keychain = true;
                    parsed.keychain_service = Some(service);
                    from_keychain = Some(parsed);
                    break;
                }
                // Keychain returned bytes that failed to parse (e.g., partial/in-flight update):
                // treat as unreadable rather than missing so we never falsely mark signed out.
                unreadable = true;
            }
            KeychainRead::Missing => {}
            KeychainRead::Unreadable => unreadable = true,
        }
    }
    let from_file = credentials_file_path(config_dir)
        .as_deref()
        .and_then(read_raw_file);
    match pick_fresher(from_keychain, from_file) {
        Some(found) => StoredRaw::found(found),
        None if unreadable => StoredRaw::Unknown,
        None => StoredRaw::None,
    }
}

/// Merges a refreshed OAuth token response into the existing raw JSON document, preserving all
/// non-token fields (`subscriptionType`, `rateLimitTier`, `profile`, `clientId`, `tokenAccount`).
pub(crate) fn merge_refreshed_doc(
    existing: &RawCredentials,
    response: &Value,
    now_ms: u64,
) -> Option<RawCredentials> {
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
    let expires_in_secs = response
        .get("expires_in")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)?;
    let expires_at_ms = now_ms.saturating_add((expires_in_secs * 1000.0).round() as u64);
    let refresh_expires_ms = response
        .get("refresh_token_expires_in")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|s| now_ms.saturating_add((s * 1000.0).round() as u64))
        .or(existing.credentials.refresh_expires_ms);
    let scopes: Vec<String> = response
        .get("scope")
        .and_then(Value::as_str)
        .map(|s| {
            s.split_whitespace()
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| existing.scopes.clone());

    let mut doc = existing.raw_doc.clone();
    let root = doc.as_object_mut()?;
    let oauth = root
        .entry("claudeAiOauth")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()?;
    oauth.insert(
        "accessToken".to_owned(),
        Value::String(access_token.clone()),
    );
    if let Some(ref rt) = new_refresh {
        oauth.insert("refreshToken".to_owned(), Value::String(rt.clone()));
    }
    oauth.insert("expiresAt".to_owned(), json!(expires_at_ms));
    if let Some(rt_exp) = refresh_expires_ms {
        oauth.insert("refreshTokenExpiresAt".to_owned(), json!(rt_exp));
    }
    if !scopes.is_empty() {
        oauth.insert("scopes".to_owned(), json!(scopes));
    }
    let mut updated = existing.clone();
    updated.credentials.token = access_token;
    updated.credentials.refreshable = new_refresh.is_some();
    updated.credentials.access_expires_ms = Some(expires_at_ms);
    updated.credentials.refresh_expires_ms = refresh_expires_ms;
    updated.refresh_token = new_refresh;
    updated.scopes = scopes;
    updated.raw_doc = doc;
    Some(updated)
}

/// Atomically writes `updated.raw_doc` to `.credentials.json` (`0600` temp + atomic rename).
pub(crate) fn write_credentials_file_atomic(file: &Path, doc: &Value) -> Result<(), String> {
    if let Ok(meta) = std::fs::symlink_metadata(file)
        && meta.file_type().is_symlink()
    {
        return Err("refusing to overwrite symlinked .credentials.json".to_owned());
    }
    let bytes = serde_json::to_vec(doc).map_err(|e| e.to_string())?;
    crate::disk::tree::write_atomic_if(file, &bytes, Some(0o600), 0o700, &|| true)
        .map_err(|fault| fault.message)?;
    Ok(())
}

/// Persists refreshed credentials consistently to every store Claude Code and Momo read for
/// `config_dir`: macOS Keychain (if Keychain held the account) AND `.credentials.json` (if present,
/// on non-macOS, or as fallback if Keychain write fails so a single-use rotated refresh token is
/// never lost).
async fn persist_stored(config_dir: Option<&Path>, updated: &RawCredentials) -> Result<(), String> {
    let bytes = serde_json::to_vec(&updated.raw_doc).map_err(|e| e.to_string())?;
    let mut wrote_any = false;
    let mut last_err = None;

    if updated.had_keychain {
        let services = updated
            .keychain_service
            .as_ref()
            .map(|s| vec![s.clone()])
            .unwrap_or_else(|| keychain_services(config_dir));
        for service in services {
            match keychain_write(&service, &bytes).await {
                Ok(()) => {
                    wrote_any = true;
                    break;
                }
                Err(err) => {
                    last_err = Some(err);
                }
            }
        }
    }

    let file_path = credentials_file_path(config_dir);
    let should_write_file = updated.had_file || !updated.had_keychain || !wrote_any;
    if should_write_file && let Some(file) = file_path.as_deref() {
        match write_credentials_file_atomic(file, &updated.raw_doc) {
            Ok(()) => wrote_any = true,
            Err(err) => last_err = Some(err),
        }
    }

    if wrote_any {
        Ok(())
    } else {
        Err(last_err.unwrap_or_else(|| "no credential store available".to_owned()))
    }
}

/// Exclusive cross-process file lock guard; releasing drops the OS file handle and unlocks.
struct FileLockGuard {
    _file: std::fs::File,
}

async fn acquire_file_lock(config_dir: Option<&Path>) -> Option<FileLockGuard> {
    let lock_dir = config_dir
        .map(Path::to_path_buf)
        .or_else(|| super::home_dir().map(|h| h.join(".claude")))?;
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

/// Waits briefly if Claude Code's own `proper-lockfile` directory (`.oauth_refresh.lock`) is live
/// so we do not race an in-flight refresh inside a running `claude` CLI process.
async fn wait_for_claude_cli_lock(config_dir: Option<&Path>) {
    let Some(dir) = config_dir
        .map(Path::to_path_buf)
        .or_else(|| super::home_dir().map(|h| h.join(".claude")))
    else {
        return;
    };
    let lock_dir = dir.join(CLAUDE_LOCK_DIR);
    let deadline = tokio::time::Instant::now() + CLAUDE_LOCK_WAIT_MAX;
    loop {
        let live = std::fs::symlink_metadata(&lock_dir)
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|mtime| std::time::SystemTime::now().duration_since(mtime).ok())
            .is_some_and(|age| age < CLAUDE_LOCK_STALE);
        if !live || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

/// Classifies an HTTP response from the OAuth token refresh endpoint.
///
/// Strictly separates permanent OAuth revocation/expiry (`invalid_grant`, `token_revoked`, etc.)
/// from transient rate limits (`429`), server errors (`5xx`), and other temporary failures.
#[cfg(test)]
pub(crate) fn classify_refresh_response(status: u16, body: &[u8]) -> RefreshHttpOutcome {
    classify_refresh_response_with_retry_after(status, body, None)
}

pub(crate) fn classify_refresh_response_with_retry_after(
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
    if matches!(status, 400 | 401 | 403) {
        let parsed = serde_json::from_slice::<Value>(body).ok();
        let error_code = parsed
            .as_ref()
            .and_then(|v| {
                v.get("error")
                    .and_then(Value::as_str)
                    .or_else(|| v.pointer("/error/type").and_then(Value::as_str))
                    .or_else(|| v.pointer("/error/code").and_then(Value::as_str))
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
            return RefreshHttpOutcome::PermanentAuth("signed_out".to_owned());
        }
    }
    RefreshHttpOutcome::Transient(format!("http:{status}"))
}

/// Builds the JSON POST body matching Claude Code's OAuth refresh request.
pub(crate) fn build_refresh_body(raw: &RawCredentials) -> Option<Vec<u8>> {
    let refresh_token = raw.refresh_token.as_deref()?;
    let client_id = raw.client_id.as_deref().unwrap_or(CLIENT_ID);
    let scope = if raw.scopes.is_empty() {
        DEFAULT_SCOPES.join(" ")
    } else {
        raw.scopes.join(" ")
    };
    serde_json::to_vec(&json!({
        "grant_type": "refresh_token",
        "refresh_token": refresh_token,
        "client_id": client_id,
        "scope": scope,
    }))
    .ok()
}

/// Sends one refresh POST to `url` through Momo's configured proxy with bounded timeout.
async fn post_refresh_http(user_data: &Path, url: &str, body: &[u8]) -> RefreshHttpOutcome {
    let proxy = super::proxy_for(user_data, url).await;
    let request = crate::http::Request {
        url,
        headers: &[
            ("content-type", "application/json"),
            ("accept", "application/json"),
            ("anthropic-beta", "oauth-2025-04-20"),
            ("user-agent", "claude-code/2.1.0"),
        ],
        body: Some(body),
        proxy: proxy.as_deref(),
    };
    match tokio::time::timeout(REFRESH_HTTP_TIMEOUT, crate::http::send(request)).await {
        Ok(Ok(answer)) => {
            let retry_after_ms =
                super::parse_retry_after_ms(answer.retry_after.as_deref(), crate::clock::now_ms());
            classify_refresh_response_with_retry_after(answer.status, &answer.body, retry_after_ms)
        }
        Ok(Err(_)) => RefreshHttpOutcome::Transient("unreachable".to_owned()),
        Err(_) => RefreshHttpOutcome::Transient("timeout".to_owned()),
    }
}

/// Whether `raw` is fresh enough to use without refreshing.
fn is_fresh(raw: &RawCredentials, now_ms: u64, force_if_token: Option<&str>) -> bool {
    if let Some(rejected) = force_if_token {
        return raw.credentials.token != rejected
            && raw
                .credentials
                .access_expires_ms
                .is_none_or(|at| at > now_ms);
    }
    raw.credentials
        .access_expires_ms
        .is_none_or(|at| at > now_ms.saturating_add(REFRESH_SKEW_MS))
}

/// Core double-checked, serialized OAuth refresh algorithm with injectable I/O for unit tests.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn ensure_fresh_with<Load, LoadFut, Save, SaveFut, Post, PostFut>(
    lock_key: &str,
    config_dir: Option<&Path>,
    force_if_token: Option<&str>,
    now_ms: impl Fn() -> u64,
    backoff_ms: &[u64],
    load: Load,
    save: Save,
    post: Post,
) -> EnsureOutcome
where
    Load: Fn() -> LoadFut,
    LoadFut: Future<Output = StoredRaw>,
    Save: Fn(RawCredentials) -> SaveFut,
    SaveFut: Future<Output = Result<(), String>>,
    Post: Fn(Vec<u8>) -> PostFut,
    PostFut: Future<Output = RefreshHttpOutcome>,
{
    // Fast path: avoid locking ONLY when a valid, non-expiring token is already stored.
    // Never declare Missing/Unknown outside the per-account lock (an external CLI may be mid-write).
    if force_if_token.is_none()
        && let StoredRaw::Found(raw) = load().await
        && is_fresh(&raw, now_ms(), None)
    {
        return EnsureOutcome::Ready(raw.credentials);
    }

    // Serialize per account: in-process async mutex + cross-process OS file lock.
    let mutex = account_mutex(lock_key);
    let _in_proc_guard = mutex.lock().await;
    let _file_guard = acquire_file_lock(config_dir).await;
    wait_for_claude_cli_lock(config_dir).await;

    // Double-checked read under the locks: another worker or external `claude` CLI may have
    // already rotated the token while we waited.
    let latest = match load().await {
        StoredRaw::Found(raw) => raw,
        StoredRaw::None => return EnsureOutcome::Missing,
        StoredRaw::Unknown => return EnsureOutcome::Unknown,
    };

    let now = now_ms();
    if is_fresh(&latest, now, force_if_token) {
        return EnsureOutcome::Ready(latest.credentials);
    }

    if !latest.credentials.renewable(now) {
        let expired = latest
            .credentials
            .access_expires_ms
            .is_some_and(|at| at <= now)
            || force_if_token.is_some();
        return if expired {
            EnsureOutcome::AuthExpired("signed_out".to_owned())
        } else {
            // Still valid within skew window; cannot pre-refresh without a refresh token.
            EnsureOutcome::Ready(latest.credentials)
        };
    }

    let Some(body) = build_refresh_body(&latest) else {
        return EnsureOutcome::Transient("credential".to_owned());
    };

    let attempted_access = latest.credentials.token.clone();
    let attempted_refresh = latest.refresh_token.clone();

    let mut attempt = 0usize;
    loop {
        match post(body.clone()).await {
            RefreshHttpOutcome::Ok(response) => {
                let Some(updated) = merge_refreshed_doc(&latest, &response, now_ms()) else {
                    return EnsureOutcome::Transient("unreadable".to_owned());
                };
                if save(updated.clone()).await.is_err() {
                    // Persist failed, but we still hold the freshly issued access token in memory
                    // for this read; report transient failure only if persist failed? Returning
                    // Ready still lets this call work, though logging helps diagnosis.
                    eprintln!(
                        "[claude_oauth] warning: failed to persist refreshed Claude credentials"
                    );
                }
                return EnsureOutcome::Ready(updated.credentials);
            }
            RefreshHttpOutcome::RateLimited(retry_after_ms) => {
                // If access token is still valid (we only tried proactive skew refresh), keep going!
                let now_after = now_ms();
                if force_if_token.is_none()
                    && latest
                        .credentials
                        .access_expires_ms
                        .is_none_or(|at| at > now_after)
                {
                    return EnsureOutcome::Ready(latest.credentials);
                }
                return EnsureOutcome::RateLimited(retry_after_ms);
            }
            RefreshHttpOutcome::PermanentAuth(code) => {
                // Mid-refresh race recovery: an external `claude` CLI process may have rotated
                // the single-use refresh token while our POST was in flight. Wait briefly if
                // Claude Code's own lock is live, then re-read before declaring signed out!
                wait_for_claude_cli_lock(config_dir).await;
                if let StoredRaw::Found(reread) = load().await {
                    let rotated = reread.refresh_token != attempted_refresh
                        || (reread.credentials.token != attempted_access
                            && reread
                                .credentials
                                .access_expires_ms
                                .is_none_or(|at| at > now_ms()));
                    if rotated && reread.credentials.usable(now_ms()) {
                        return EnsureOutcome::Ready(reread.credentials);
                    }
                }
                return EnsureOutcome::AuthExpired(code);
            }
            RefreshHttpOutcome::Transient(code) => {
                if let Some(&delay_ms) = backoff_ms.get(attempt) {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    // Re-check before retrying: another process may have refreshed in the meantime.
                    if let StoredRaw::Found(reread) = load().await
                        && is_fresh(&reread, now_ms(), force_if_token)
                    {
                        return EnsureOutcome::Ready(reread.credentials);
                    }
                    continue;
                }
                // If access token is still valid (we only tried proactive skew refresh), keep going!
                let now_after = now_ms();
                if force_if_token.is_none()
                    && latest
                        .credentials
                        .access_expires_ms
                        .is_none_or(|at| at > now_after)
                {
                    return EnsureOutcome::Ready(latest.credentials);
                }
                return EnsureOutcome::Transient(code);
            }
        }
    }
}

/// Ensures the Claude Code account at `config_dir` holds a fresh OAuth access token, refreshing
/// at most once across concurrent Momo tasks and external processes.
pub(crate) async fn ensure_fresh(
    config_dir: Option<&Path>,
    user_data: &Path,
    force_if_token: Option<&str>,
) -> EnsureOutcome {
    let key = lock_key(config_dir);
    ensure_fresh_with(
        &key,
        config_dir,
        force_if_token,
        crate::clock::now_ms,
        REFRESH_BACKOFF_MS,
        || load_stored(config_dir),
        |updated| async move { persist_stored(config_dir, &updated).await },
        |body| async move { post_refresh_http(user_data, TOKEN_URL, &body).await },
    )
    .await
}

/// Pre-flight token refresh before spawning a `claude` CLI process (`claude -p`, model catalog
/// probe, or `claude auth status`).
///
/// Serializes parallel Claude workers so they do not race on the same single-use `refresh_token`.
/// Never blocks CLI launch on missing credentials (e.g. API key / test fixtures) or transient
/// network blips; only returns `Err(code)` if a confirmed permanent OAuth expiry (`invalid_grant`)
/// occurred on an expired token.
pub(crate) async fn preflight_for_cli(
    config_dir: Option<&Path>,
    user_data: &Path,
) -> Result<(), String> {
    match ensure_fresh(config_dir, user_data, None).await {
        EnsureOutcome::Ready(_)
        | EnsureOutcome::Missing
        | EnsureOutcome::Unknown
        | EnsureOutcome::Transient(_)
        | EnsureOutcome::RateLimited(_) => Ok(()),
        EnsureOutcome::AuthExpired(code) => Err(code),
    }
}

/// Whether `config_dir` currently has usable Claude OAuth credentials in EITHER macOS Keychain OR
/// `.credentials.json` (used by `accounts/store.rs` verification so a stale `.credentials.json`
/// never masks a freshly rotated Keychain item).
pub(crate) async fn has_usable_credentials(config_dir: &Path) -> Option<bool> {
    let now = crate::clock::now_ms();
    match load_stored(Some(config_dir)).await {
        StoredRaw::Found(raw) => Some(raw.credentials.usable(now)),
        StoredRaw::None => Some(false),
        StoredRaw::Unknown => None,
    }
}
