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

use std::future::Future;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde_json::{Map, Value, json};

use super::codex::Tokens;
use super::oauth::{self, OAuthRecord};

/// OpenAI Auth0 OAuth token endpoint used by Codex CLI.
pub(crate) const TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
/// Codex CLI's public OAuth client id.
pub(crate) const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
/// OAuth scopes requested when refreshing a Codex ChatGPT sign-in.
const REFRESH_SCOPE: &str = "openid profile email";

const LOCK_NAMESPACE: &str = "codex";

/// What reading an account's stored Codex `auth.json` found.
pub(crate) type StoredCodex = oauth::StoredToken<RawCodexAuth>;
/// Outcome of ensuring fresh Codex OAuth credentials.
pub(crate) type CodexEnsureOutcome = oauth::EnsureOutcome<Tokens>;
/// Outcome of a single HTTP POST to the Codex OAuth token endpoint.
pub(crate) type CodexRefreshHttpOutcome = oauth::RefreshHttpOutcome;

/// Resolves the Codex home directory (explicit `codex_home`, env `$CODEX_HOME`, or `~/.codex`).
pub(crate) fn codex_home_dir(codex_home: Option<&Path>) -> Option<PathBuf> {
    codex_home
        .map(Path::to_path_buf)
        .or_else(|| {
            std::env::var_os("CODEX_HOME")
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| super::home_dir().map(|home| home.join(".codex")))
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

impl OAuthRecord for RawCodexAuth {
    type Credentials = Tokens;

    fn access_token(&self) -> &str {
        &self.tokens.access_token
    }

    fn refresh_token(&self) -> Option<&str> {
        self.refresh_token.as_deref()
    }

    fn access_expires_ms(&self) -> Option<u64> {
        self.tokens.access_expires_ms
    }

    fn renewable(&self, _now_ms: u64) -> bool {
        self.refresh_token.is_some()
    }

    fn usable(&self, now_ms: u64) -> bool {
        RawCodexAuth::usable(self, now_ms)
    }

    fn build_refresh_body(&self) -> Option<Vec<u8>> {
        build_refresh_body(self)
    }

    fn merge_refreshed(&self, response: &Value, now_ms: u64) -> Option<Self> {
        merge_refreshed_doc(self, response, now_ms)
    }

    fn into_credentials(self) -> Tokens {
        self.tokens
    }

    fn log_label() -> &'static str {
        "codex_oauth"
    }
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
    codex_home_dir(codex_home).map(|home| home.join("auth.json"))
}

/// Reads `auth.json` when it is a plain file (not a symlink) of bounded size.
pub(crate) fn read_raw_file(file: &Path) -> Option<RawCodexAuth> {
    parse_raw_auth(&oauth::read_plain_file(file)?)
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
    oauth::write_json_atomic(file, doc, true, "auth.json")
}

/// Classifies an HTTP response from the Codex OAuth token refresh endpoint.
#[cfg(test)]
pub(crate) fn classify_refresh_response(
    status: u16,
    body: &[u8],
    retry_after_ms: Option<u64>,
) -> CodexRefreshHttpOutcome {
    oauth::classify_refresh_response(status, body, retry_after_ms)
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
    oauth::post_refresh_http(
        user_data,
        url,
        &[
            ("content-type", "application/json"),
            ("accept", "application/json"),
            ("user-agent", "codex-cli"),
        ],
        body,
    )
    .await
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
    oauth::ensure_fresh_core(
        LOCK_NAMESPACE,
        lock_key,
        codex_home_dir(codex_home),
        force_if_token,
        now_ms,
        backoff_ms,
        || async {},
        load,
        save,
        post,
    )
    .await
}

/// Ensures the Codex account at `codex_home` holds a fresh ChatGPT OAuth access token, refreshing
/// at most once across concurrent Momo tasks and external `codex` processes.
pub(crate) async fn ensure_fresh(
    codex_home: Option<&Path>,
    user_data: &Path,
    force_if_token: Option<&str>,
) -> CodexEnsureOutcome {
    let key = oauth::lock_key(codex_home, "__host_codex__");
    let file = auth_file_path(codex_home);
    ensure_fresh_with(
        &key,
        codex_home,
        force_if_token,
        crate::clock::now_ms,
        oauth::REFRESH_BACKOFF_MS,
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
