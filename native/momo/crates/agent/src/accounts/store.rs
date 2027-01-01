//! Core account registry, per-account isolation, CLI login/import management,
//! and orchestration configuration store.

mod reconsent;
mod role_sync;

use crate::relock::Relock;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{oneshot, watch};

use crate::agent::backends::antigravity::{
    AGY_VERSION_TIMEOUT, materialize_antigravity_auth, probe_agy_version,
    probe_uncached_cli_version, require_file_storage,
};
use crate::agent::backends::detect::{
    AMBIENT_AUTH_ENV_VARS, CliCommandSpec, DiscoveryEnv, build_tokio_command, detect_cli_in,
    probe_host_environment_in, spawn_managed_child,
};
use crate::agent::backends::direct_api::validate_direct_api_url;
use crate::agent::journal::now_unix_ms;
use crate::agent::service::redact_secrets;
use crate::agent::types::{BackendId, DirectApiProvider, ProviderCliKind};
use crate::disk::tree::{quarantine, read_backup, read_optional, write_durable_bytes, write_json};
use crate::server::Fault;

use super::cleanup::{self, ProfileUsers};
use super::models::{clean_catalog, curated_models_for, placeholder};
use super::secrets::SecretVault;
use super::types::{
    AccountIdentity, AccountModelDescriptor, AccountModelRef, AccountMutationResponse,
    AccountRuntimeKind, AccountStatus, AccountStorageSpec, AccountStorageSummary,
    AccountsListResponse, AddApiRequest, AddCliCancelResponse, AddCliStartRequest,
    AddCliStartResponse, AddOmpRequest, CliAddMode, CliLoginStatusResponse, OmpAddMode,
    OrchestrationConfig, OrchestrationGetResponse, OrchestrationUpdateResponse, ProbeHostResponse,
    RegisteredAccount, RemoveAccountResponse, ResolvedAccountSession, StoredAccount,
    UpdateAccountRequest,
};

const ACCOUNTS_FILE_NAME: &str = "accounts.json";
const ORCHESTRATION_FILE_NAME: &str = "orchestration.json";
/// v2 (Dec 2026): from this version on, an OMP account sharing the host's `~/.omp`
/// (`OmpProfile { isolated: false }`) exists only because the person picked "existing host" in
/// Settings › Accounts. A v1 file's host-`~/.omp` OMP account may instead come from the removed
/// v0.1 upgrade migration (`accounts-bridge.ts`), which registered one on its own whenever the
/// profile had a `defaultAgentBackend` pref and no `accounts.json`, and so exposed every legacy
/// (ompdesk-era) credential in `~/.omp` as a connected Momo account. Loading a v1 file drops those
/// accounts ([`drop_unconsented_host_omp_accounts`]); they own no Momo-side folder or secret, so
/// nothing outside `accounts.json` and `orchestration.json` changes and `~/.omp` is never touched.
const ACCOUNTS_SCHEMA_VERSION: u32 = 2;
const ORCHESTRATION_SCHEMA_VERSION: u32 = 1;
const REAUTH_STAGING_DIR: &str = ".reauth-login";
const MAX_LABEL_LEN: usize = 120;
/// How long a model refresh waits for a missing CLI to install (the install itself goes on if it gives up).
const CATALOG_CLI_INSTALL_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const CATALOG_TIMEOUT: Duration = Duration::from_secs(20);
const INITIAL_AUTH_URL_WAIT_MS: u64 = 1_200;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccountsDocument {
    version: u32,
    revision: u64,
    accounts: Vec<StoredAccount>,
}

impl Default for AccountsDocument {
    fn default() -> Self {
        Self {
            version: ACCOUNTS_SCHEMA_VERSION,
            revision: 0,
            accounts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrchestrationDocument {
    version: u32,
    revision: u64,
    config: OrchestrationConfig,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    role_sync: role_sync::Roles,
    // Local-only edits still supersede a delayed offer of the previous pick.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    local_role_times: BTreeMap<String, u64>,
}

impl Default for OrchestrationDocument {
    fn default() -> Self {
        Self {
            version: ORCHESTRATION_SCHEMA_VERSION,
            revision: 0,
            config: OrchestrationConfig::default(),
            role_sync: BTreeMap::new(),
            local_role_times: BTreeMap::new(),
        }
    }
}

struct PendingCliLogin {
    account_id: String,
    owner_key: String,
    staging_dir: Option<PathBuf>,
    account_dir: PathBuf,
    fresh_account: bool,
    login_input: Option<tokio::process::ChildStdin>,
    cancel_tx: Option<oneshot::Sender<()>>,
    exit_rx: watch::Receiver<bool>,
    device_code: Arc<StdMutex<Option<String>>>,
    auth_url: Arc<StdMutex<Option<String>>>,
    cancelling: bool,
}

#[derive(Debug, Clone)]
struct TerminalCliLogin {
    owner_key: String,
    response: CliLoginStatusResponse,
}

const CLI_LOGIN_CANCELLED: &str = "CLI sign-in was cancelled.";

impl CliLoginStatusResponse {
    fn not_found(login_id: &str) -> Self {
        Self {
            device_code: None,
            login_id: login_id.to_owned(),
            account_id: None,
            auth_url: None,
            status: "not_found".to_owned(),
            error: Some("login session not found".to_owned()),
        }
    }
}

const PENDING_CLEANUP_FILE_NAME: &str = "accounts-pending-cleanup.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct PendingAccountCleanup {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secret_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relative_dir: Option<String>,
}

/// Validates a `customBaseUrl` for a registered Direct API account:
/// - Rejects invalid URLs, non-http/https schemes, and plaintext `http://` on non-loopback hosts with auth
/// - Rejects embedded URL userinfo (`user:pass@`), query strings (`?...`), and fragments (`#...`)
///   so auth tokens or arbitrary query params can never be embedded in `accounts.json` or IPC wire data.
pub fn validate_account_custom_base_url(raw_url: &str, has_auth: bool) -> Result<(), String> {
    let (parsed, _, _) =
        validate_direct_api_url(raw_url, has_auth).map_err(|err| err.to_string())?;
    if parsed.query().is_some() {
        return Err("customBaseUrl must not contain a query string".to_owned());
    }
    if parsed.fragment().is_some() {
        return Err("customBaseUrl must not contain a URL fragment".to_owned());
    }
    Ok(())
}

/// Normalizes an optional base URL for exact equality comparison (trimmed, trailing `/` stripped).
pub fn normalize_base_url(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_end_matches('/').to_owned())
}

/// Verifies that no symlink exists along `<userData>/accounts` .. `target` and that canonicalized
/// existing prefixes remain strictly contained under `<userData>/accounts`.
pub fn verify_no_symlink_escape(user_data: &Path, target: &Path) -> Result<PathBuf, String> {
    let root = user_data.join("accounts");
    if let Ok(meta) = fs::symlink_metadata(&root)
        && meta.file_type().is_symlink()
    {
        return Err("refusing to follow symlink at managed accounts root".to_owned());
    }
    let rel = target
        .strip_prefix(&root)
        .map_err(|_| "isolated account path escaped accounts root".to_owned())?;
    if rel.as_os_str().is_empty() {
        return Err("isolated account path must identify a subdirectory".to_owned());
    }

    let mut cur = root.clone();
    let mut deepest_existing: Option<PathBuf> = root.exists().then(|| root.clone());
    for component in rel.components() {
        let Component::Normal(seg) = component else {
            return Err("isolated account path contains forbidden traversal component".to_owned());
        };
        cur.push(seg);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(
                        "refusing to follow symlink inside managed accounts directory".to_owned(),
                    );
                }
                // Windows can report NotFound for a child of a file. Only the leaf may be a file.
                if !meta.is_dir() && cur != target {
                    return Err("managed account path parent is not a directory".to_owned());
                }
                deepest_existing = Some(cur.clone());
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(format!("failed to inspect managed account path: {err}"));
            }
        }
    }

    if root.exists() {
        let canon_root = fs::canonicalize(&root)
            .map_err(|err| format!("failed to canonicalize managed accounts root: {err}"))?;
        if let Some(existing) = deepest_existing {
            let canon_existing = fs::canonicalize(&existing)
                .map_err(|err| format!("failed to canonicalize managed account path: {err}"))?;
            if !canon_existing.starts_with(&canon_root) {
                return Err(
                    "canonicalized isolated account path escaped managed accounts root".to_owned(),
                );
            }
            if existing == target && canon_existing == canon_root {
                return Err(
                    "canonicalized isolated account path resolved to accounts root".to_owned(),
                );
            }
        }
    }

    Ok(target.to_path_buf())
}

/// Validates `<userData>/accounts/<relative_dir>` lexically AND verifies no symlink escape exists on disk.
pub fn resolve_isolated_dir_verified(
    user_data: &Path,
    relative_dir: &str,
) -> Result<PathBuf, String> {
    let dir = resolve_isolated_dir(user_data, relative_dir)?;
    verify_no_symlink_escape(user_data, &dir)
}

/// Validates a single identifier segment (account ID or provider folder name) fail-closed.
pub fn validate_safe_segment(segment: &str) -> Result<(), String> {
    if segment.is_empty() || segment.len() > 128 {
        return Err("identifier must be between 1 and 128 characters".to_owned());
    }
    if segment == "." || segment == ".." {
        return Err("identifier must not be a relative path segment".to_owned());
    }
    if segment
        .bytes()
        .any(|b| matches!(b, b'\0' | b'\r' | b'\n' | b'/' | b'\\'))
    {
        return Err("identifier contains forbidden path or control characters".to_owned());
    }
    if !segment
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("identifier may only contain ASCII letters, digits, '-' and '_'".to_owned());
    }
    Ok(())
}

/// Validates and resolves `<userData>/accounts/<relative_dir>` fail-closed.
///
/// Rejects `..`, NUL, CR, LF, absolute paths, drive prefixes, and any escape outside
/// `<userData>/accounts/`.
pub fn resolve_isolated_dir(user_data: &Path, relative_dir: &str) -> Result<PathBuf, String> {
    if relative_dir.is_empty() {
        return Err("isolated account path must not be empty".to_owned());
    }
    if relative_dir
        .bytes()
        .any(|b| matches!(b, b'\0' | b'\r' | b'\n'))
    {
        return Err("isolated account path contains forbidden control characters".to_owned());
    }
    if relative_dir.contains('\\') {
        return Err("isolated account path must use forward slashes only".to_owned());
    }
    let rel = Path::new(relative_dir);
    if rel.is_absolute() {
        return Err("isolated account path must be relative to accounts root".to_owned());
    }
    let mut normalized = user_data.join("accounts");
    let mut depth = 0usize;
    for raw_seg in relative_dir.split('/') {
        validate_safe_segment(raw_seg)?;
        normalized.push(raw_seg);
        depth += 1;
    }
    for component in rel.components() {
        if !matches!(component, Component::Normal(_)) {
            return Err("isolated account path contains forbidden traversal component".to_owned());
        }
    }
    if depth == 0 {
        return Err("isolated account path must identify a subdirectory".to_owned());
    }
    let root = user_data.join("accounts");
    if !normalized.starts_with(&root) {
        return Err("isolated account path escaped accounts root".to_owned());
    }
    Ok(normalized)
}

/// Returns `true` when `key` is an environment variable carrying a filesystem path for isolation.
pub fn is_path_isolation_env_key(key: &str) -> bool {
    matches!(
        key,
        "CLAUDE_CONFIG_DIR"
            | "CODEX_HOME"
            | "ANTIGRAVITY_GEMINI_DIR"
            | "OMP_AGENT_DIR"
            | "PI_CODING_AGENT_DIR"
    )
}

/// Validates a single isolated environment variable entry fail-closed.
/// Only provider-specific isolation paths and fixed profile switches are accepted;
/// arbitrary extra env vars are rejected.
pub fn validate_isolated_env_entry(key: &str, value: &str) -> Result<(), String> {
    if key.is_empty()
        || key
            .bytes()
            .any(|b| matches!(b, b'=' | b'\0' | b'\r' | b'\n'))
    {
        return Err(format!("invalid isolated env var key `{key}`"));
    }
    if matches!(key, "OMP_PROFILE" | "PI_PROFILE") {
        return (value == "default")
            .then_some(())
            .ok_or_else(|| format!("isolated env var `{key}` must be `default`"));
    }
    if key == "AGY_CLI_FORCE_FILE_TOKEN_STORAGE" {
        if value == "true" {
            return Ok(());
        }
        return Err(format!("isolated env var `{key}` must be `true`"));
    }
    if !is_path_isolation_env_key(key) && key != "PI_CONFIG_DIR" {
        return Err(format!("unexpected non-isolation env var key `{key}`"));
    }
    if value.trim().is_empty() || value.bytes().any(|b| matches!(b, b'\0' | b'\r' | b'\n')) {
        return Err(format!(
            "invalid isolated env var value for `{key}` (empty or contains control characters)"
        ));
    }
    let path = Path::new(value);
    if key == "PI_CONFIG_DIR" {
        if !path.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err("PI_CONFIG_DIR must be relative to the host home".into());
        }
    } else if !path.is_absolute() {
        return Err(format!("isolated env var `{key}` must be an absolute path"));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!(
            "isolated env var `{key}` must not contain parent-dir traversal (`..`)"
        ));
    }
    Ok(())
}

/// Returns the canonical isolation environment variable name for a CLI backend.
pub const fn cli_isolation_env_var(cli: ProviderCliKind) -> Option<&'static str> {
    match cli {
        ProviderCliKind::ClaudeCode => Some("CLAUDE_CONFIG_DIR"),
        ProviderCliKind::Codex => Some("CODEX_HOME"),
        ProviderCliKind::Antigravity => Some("ANTIGRAVITY_GEMINI_DIR"),
        ProviderCliKind::GenericPty => None,
    }
}

/// Thread-safe multi-account registry and orchestration config manager rooted at `<userData>`.
pub struct AccountRegistry {
    user_data: PathBuf,
    vault: SecretVault,
    state: StdMutex<RegistryState>,
    claude_backfill_started: std::sync::atomic::AtomicBool,
    catalog_timer: std::sync::Once,
    pub(super) desktop_events: StdMutex<Option<crate::server::Events>>,
    catalog_jobs: StdMutex<HashMap<String, CatalogProbe>>,
    omp_sessions: StdMutex<HashMap<Option<String>, Weak<()>>>,
    cleanup_lock: StdMutex<()>,
    pending_logins: Arc<StdMutex<HashMap<String, PendingCliLogin>>>,
    terminal_logins: Arc<StdMutex<HashMap<String, TerminalCliLogin>>>,
    discovery_env_override: Option<DiscoveryEnv>,
    host_home_override: Option<PathBuf>,
}

const CATALOG_TTL: Duration = Duration::from_secs(15 * 60);
const CATALOG_CHANGED: &str = "Account changed during model discovery.";

type CatalogJob = watch::Receiver<Option<Result<(), String>>>;

struct CatalogProbe {
    result: CatalogJob,
    force: bool,
    cli_updated: bool,
}

struct Reauthentication {
    registry: Arc<AccountRegistry>,
    account: StoredAccount,
}

impl Drop for Reauthentication {
    fn drop(&mut self) {
        self.registry
            .state
            .relock()
            .reauthenticating
            .remove(&self.account.id);
    }
}

struct RegistryState {
    profile_users: HashMap<String, ProfileUsers>,
    reauthenticating: HashSet<String>,
    accounts_doc: AccountsDocument,
    orchestration_doc: OrchestrationDocument,
    accounts_loaded: bool,
    accounts_sanitization_dirty: bool,
    orchestration_loaded: bool,
}

impl RegisteredAccount {
    pub(crate) fn default_model(
        &self,
        coordinator: Option<&AccountModelRef>,
    ) -> Option<(String, Option<String>)> {
        use crate::agent::concrete_model;
        if let Some(role) = coordinator
            && role.account_id == self.id
            && let Some(id) = concrete_model(&role.model_id)
        {
            return Some((id.to_owned(), role.sub_provider.clone()));
        }
        self.cached_models.iter().find_map(|row| {
            Some((
                concrete_model(&row.id)?.to_owned(),
                row.sub_provider.clone(),
            ))
        })
    }
}

impl AccountRegistry {
    /// A legacy Claude selection names the row the CLI advertised as its default, which need
    /// not be first. Other providers and the stock @default selector have no such binding.
    pub fn claude_alias_model(&self, account_id: &str, id: &str) -> Option<String> {
        if !super::models::is_default_alias(id) {
            return None;
        }
        let account = self.get_account(account_id)?;
        super::models::claude_default(account.backend, &account.cached_models)
            .map(|row| row.id.clone())
    }

    /// A fallback never crosses account boundaries, or needs a provider refresh.
    pub fn default_model_for(&self, account_id: &str) -> Option<(String, Option<String>)> {
        let coordinator = self
            .orchestration_get()
            .ok()
            .and_then(|o| o.config.default_coordinator);
        self.get_account(account_id)?
            .default_model(coordinator.as_ref())
    }

    pub fn new(user_data: impl Into<PathBuf>) -> Self {
        let user_data = user_data.into();
        let vault = SecretVault::in_user_data(&user_data);
        Self {
            user_data,
            vault,
            state: StdMutex::new(RegistryState {
                profile_users: HashMap::new(),
                reauthenticating: HashSet::new(),
                accounts_doc: AccountsDocument::default(),
                orchestration_doc: OrchestrationDocument::default(),
                accounts_loaded: false,
                accounts_sanitization_dirty: false,
                orchestration_loaded: false,
            }),
            claude_backfill_started: Default::default(),
            catalog_timer: Default::default(),
            desktop_events: Default::default(),
            catalog_jobs: StdMutex::new(HashMap::new()),
            omp_sessions: StdMutex::default(),
            cleanup_lock: StdMutex::new(()),
            pending_logins: Arc::new(StdMutex::new(HashMap::new())),
            terminal_logins: Arc::new(StdMutex::new(HashMap::new())),
            discovery_env_override: None,
            host_home_override: None,
        }
    }

    pub fn with_discovery_env(mut self, env: DiscoveryEnv) -> Self {
        self.discovery_env_override = Some(env);
        self
    }

    pub fn with_host_home(mut self, home: impl Into<PathBuf>) -> Self {
        self.host_home_override = Some(home.into());
        self
    }

    pub fn user_data(&self) -> &Path {
        &self.user_data
    }

    pub fn accounts_file(&self) -> PathBuf {
        self.user_data.join(ACCOUNTS_FILE_NAME)
    }

    pub fn orchestration_file(&self) -> PathBuf {
        self.user_data.join(ORCHESTRATION_FILE_NAME)
    }

    pub fn vault(&self) -> &SecretVault {
        &self.vault
    }

    /// Avoid copying every provider's catalog for a disabled background role.
    /// A cold read, like launch_snapshot, must not create or repair a file.
    pub fn has_role_pool(&self, role: &str) -> bool {
        let state = self.state.relock();
        if state.orchestration_loaded {
            return state
                .orchestration_doc
                .config
                .role_models(role)
                .next()
                .is_some();
        }
        read_document::<OrchestrationDocument>(&self.orchestration_file(), Load::Strict)
            .is_ok_and(|(doc, _)| doc.config.role_models(role).next().is_some())
    }

    /// Read both inputs under one lock. A peer probe never initializes, repairs
    /// or refreshes the host's stores, and a corrupt file is a lookup failure.
    pub fn launch_snapshot(&self) -> Result<(Vec<RegisteredAccount>, OrchestrationConfig), String> {
        let state = self.state.relock();
        let mut cold;
        let accounts = if state.accounts_loaded {
            &state.accounts_doc.accounts
        } else {
            cold = read_accounts_doc(&self.accounts_file(), Load::Strict)?
                .doc
                .accounts;
            for account in &mut cold {
                self.fill_fallback_catalog(account);
            }
            &cold
        };
        let config = if state.orchestration_loaded {
            state.orchestration_doc.config.clone()
        } else {
            read_document::<OrchestrationDocument>(&self.orchestration_file(), Load::Strict)?
                .0
                .config
        };
        Ok((
            accounts.iter().map(StoredAccount::to_wire).collect(),
            resolved_config(config, accounts),
        ))
    }

    /// Read-only load of stored accounts from `<userData>/accounts.json` without creating files
    /// or auto-registering anything. Returns an empty list on a fresh install or corrupt file
    /// (never mutating disk).
    pub fn load_accounts_readonly(user_data: &Path) -> Vec<RegisteredAccount> {
        read_accounts_doc(&user_data.join(ACCOUNTS_FILE_NAME), Load::ReadOnly)
            .map(|loaded| {
                loaded
                    .doc
                    .accounts
                    .iter()
                    .map(StoredAccount::to_wire)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Read-only load of `<userData>/orchestration.json`. Returns defaults when absent or corrupt
    /// (never mutating disk).
    pub fn load_orchestration_readonly(user_data: &Path) -> OrchestrationConfig {
        read_document::<OrchestrationDocument>(
            &user_data.join(ORCHESTRATION_FILE_NAME),
            Load::ReadOnly,
        )
        .map(|(mut doc, _)| {
            let accounts = read_accounts_doc(&user_data.join(ACCOUNTS_FILE_NAME), Load::ReadOnly)
                .map(|loaded| loaded.doc.accounts)
                .unwrap_or_default();
            prune_missing_accounts(&mut doc.config, &accounts);
            resolve_legacy_models(&mut doc.config, &accounts);
            doc.config
        })
        .unwrap_or_default()
    }

    /// Initializes an empty `accounts.json` (`[]`) on a fresh install if absent, repairing a damaged document
    /// without registering any account.
    pub fn ensure_initialized(&self) -> Result<(), String> {
        let mut guard = self.state.relock();
        self.ensure_accounts_loaded(&mut guard)?;
        if !self.accounts_file().exists() {
            self.persist_accounts(&guard.accounts_doc)?;
        }
        Ok(())
    }

    /// Refreshes `cached_models` on OMP account(s) from a live OMP model catalog,
    /// normalizing provider-prefixed IDs to raw stock model IDs and dropping `@default`.
    pub fn sync_omp_models(&self, models: Vec<AccountModelDescriptor>) -> Result<bool, String> {
        self.sync_omp_models_for_account(None, models)
    }

    /// Refreshes `cached_models` strictly for `account_id` when supplied (never clobbering
    /// other isolated OMP accounts!). A catalog with no owner can only belong to
    /// an explicitly registered host, even when there is just one isolated account.
    pub fn sync_omp_models_for_account(
        &self,
        account_id: Option<&str>,
        models: Vec<AccountModelDescriptor>,
    ) -> Result<bool, String> {
        let (_matched, updated) = self.sync_omp_models_for_account_detailed(account_id, models)?;
        Ok(updated)
    }

    /// Like [`Self::sync_omp_models_for_account`], but returns `(matched_account, updated)` so RPC
    /// callers can distinguish "no matching OMP account existed" (`matched == false`) from
    /// "matching account already had the same cached catalog" (`matched == true, updated == false`).
    pub fn sync_omp_models_for_account_detailed(
        &self,
        account_id: Option<&str>,
        models: Vec<AccountModelDescriptor>,
    ) -> Result<(bool, bool), String> {
        let mut normalized: Vec<AccountModelDescriptor> = models
            .into_iter()
            .filter_map(|mut m| {
                let raw_id = crate::agent::concrete_model(&m.id)?;
                let mut sub = m
                    .sub_provider
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let mut prov = m.provider.trim().to_owned();
                let mut clean_id = raw_id.to_owned();
                // R6 P2-10: NEVER strip `openrouter/` from OpenRouter native IDs like
                // `openrouter/auto`, `openrouter/free`, etc. Only strip `<prefix>/` when the
                // prefix is a single-vendor upstream prefix matching `omp` or the vendor provider.
                if let Some((prefix, rest)) = raw_id.split_once('/')
                    && !prefix.is_empty()
                    && !rest.is_empty()
                    && !prefix.eq_ignore_ascii_case("openrouter")
                    && !prefix.eq_ignore_ascii_case("open_router")
                    && (prov.eq_ignore_ascii_case("omp")
                        || prov.eq_ignore_ascii_case(prefix)
                        || sub
                            .as_deref()
                            .is_some_and(|s| s.eq_ignore_ascii_case(prefix)))
                {
                    // A provider-qualified id such as vendor/default cannot stand alone.
                    if !placeholder(rest) {
                        clean_id = rest.to_owned();
                    }
                    if sub.is_none() {
                        sub = Some(prefix.to_owned());
                    }
                    if prov.is_empty() || prov.eq_ignore_ascii_case("omp") {
                        prov = prefix.to_owned();
                    }
                }
                if prov.is_empty() || prov.eq_ignore_ascii_case("omp") {
                    if let Some(sp) = &sub {
                        prov = sp.clone();
                    } else {
                        prov = "omp".to_owned();
                    }
                }
                if sub.is_none() && !prov.eq_ignore_ascii_case("omp") {
                    sub = Some(prov.clone());
                }
                super::models::omp_picker_efforts(&mut m.reasoning_efforts);
                m.id = clean_id;
                m.provider = prov;
                m.sub_provider = sub;
                // Computed for the wire only (`StoredAccount::to_wire`).
                m.speed_modes.clear();
                Some(m)
            })
            .collect();
        clean_catalog(BackendId::Omp, &mut normalized);
        if normalized.is_empty() {
            return Ok((false, false));
        }
        let (matched, changed) = {
            let mut guard = self.state.relock();
            self.ensure_accounts_loaded(&mut guard)?;
            let mut next_doc = guard.accounts_doc.clone();
            let mut matched = false;
            let mut updated = false;
            for acct in &mut next_doc.accounts {
                if acct.backend != BackendId::Omp {
                    continue;
                }
                let matches_target = match account_id {
                    Some(target_id) => acct.id == target_id,
                    None => matches!(
                        acct.storage_spec,
                        AccountStorageSpec::OmpProfile {
                            isolated: false,
                            ..
                        }
                    ),
                };
                if matches_target {
                    matched = true;
                    let before = std::mem::replace(&mut acct.cached_models, normalized.clone());
                    let previous_providers = acct.catalog.omp_providers.clone();
                    self.refresh_omp_profile(acct);
                    if acct.catalog.omp_providers != previous_providers
                        || acct.cached_models != before
                        || acct.catalog.models_source != super::types::ModelsSource::Live
                        || !acct.catalog.models_from_session
                    {
                        acct.catalog.models_source = super::types::ModelsSource::Live;
                        acct.catalog.models_from_session = true;
                        acct.catalog.models_refreshed_at = Some(now_unix_ms());
                        acct.updated_at_ms = now_unix_ms();
                        updated = true;
                    }
                }
            }
            if updated {
                self.commit_accounts(&mut guard, next_doc)?;
                guard.accounts_sanitization_dirty = false;
            }
            (matched, updated)
        };
        if changed {
            super::ipc::notify_accounts_changed(self, None, None);
        }
        Ok((matched, changed))
    }

    pub fn pending_cleanup_file(&self) -> PathBuf {
        self.user_data.join(PENDING_CLEANUP_FILE_NAME)
    }

    fn pending_cleanups(&self) -> Result<Vec<PendingAccountCleanup>, String> {
        match read_optional(&self.pending_cleanup_file()).map_err(|err| err.message)? {
            Some(bytes) => serde_json::from_slice(&bytes)
                .map_err(|err| format!("failed to parse pending cleanup queue: {err}")),
            None => Ok(Vec::new()),
        }
    }

    fn save_pending_cleanups(&self, items: &[PendingAccountCleanup]) -> Result<(), String> {
        let path = self.pending_cleanup_file();
        if items.is_empty() {
            return match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(err) => Err(err.to_string()),
            };
        }
        let bytes = serde_json::to_vec_pretty(items)
            .map_err(|err| format!("failed to serialize pending cleanup queue: {err}"))?;
        save_document::<Vec<PendingAccountCleanup>>(&path, &bytes)
            .map_err(|fault| format!("failed to persist pending cleanup queue: {}", fault.message))
    }

    fn record_pending_cleanup(&self, item: PendingAccountCleanup) -> Result<(), String> {
        let _lock = self.cleanup_lock.relock();
        let mut items = self.pending_cleanups()?;
        if !items.contains(&item) {
            items.push(item);
        }
        self.save_pending_cleanups(&items)
    }

    fn update_pending_cleanup(
        &self,
        original: &PendingAccountCleanup,
        replacement: Option<PendingAccountCleanup>,
    ) {
        let _lock = self.cleanup_lock.relock();
        let Ok(mut items) = self.pending_cleanups() else {
            return;
        };
        items.retain(|entry| entry != original);
        if let Some(rep) = replacement
            && (rep.secret_ref.is_some() || rep.relative_dir.is_some())
            && !items.contains(&rep)
        {
            items.push(rep);
        }
        let _ = self.save_pending_cleanups(&items);
    }

    /// Retries any deferred vault secret / isolated directory deletions recorded before/during
    /// `remove()`. Acquires `state` BEFORE `cleanup_lock` (same lock order as `remove()` and
    /// `ensure_accounts_loaded`) so concurrent deletes cannot race against a stale snapshot, and
    /// defers cleanup whenever `accounts.json` cannot be read (NEVER treating a read error as an
    /// empty active set!).
    pub fn sweep_pending_cleanups(&self) -> usize {
        let state = self.state.relock();
        let Ok(loaded) = read_accounts_doc(&self.accounts_file(), Load::Strict) else {
            return 0;
        };
        self.sweep_pending_cleanups_with_active(&loaded.doc.accounts, &state.profile_users)
    }

    /// Returns `true` if `accounts-pending-cleanup.json` still holds an unfinished cleanup
    /// tombstone for `account_id` (or if the queue file exists and cannot be read/parsed).
    fn has_pending_cleanup_for(&self, account_id: &str) -> bool {
        let _lock = self.cleanup_lock.relock();
        let Ok(items) = self.pending_cleanups() else {
            return true;
        };
        items
            .iter()
            .any(|item| item.account_id.as_deref() == Some(account_id))
    }

    /// A cancel can run again after the metadata was already removed. Never bypass a
    /// tombstone that is waiting on another user, even if the directory still exists.
    fn cleanup_cancelled_profile(&self, id: &str, dir: &Path) -> Result<(), String> {
        self.sweep_pending_cleanups();
        if self.has_pending_cleanup_for(id) {
            return Err(format!(
                "deferred cleanup for unverified account `{id}` is still pending"
            ));
        }
        cleanup::remove_profile(&self.user_data, dir)
    }

    fn sweep_pending_cleanups_with_active(
        &self,
        active_accounts: &[StoredAccount],
        users: &HashMap<String, ProfileUsers>,
    ) -> usize {
        let _lock = self.cleanup_lock.relock();
        let Ok(items) = self.pending_cleanups() else {
            return 0;
        };
        if items.is_empty() {
            return 0;
        }
        // R6 P1-6: Build live registered sets from `accounts.json` so a pre-commit tombstone left
        // behind by a crash before `accounts.json` changed can NEVER delete a still-registered
        // account's credentials or isolated profile directory!
        let active_ids: std::collections::HashSet<&str> =
            active_accounts.iter().map(|a| a.id.as_str()).collect();
        let active_secrets: std::collections::HashSet<&str> = active_accounts
            .iter()
            .filter_map(|a| a.storage_spec.secret_ref())
            .collect();
        let active_dirs: std::collections::HashSet<&str> = active_accounts
            .iter()
            .filter_map(|a| a.storage_spec.relative_dir())
            .collect();

        let mut remaining = Vec::new();
        let mut cleaned = 0usize;
        for item in items {
            let still_registered = item
                .account_id
                .as_deref()
                .is_some_and(|id| active_ids.contains(id))
                || item
                    .secret_ref
                    .as_deref()
                    .is_some_and(|sref| active_secrets.contains(sref))
                || item
                    .relative_dir
                    .as_deref()
                    .is_some_and(|rel| active_dirs.contains(rel));
            if still_registered {
                // Account still exists in `accounts.json`: drop the stale tombstone WITHOUT
                // deleting its vault secret or profile directory!
                continue;
            }
            // A concurrent cancellation sweep must not race the remover waiting for a reader.
            if item
                .account_id
                .as_ref()
                .and_then(|id| users.get(id))
                .is_some_and(|user| user.removing || user.busy())
            {
                remaining.push(item);
                continue;
            }
            let mut next_secret = item.secret_ref;
            let mut next_dir = item.relative_dir;
            if let Some(sref) = &next_secret
                && self.vault.remove(sref).is_ok()
            {
                next_secret = None;
            }
            if let Some(rel) = &next_dir
                && let Ok(dir) = resolve_isolated_dir_verified(&self.user_data, rel)
            {
                // A busy profile can reach deletion for the first time here.
                if rel
                    .strip_prefix("omp/")
                    .is_some_and(|id| Some(id) == item.account_id.as_deref())
                {
                    reconsent::preserve(&dir);
                }
                if cleanup::remove_profile(&self.user_data, &dir).is_ok() {
                    next_dir = None;
                }
            }
            if next_secret.is_none() && next_dir.is_none() {
                cleaned += 1;
            } else {
                remaining.push(PendingAccountCleanup {
                    account_id: item.account_id,
                    secret_ref: next_secret,
                    relative_dir: next_dir,
                });
            }
        }
        let _ = self.save_pending_cleanups(&remaining);
        cleaned
    }

    fn identity_dir(&self, account: &StoredAccount, kind: ProviderCliKind) -> Option<PathBuf> {
        let AccountStorageSpec::ManagedCliHome {
            isolated: true,
            relative_dir: Some(rel),
            ..
        } = &account.storage_spec
        else {
            return None;
        };
        if rel != &format!("{kind}/{}", account.id)
            || (kind == ProviderCliKind::Antigravity
                && account.storage_spec.secret_ref() != Some(account.id.as_str()))
        {
            return None;
        }
        resolve_isolated_dir_verified(&self.user_data, rel).ok()
    }

    fn stored_identity(&self, acct: &StoredAccount) -> Option<AccountIdentity> {
        let BackendId::ProviderCli(kind) = acct.backend else {
            return None;
        };
        let dir = self.identity_dir(acct, kind)?;
        match kind {
            ProviderCliKind::Codex => {
                let mut identity = codex_auth(&dir.join("auth.json"))
                    .as_ref()
                    .map(super::identity::codex)
                    .unwrap_or_default();
                if identity.plan_tier.is_none() {
                    identity.plan_tier =
                        crate::usage::book_for_dir(&self.user_data).account_plan_tier(&acct.id);
                }
                Some(identity)
            }
            ProviderCliKind::Antigravity if acct.identity.email.is_none() => {
                let token = self.vault.load(&acct.id).ok()??;
                Some(super::identity::antigravity(
                    &serde_json::from_str(&token).ok()?,
                ))
            }
            _ => None,
        }
    }

    /// A legacy Claude login may live in the CLI's per-config-dir keychain. Read its status
    /// once after sending the initial list. Never start an auth process under the registry lock.
    pub(super) fn backfill_claude(self: &Arc<Self>, list: &AccountsListResponse) {
        use std::sync::atomic::Ordering;
        if self.claude_backfill_started.swap(true, Ordering::Relaxed) {
            return;
        }
        let pending: Vec<_> = list
            .accounts
            .iter()
            .filter(|a| {
                a.backend == BackendId::ProviderCli(ProviderCliKind::ClaudeCode)
                    && a.status == AccountStatus::Ready
                    && (a.identity.email.is_none() || a.identity.plan_tier.is_none())
            })
            .cloned()
            .collect();
        self.refresh_claude_identity(pending);
    }

    fn refresh_claude_identity(self: &Arc<Self>, pending: Vec<RegisteredAccount>) {
        if pending.is_empty() {
            return;
        }
        let reg = Arc::clone(self);
        tokio::spawn(async move {
            let env = reg.effective_discovery_env();
            let kind = ProviderCliKind::ClaudeCode;
            let Some(bin) = detect_cli_in(BackendId::ProviderCli(kind), &env).binary_path else {
                return;
            };
            for snapshot in pending {
                let Some(_profile) = reg.use_profile(&snapshot.id) else {
                    continue;
                };
                let dir = {
                    let guard = reg.state.relock();
                    guard
                        .accounts_doc
                        .accounts
                        .iter()
                        .find(|a| a.id == snapshot.id)
                        .and_then(|a| reg.identity_dir(a, kind))
                };
                if let Some(dir) = dir
                    && dir.is_dir()
                    && let Some(identity) =
                        cli_profile_identity(kind, &bin, &dir, env.is_windows).await
                {
                    reg.merge_identity(&snapshot.id, kind, identity, |a, _| {
                        a.identity.email == snapshot.identity.email
                            && a.last_verified_at_ms == snapshot.last_verified_at_ms
                            && a.updated_at_ms == snapshot.updated_at_ms
                    });
                }
            }
        });
    }

    pub fn codex_account_read(&self, id: &str, home: &Path, result: &serde_json::Value) {
        self.merge_identity(
            id,
            ProviderCliKind::Codex,
            super::identity::codex_account(result),
            |_, dir| dir == home,
        );
    }

    pub fn merge_identity(
        &self,
        id: &str,
        kind: ProviderCliKind,
        found: AccountIdentity,
        current: impl FnOnce(&StoredAccount, &Path) -> bool,
    ) {
        if found.email.is_none() && found.plan_tier.is_none() {
            return;
        }
        let mut guard = self.state.relock();
        if self.ensure_accounts_loaded(&mut guard).is_err() {
            return;
        }
        let Some(pos) = guard.accounts_doc.accounts.iter().position(|a| {
            a.id == id
                && a.backend == BackendId::ProviderCli(kind)
                && a.status == AccountStatus::Ready
        }) else {
            return;
        };
        let account = &guard.accounts_doc.accounts[pos];
        if !self
            .identity_dir(account, kind)
            .is_some_and(|dir| current(account, &dir))
        {
            return;
        }
        let mut identity = account.identity.clone();
        if let Some(email) = found.email {
            if identity.email.as_ref() != Some(&email) {
                identity.plan_tier = None;
            }
            identity.email = Some(email);
        }
        if let Some(plan) = found.plan_tier {
            identity.plan_tier = Some(plan);
        }
        if identity == account.identity {
            return;
        }
        let mut next = guard.accounts_doc.clone();
        next.accounts[pos].identity = identity;
        if self.commit_accounts(&mut guard, next).is_ok() {
            drop(guard);
            super::ipc::notify_accounts_changed(self, None, None);
        }
    }

    /// What a usage read with the account's own sign-in found: refused (`signed_in` false), a ready account reads
    /// `NeedsAuth` from now on, so Settings › Accounts asks for a sign-in instead of showing it ready and no new tab,
    /// worker, role or fallback picks it; read (`signed_in` true), a `NeedsAuth` account is ready again (signed in
    /// outside Momo, then refreshed). Answers whether the status changed.
    pub fn record_sign_in(&self, id: &str, signed_in: bool) -> bool {
        let (from, to) = if signed_in {
            (AccountStatus::NeedsAuth, AccountStatus::Ready)
        } else {
            (AccountStatus::Ready, AccountStatus::NeedsAuth)
        };
        let mut guard = self.state.relock();
        if self.ensure_accounts_loaded(&mut guard).is_err() {
            return false;
        }
        let Some(pos) = guard
            .accounts_doc
            .accounts
            .iter()
            .position(|a| a.id == id && a.status == from)
        else {
            return false;
        };
        let now = now_unix_ms();
        let mut next = guard.accounts_doc.clone();
        let account = &mut next.accounts[pos];
        account.status = to;
        account.updated_at_ms = now;
        if signed_in {
            account.last_verified_at_ms = Some(now);
        }
        if self.commit_accounts(&mut guard, next).is_err() {
            return false;
        }
        drop(guard);
        if signed_in {
            crate::usage::book_for_dir(&self.user_data).clear_auth_failure(id);
            crate::usage::active::clear_account_pace(&self.user_data, id);
        } else {
            crate::agent::backends::shared_server::notify_account_changed(id);
        }
        super::ipc::notify_accounts_changed(self, None, None);
        true
    }

    /// A detached owner finishes a shared probe even if a requesting window closes.
    pub fn start_catalog(self: &Arc<Self>, id: String, force: bool) -> CatalogJob {
        self.request_catalog(id, force, false)
    }

    pub(super) fn refresh_updated_cli(self: &Arc<Self>, backend: BackendId) {
        let Ok(list) = self.list_with_catalog_refresh(false) else {
            return;
        };
        for account in list.accounts {
            if account.backend == backend
                && account.enabled
                && account.status == AccountStatus::Ready
            {
                self.request_catalog(account.id, true, true);
            }
        }
    }

    fn request_catalog(self: &Arc<Self>, id: String, force: bool, cli_updated: bool) -> CatalogJob {
        let mut jobs = self.catalog_jobs.relock();
        if let Some(job) = jobs.get_mut(&id) {
            job.force |= force;
            job.cli_updated |= cli_updated;
            return job.result.clone();
        }
        let (tx, rx) = watch::channel(None);
        jobs.insert(
            id.clone(),
            CatalogProbe {
                result: rx.clone(),
                force,
                cli_updated: false,
            },
        );
        let registry = self.clone();
        tokio::spawn(async move {
            loop {
                let force = {
                    let mut jobs = registry.catalog_jobs.relock();
                    let Some(job) = jobs.get_mut(&id) else { return };
                    job.cli_updated = false;
                    job.force
                };
                let result = match registry.prepare_catalog(&id).await {
                    Ok(timeout) => {
                        tokio::time::timeout(timeout, registry.discover_catalog(&id, force))
                            .await
                            .unwrap_or_else(|_| Err("Model discovery timed out.".into()))
                    }
                    Err(error) => Err(error),
                };
                let mut jobs = registry.catalog_jobs.relock();
                // A probe already running could still be answering from the old executable.
                // Manual clicks otherwise join it, except when it skipped or was superseded.
                if jobs.get(&id).is_some_and(|job| {
                    job.cli_updated
                        || (!force
                            && job.force
                            && (result == Ok(false)
                                || result.as_ref().is_err_and(|err| err == CATALOG_CHANGED)))
                }) {
                    continue;
                }
                tx.send_replace(Some(result.map(|_| ())));
                jobs.remove(&id);
                break;
            }
        });
        rx
    }

    pub fn revalidate_catalogs(self: &Arc<Self>, accounts: &[RegisteredAccount]) {
        self.schedule_catalogs(accounts, false);
    }

    pub(super) fn schedule_catalogs(
        self: &Arc<Self>,
        accounts: &[RegisteredAccount],
        force: bool,
    ) -> usize {
        let mut scheduled = 0;
        for account in accounts
            .iter()
            .filter(|a| a.enabled && a.status == AccountStatus::Ready)
        {
            self.start_catalog(account.id.clone(), force);
            scheduled += 1;
        }
        scheduled
    }

    /// Native desktops have no accounts.subscribe RPC client. Start discovery without
    /// blocking first paint on profile I/O or serializing an unused account snapshot.
    pub fn watch_desktop_catalogs(self: &Arc<Self>, events: crate::server::Events) {
        *self.desktop_events.relock() = Some(events);
        self.start_catalog_timer();
        let registry = self.clone();
        tokio::task::spawn_blocking(move || {
            if let Ok(list) = registry.list() {
                registry.backfill_claude(&list);
                registry.revalidate_catalogs(&list.accounts);
            }
        });
    }

    /// A core subscription survives closed pickers and windows. Reconnecting shares the registry's timer.
    pub(super) fn start_catalog_timer(self: &Arc<Self>) {
        self.catalog_timer.call_once(|| {
            let registry = Arc::downgrade(self);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(CATALOG_TTL).await;
                    let Some(registry) = registry.upgrade() else {
                        return;
                    };
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Ok(mut list) = registry.list() {
                            // A probe takes time: at the next tick a catalog written a few
                            // seconds after the previous tick still passes the freshness test.
                            // Refresh on cadence, keeping session-owned host extensions intact.
                            list.accounts.retain(|account| {
                                !(account.catalog.models_from_session
                                    && matches!(
                                        account.storage,
                                        AccountStorageSummary::OmpProfile { isolated: false }
                                    ))
                            });
                            registry.schedule_catalogs(&list.accounts, true);
                        }
                    })
                    .await;
                }
            });
        });
    }

    /// The provider directory is the probe's working directory. Every CLI inherits the OS home.
    pub(crate) async fn catalog_cli_env(
        &self,
        backend: BackendId,
        mut env: BTreeMap<String, String>,
    ) -> Result<(BTreeMap<String, String>, PathBuf, DiscoveryEnv), String> {
        let cwd = match backend {
            BackendId::ProviderCli(ProviderCliKind::Antigravity) => env
                .get("ANTIGRAVITY_GEMINI_DIR")
                .and_then(|path| Path::new(path).parent())
                .map(Path::to_owned),
            BackendId::ProviderCli(kind) => cli_isolation_env_var(kind)
                .and_then(|key| env.get(key))
                .map(PathBuf::from),
            BackendId::Omp => env
                .get("OMP_AGENT_DIR")
                .map(PathBuf::from)
                .or_else(|| self.effective_host_home()),
            _ => None,
        }
        .ok_or("Model discovery needs an account directory.")?;
        let mut discovery = self.effective_discovery_env();
        crate::agent::backends::detect::with_host_tool_env(&mut env).await;
        if self.discovery_env_override.is_none() && std::env::var_os("MOMO_TEST_CLI_DIRS").is_none()
        {
            discovery.use_spawn_path(&env);
        }
        Ok((env, cwd, discovery))
    }

    /// Before a CLI account's catalog probe: its CLI, looked for where the probe looks (the login shell's `PATH`
    /// first), installed when missing. The install is the CLI manager's own task, bounded here by
    /// [`CATALOG_CLI_INSTALL_TIMEOUT`]; giving up on it never cancels it.
    /// Allow the full cold version check before the first model request.
    async fn prepare_catalog(self: &Arc<Self>, id: &str) -> Result<Duration, String> {
        let Ok(session) = self.resolve_session(id) else {
            // The probe reports what is wrong with the account.
            return Ok(CATALOG_TIMEOUT);
        };
        if matches!(session.backend, BackendId::DirectApi(_)) {
            return Ok(CATALOG_TIMEOUT);
        }
        let timeout = CATALOG_TIMEOUT
            + if session.backend == BackendId::ProviderCli(ProviderCliKind::Antigravity) {
                AGY_VERSION_TIMEOUT
            } else {
                crate::agent::cli_manager::io::VERSION_TIMEOUT
            };
        if let BackendId::ProviderCli(kind) = session.backend
            && self.discovery_env_override.is_none()
            && let Ok((_, _, discovery)) = self
                .catalog_cli_env(session.backend, session.isolated_env)
                .await
        {
            tokio::time::timeout(
                CATALOG_CLI_INSTALL_TIMEOUT,
                crate::agent::cli_manager::ensure_cli_available_in(kind, Some(discovery)),
            )
            .await
            .map_err(|_| "Installing the provider CLI took too long.".to_owned())??;
        }
        Ok(timeout)
    }

    /// A ready local OMP lane holds this until it exits or changes accounts. Unbound
    /// lanes supply every shared host registration, as in `sync_omp_models_for_account`.
    pub fn hold_omp_catalog(&self, account: Option<String>) -> Arc<()> {
        let mut sessions = self.omp_sessions.relock();
        sessions.retain(|_, session| session.strong_count() != 0);
        let lease = sessions.entry(account).or_default();
        lease.upgrade().unwrap_or_else(|| {
            let active = Arc::new(());
            *lease = Arc::downgrade(&active);
            active
        })
    }

    fn omp_catalog_active(&self, id: &str) -> bool {
        self.omp_sessions.relock().iter().any(|(account, session)| {
            account.as_deref().is_none_or(|owner| owner == id) && session.strong_count() != 0
        })
    }

    async fn discover_catalog(self: &Arc<Self>, id: &str, force: bool) -> Result<bool, String> {
        use super::types::{CatalogStamp, ModelsSource};
        let _profile = self.use_profile(id).ok_or("Account not found.")?;
        let account = self.get_account(id).ok_or("Account not found.")?;
        let session = self.resolve_session(id)?;
        let host_omp = matches!(
            account.storage,
            AccountStorageSummary::OmpProfile { isolated: false }
        );
        // A persisted session catalog can outlive its last lane, even across restarts.
        // Preserve extension models on passive reads and while a lane still owns them.
        if host_omp
            && account.catalog.models_from_session
            && (!force || self.omp_catalog_active(id))
        {
            return Ok(false);
        }
        let fresh = !force
            && account.catalog.models_source == ModelsSource::Live
            && account.catalog.models_refreshed_at.is_some_and(|t| {
                Duration::from_millis(now_unix_ms().saturating_sub(t)) < CATALOG_TTL
            });
        let mut version = None;
        // Claude Code answered from its built-in list (its server catalog unreachable), not the account's catalog.
        let mut builtin = false;
        let mut models = match session.backend {
            BackendId::DirectApi(p) => {
                if fresh {
                    return Ok(false);
                }
                let key = self.resolve_api_key_for(
                    id,
                    session.backend,
                    session.custom_base_url.as_deref(),
                )?;
                super::live::direct(p, session.custom_base_url.as_deref(), key).await?
            }
            backend => {
                let (mut env, home, mut discovery) =
                    self.catalog_cli_env(backend, session.isolated_env).await?;
                if self.discovery_env_override.is_none()
                    && let BackendId::ProviderCli(kind) = backend
                {
                    // Found at once when `ensure_catalog_cli` installed it, or the person has it.
                    crate::agent::cli_manager::ensure_cli_available_in(
                        kind,
                        Some(discovery.clone()),
                    )
                    .await?;
                    let installed = self.effective_discovery_env();
                    discovery.managed_dirs = installed.managed_dirs;
                    discovery.managed_first = installed.managed_first;
                }
                let binary = detect_cli_in(backend, &discovery)
                    .binary_path
                    .ok_or("Provider CLI is missing.")?;
                let semver = if backend == BackendId::ProviderCli(ProviderCliKind::Antigravity) {
                    let semver = probe_agy_version(&binary, discovery.is_windows, &env).await;
                    Some(require_file_storage(semver).map_err(|e| e.to_string())?)
                } else {
                    probe_uncached_cli_version(&binary, discovery.is_windows, &env).await
                };
                version = semver.map(|(a, b, c)| format!("{a}.{b}.{c}"));
                // The registry stamps a successful initialize, which can itself be a cached
                // answer. Claude Code's copy has an independent lifetime inside this account.
                let claude = backend == BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
                let before = if claude {
                    self.claude_cache_in(&home, version.as_deref())
                } else {
                    None
                };
                if fresh
                    && version.is_some()
                    && version == account.catalog.models_cli_version
                    && !before.as_ref().is_some_and(|copy| {
                        copy.fetched_at > account.catalog.models_refreshed_at.unwrap_or_default()
                            || copy.stale_at.is_some_and(|t| t <= now_unix_ms())
                    })
                    && !(backend == BackendId::ProviderCli(ProviderCliKind::Codex)
                        && super::models::codex_cache_newer(
                            &self.user_data,
                            &home,
                            account.catalog.models_refreshed_at,
                        ))
                {
                    return Ok(false);
                }
                let scratch;
                let mut cwd = Path::new(&home);
                let _lease = if backend == BackendId::ProviderCli(ProviderCliKind::Antigravity) {
                    // session/new writes an empty conversation. Keep it and its refreshed token in
                    // this account’s private scratch directory until the probe process exits.
                    scratch = tempfile::tempdir_in(cwd)
                        .map_err(|_| "Could not prepare the account catalog directory.")?;
                    cwd = scratch.path();
                    env.extend(agy_env(cwd)?);
                    env.insert("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into());
                    Some(
                        materialize_antigravity_auth(self.clone(), id, &env)
                            .map_err(|e| e.to_string())?,
                    )
                } else {
                    None
                };
                let probe = || super::live::cli(&binary, backend, cwd, &env, discovery.is_windows);
                let (mut models, mut from_builtin) = probe().await?;
                // A refresh can finish between the reply and process exit. Ask once more if
                // an alias now points elsewhere. Only the CLI decides what the account can run.
                if let Some(before) = before
                    && let Some(after) = self.claude_cache_in(&home, version.as_deref())
                    && after.fetched_at > before.fetched_at
                    && after.alias_targets.iter().any(|(alias, target)| {
                        models
                            .iter()
                            .any(|m| m.answers_to(alias) && !m.answers_to(target))
                    })
                {
                    (models, from_builtin) = probe().await?;
                }
                builtin = from_builtin;
                models
            }
        };
        let mut seen = std::collections::HashSet::new();
        models.retain(|m| seen.insert((m.sub_provider.clone(), m.id.clone())));
        let mut guard = self.state.relock();
        let mut doc = guard.accounts_doc.clone();
        let acct = doc
            .accounts
            .iter_mut()
            .find(|a| {
                a.id == id
                    && a.enabled
                    && a.updated_at_ms == account.updated_at_ms
                    && a.custom_base_url == account.custom_base_url
            })
            .ok_or(CATALOG_CHANGED)?;
        // A host session's catalog that arrived meanwhile is the fuller one: the probe's answer is not written over it.
        if host_omp
            && acct.catalog.models_from_session
            && (acct.catalog != account.catalog || self.omp_catalog_active(id))
        {
            return Ok(false);
        }
        if acct.backend == BackendId::ProviderCli(ProviderCliKind::Codex)
            && let Some(cache) = self.codex_models(acct)
        {
            for m in &mut models {
                if let Some(extra) = cache.iter().find(|c| c.id == m.id) {
                    m.context_window = m.context_window.or(extra.context_window);
                }
            }
        }
        // Only a built-in list is completed: a server catalog is the account's list as it is now, and a model it
        // left out (retired, hidden) never comes back from an older copy. A server catalog row that omitted
        // `contextWindow` still backfills it from the copy without changing membership.
        if acct.backend == BackendId::ProviderCli(ProviderCliKind::ClaudeCode)
            && let Some(cache) = self.claude_cache_models(acct, version.as_deref())
        {
            if builtin {
                models = super::models::complete_claude_catalog(models, &cache);
            } else {
                for m in &mut models {
                    if m.context_window.is_none()
                        && let Some(extra) = cache.models.iter().find(|c| m.answers_to(&c.id))
                    {
                        m.context_window = extra.context_window;
                    }
                }
            }
        }
        clean_catalog(acct.backend, &mut models);
        if models.is_empty() {
            return Err("Provider returned no models.".into());
        }
        acct.cached_models = models;
        acct.catalog = CatalogStamp {
            models_source: ModelsSource::Live,
            models_refreshed_at: Some(now_unix_ms()),
            models_cli_version: version,
            models_from_session: false,
            omp_providers: None,
        };
        self.refresh_omp_profile(acct);
        self.commit_accounts(&mut guard, doc)?;
        drop(guard);
        super::ipc::notify_accounts_changed(self, None, None);
        Ok(true)
    }

    /// The newest copy Claude Code keeps of this account's server model catalog, in the account's own config dir
    /// (`cache/model-catalog/*-cc.json`; `models::claude_cache_models`). The newest readable copy decides, even one
    /// that adds no model: an older copy is never read in its place.
    fn claude_cache_models(
        &self,
        account: &StoredAccount,
        cli_version: Option<&str>,
    ) -> Option<super::models::ClaudeCatalogCopy> {
        if account.backend != BackendId::ProviderCli(ProviderCliKind::ClaudeCode) {
            return None;
        }
        let dir =
            resolve_isolated_dir_verified(&self.user_data, account.storage_spec.relative_dir()?)
                .ok()?;
        self.claude_cache_in(&dir, cli_version)
    }

    fn claude_cache_in(
        &self,
        dir: &Path,
        cli_version: Option<&str>,
    ) -> Option<super::models::ClaudeCatalogCopy> {
        let catalogs =
            verify_no_symlink_escape(&self.user_data, &dir.join("cache").join("model-catalog"))
                .ok()?;
        fs::read_dir(catalogs)
            .ok()?
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|n| n.ends_with("-cc.json"))
                    && entry.file_type().is_ok_and(|t| t.is_file())
            })
            .filter_map(|entry| {
                super::models::claude_cache_models(fs::File::open(entry.path()).ok()?, cli_version)
            })
            .max_by_key(|copy| copy.fetched_at)
    }

    /// Re-check registrations even when the picker catalog hasn't changed. A sign-out retires its
    /// Settings row, and a catalog row of a registration-gated provider the profile no longer (or
    /// never) registered leaves the picker, orchestration and rotation.
    fn refresh_omp_profile(&self, account: &mut StoredAccount) -> bool {
        use super::omp_policy::{registered, registration_gated};
        let AccountStorageSpec::OmpProfile {
            isolated: true,
            relative_dir,
        } = &account.storage_spec
        else {
            return false;
        };
        let active = relative_dir
            .as_deref()
            .and_then(|rel| resolve_isolated_dir_verified(&self.user_data, rel).ok())
            .map(|dir| {
                let active = registered(&dir);
                if active.contains("google-ai-ultra")
                    && !account
                        .catalog
                        .omp_providers
                        .as_ref()
                        .is_some_and(|old| old.contains("google-ai-ultra"))
                {
                    let _lock = self.cleanup_lock.relock();
                    reconsent::clear_after_login(&dir);
                }
                active
            })
            .unwrap_or_default();
        // Older cores and already-running sessions can publish ambient Bedrock and Apple's
        // on-device model, and an older core stored them.
        let before = account.cached_models.len();
        account.cached_models.retain(|model| {
            !registration_gated().iter().any(|id| {
                (model.provider == *id || model.sub_provider.as_deref() == Some(*id))
                    && !active.contains(*id)
            })
        });
        let changed = account.catalog.omp_providers.as_ref() != Some(&active);
        account.catalog.omp_providers = Some(active);
        changed || before != account.cached_models.len()
    }

    fn codex_relative_dir(account: &StoredAccount) -> Option<&str> {
        if account.backend != BackendId::ProviderCli(ProviderCliKind::Codex) {
            return None;
        }
        account.storage_spec.relative_dir()
    }

    fn codex_models(&self, account: &StoredAccount) -> Option<Vec<AccountModelDescriptor>> {
        self.codex_models_in(Self::codex_relative_dir(account)?)
    }

    fn codex_models_in(&self, relative_dir: &str) -> Option<Vec<AccountModelDescriptor>> {
        let dir = resolve_isolated_dir_verified(&self.user_data, relative_dir).ok()?;
        let mut models = super::models::codex_cache_models(&self.user_data, &dir)?;
        clean_catalog(BackendId::ProviderCli(ProviderCliKind::Codex), &mut models);
        (!models.is_empty()).then_some(models)
    }

    fn fill_fallback_catalog(&self, acct: &mut StoredAccount) {
        if acct.catalog.models_source == super::types::ModelsSource::Live {
            return;
        }
        if let Some(models) = self.codex_models(acct) {
            acct.cached_models = models;
        } else if acct.backend == BackendId::Omp && acct.cached_models.is_empty() {
            acct.cached_models = curated_models_for(BackendId::Omp);
        }
    }

    fn ensure_accounts_loaded(&self, guard: &mut RegistryState) -> Result<(), String> {
        if guard.accounts_loaded {
            // Retry pending disk sanitization if an earlier write failed transiently.
            if guard.accounts_sanitization_dirty
                && self.accounts_file().exists()
                && self.persist_accounts(&guard.accounts_doc).is_ok()
            {
                guard.accounts_sanitization_dirty = false;
            }
            return Ok(());
        }
        let LoadedAccounts {
            mut doc,
            sanitized,
            dropped,
            reset,
        } = read_accounts_doc(&self.accounts_file(), Load::Repair)?;
        if !dropped.is_empty() {
            self.clear_dropped_account_refs(guard, &dropped);
        }
        // Backfill curated OMP models for any existing OMP account persisted with an empty list.
        let mut backfilled = false;
        for acct in &mut doc.accounts {
            if self.refresh_omp_profile(acct) {
                acct.catalog.models_refreshed_at = None;
                backfilled = true;
            }
            if acct.status == AccountStatus::Ready
                && (acct.identity.email.is_none() || acct.identity.plan_tier.is_none())
                && let Some(found) = self.stored_identity(acct)
            {
                if found.email.is_some()
                    && acct.identity.email.is_some()
                    && found.email != acct.identity.email
                {
                    acct.identity = found;
                    backfilled = true;
                } else {
                    if acct.identity.email.is_none() && found.email.is_some() {
                        acct.identity.email = found.email;
                        backfilled = true;
                    }
                    if acct.identity.plan_tier.is_none() && found.plan_tier.is_some() {
                        acct.identity.plan_tier = found.plan_tier;
                        backfilled = true;
                    }
                }
            }
            // A catalog stored before Antigravity's effort rows collapsed lists one row per effort.
            if acct.backend == BackendId::ProviderCli(ProviderCliKind::Antigravity) {
                let models =
                    super::models::collapse_effort_variants(acct.cached_models.clone(), &[]);
                if models != acct.cached_models {
                    acct.cached_models = models;
                    backfilled = true;
                }
            }
            // A Claude Code catalog stored before its `default` alias was settled shows "Default (recommended)".
            // A Claude Code catalog stored by v0.7.4 from the built-in list names its rows by family alone and lacks
            // the older versions; it is completed once, and a settled catalog is left as stored.
            if acct.backend == BackendId::ProviderCli(ProviderCliKind::ClaudeCode) {
                let copy =
                    self.claude_cache_models(acct, acct.catalog.models_cli_version.as_deref());
                let builtin = super::models::stored_claude_catalog_is_builtin(
                    &acct.cached_models,
                    copy.as_ref(),
                );
                let mut models =
                    super::models::settle_stored_claude_aliases(acct.cached_models.clone());
                if builtin && let Some(copy) = &copy {
                    models = super::models::complete_claude_catalog(models, copy);
                }
                if models != acct.cached_models {
                    acct.cached_models = models;
                    backfilled = true;
                }
            }
            backfilled |= clean_catalog(acct.backend, &mut acct.cached_models);
            self.fill_fallback_catalog(acct);
        }
        // Item 14/18: If legacy `customBaseUrl` userinfo/query/fragment tokens were stripped on load,
        // immediately rewrite the sanitized `accounts.json` atomically so tokens never linger on disk.
        // If persisting fails (e.g. read-only file), keep `accounts_sanitization_dirty = true` and
        // log a warning so subsequent reads/writes retry persistence until disk is clean!
        let mut sanitization_dirty = false;
        if backfilled {
            doc.revision = doc.revision.saturating_add(1);
        }
        if (sanitized || backfilled)
            && self.accounts_file().exists()
            && let Err(err) = self.persist_accounts(&doc)
        {
            eprintln!(
                "[accounts] warning: failed to rewrite sanitized accounts.json (will retry): {}",
                redact_secrets(&err)
            );
            sanitization_dirty = true;
        }
        guard.accounts_doc = doc;
        guard.accounts_loaded = true;
        guard.accounts_sanitization_dirty = sanitization_dirty;
        if !reset {
            let _ = self.sweep_pending_cleanups_with_active(
                &guard.accounts_doc.accounts,
                &guard.profile_users,
            );
        }
        Ok(())
    }

    fn ensure_orchestration_loaded(&self, guard: &mut RegistryState) -> Result<(), String> {
        if guard.orchestration_loaded {
            return Ok(());
        }
        guard.orchestration_doc = read_document(&self.orchestration_file(), Load::Repair)?.0;
        guard.orchestration_loaded = true;
        Ok(())
    }

    fn verify_accounts_store_readable(&self) -> Result<(), String> {
        let mut guard = self.state.relock();
        self.ensure_accounts_loaded(&mut guard)
    }

    /// Clears the orchestration roles and fallback entries that named accounts a load dropped
    /// ([`drop_unconsented_host_omp_accounts`]), before the trimmed `accounts.json` is written, so no
    /// role keeps pointing at an account that no longer exists. A corrupt or unwritable
    /// `orchestration.json` is left as it is (its refs then name no account and resolve to nothing).
    fn clear_dropped_account_refs(&self, guard: &mut RegistryState, dropped: &[String]) {
        eprintln!(
            "[accounts] removed {} OMP account(s) that shared the host ~/.omp without being chosen in Settings › Accounts",
            dropped.len()
        );
        if let Err(err) = self.ensure_orchestration_loaded(guard) {
            eprintln!(
                "[accounts] warning: could not clear roles of removed accounts: {}",
                redact_secrets(&err)
            );
            return;
        }
        let mut next = guard.orchestration_doc.clone();
        if clear_model_refs(&mut next.config, |r| dropped.contains(&r.account_id)).is_empty() {
            return;
        }
        next.revision = next.revision.saturating_add(1);
        match self.persist_orchestration(&next) {
            Ok(()) => guard.orchestration_doc = next,
            Err(err) => eprintln!(
                "[accounts] warning: could not clear roles of removed accounts: {}",
                redact_secrets(&err)
            ),
        }
    }

    fn commit_accounts(
        &self,
        state: &mut RegistryState,
        mut next: AccountsDocument,
    ) -> Result<(), String> {
        next.revision = next.revision.saturating_add(1);
        self.persist_accounts(&next)?;
        state.accounts_doc = next;
        Ok(())
    }

    fn persist_accounts(&self, doc: &AccountsDocument) -> Result<(), String> {
        // The initial empty registry is not a useful recovery point. Neither are
        // removed accounts (their secrets may be gone) or unsanitized legacy URLs.
        self.persist_document(ACCOUNTS_FILE_NAME, doc, |old| {
            (old.revision != 0 || !old.accounts.is_empty())
                && old.accounts.iter().all(|account| {
                    doc.accounts.iter().any(|current| current.id == account.id)
                        && account
                            .custom_base_url
                            .as_deref()
                            .and_then(sanitize_stored_custom_base_url)
                            == account.custom_base_url
                })
        })
    }

    fn persist_orchestration(&self, doc: &OrchestrationDocument) -> Result<(), String> {
        self.persist_document(ORCHESTRATION_FILE_NAME, doc, |_| true)
    }

    fn persist_document<T: Serialize + serde::de::DeserializeOwned>(
        &self,
        name: &str,
        doc: &T,
        keep_previous: impl Fn(&T) -> bool,
    ) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(doc)
            .map_err(|err| format!("failed to serialize {name}: {err}"))?;
        let path = self.user_data.join(name);
        let backup = path.with_added_extension("bak");
        write_json::<T>(&path, &bytes, |_| {
            if let Some(previous) = read_optional(&path)? {
                match serde_json::from_slice::<T>(&previous) {
                    Ok(old) if keep_previous(&old) => {
                        return save_document::<T>(&backup, &previous);
                    }
                    Ok(_) => {}
                    Err(_) => {
                        preserve_corrupt(&path, &previous)?;
                        if read_backup::<T>(&backup)?
                            .as_ref()
                            .is_some_and(keep_previous)
                        {
                            return Ok(());
                        }
                    }
                }
            }
            save_document::<T>(&backup, &bytes)
        })
        .map_err(|fault| fault.message)
    }

    fn effective_discovery_env(&self) -> DiscoveryEnv {
        self.discovery_env_override
            .clone()
            .unwrap_or_else(DiscoveryEnv::from_host)
    }

    /// Where this computer's own sign-ins are looked up: never the person's from a private profile.
    pub(crate) fn effective_host_home(&self) -> Option<PathBuf> {
        self.host_home_override
            .clone()
            .or_else(crate::private_profile::home)
            .or_else(detect_host_home_dir)
    }

    /// Lists all registered accounts. NEVER auto-populates on a fresh install, fails closed on
    /// corrupt `accounts.json`, and NEVER includes transient OAuth login URLs (served strictly via
    /// the local-desktop-only `accounts:cli-login-status` channel).
    pub fn list(&self) -> Result<AccountsListResponse, String> {
        self.list_with_catalog_refresh(true)
    }

    // A terminal rejection only needs the current bindings. Avoid re-reading
    // every provider's settings and catalog while the hub settles the turn.
    pub(crate) fn list_with_catalog_refresh(
        &self,
        refresh: bool,
    ) -> Result<AccountsListResponse, String> {
        let mut guard = self.state.relock();
        let already_loaded = guard.accounts_loaded;
        self.ensure_accounts_loaded(&mut guard)?;
        // A picker refresh also sees tiers reported since this core started. The Codex cache
        // belongs to its account and a read of the account list must not write to disk.
        if refresh && already_loaded {
            // Reading a managed catalog can involve several MB of CLI instructions. Keep only
            // its location while locked, and discard the read if a mutation or live discovery won.
            let revision = guard.accounts_doc.revision;
            let pending: Vec<_> = guard
                .accounts_doc
                .accounts
                .iter()
                .enumerate()
                .filter(|(_, account)| {
                    account.enabled
                        && account.catalog.models_source == super::types::ModelsSource::Fallback
                })
                .filter_map(|(index, account)| {
                    Some((
                        index,
                        account.id.clone(),
                        Self::codex_relative_dir(account)?.to_owned(),
                    ))
                })
                .collect();
            let mut changed = false;
            if !pending.is_empty() {
                drop(guard);
                let catalogs: Vec<_> = pending
                    .into_iter()
                    .filter_map(|(index, id, dir)| Some((index, id, self.codex_models_in(&dir)?)))
                    .collect();
                guard = self.state.relock();
                if guard.accounts_doc.revision == revision {
                    for (index, id, models) in catalogs {
                        if let Some(account) = guard.accounts_doc.accounts.get_mut(index)
                            && account.id == id
                            && account.cached_models != models
                        {
                            account.cached_models = models;
                            changed = true;
                        }
                    }
                }
            }
            for account in &mut guard.accounts_doc.accounts {
                if self.refresh_omp_profile(account) {
                    account.catalog.models_refreshed_at = None;
                    changed = true;
                }
            }
            if changed {
                guard.accounts_doc.revision = guard.accounts_doc.revision.saturating_add(1);
            }
        }
        Ok(AccountsListResponse {
            accounts: guard
                .accounts_doc
                .accounts
                .iter()
                .map(StoredAccount::to_wire)
                .collect(),
            revision: guard.accounts_doc.revision,
            core_instance_id: Some(super::ipc::core_instance_id().to_owned()),
        })
    }

    /// Passive wizard-only host environment probe. NEVER writes to `accounts.json` or registers accounts.
    pub async fn probe_host(&self, probe_versions: bool, timeout_ms: u64) -> ProbeHostResponse {
        let env = self.effective_discovery_env();
        let home = self.effective_host_home();
        let probe = probe_host_environment_in(
            &env,
            home.as_deref(),
            probe_versions,
            self.has_enabled_account_for(BackendId::Omp),
            Duration::from_millis(timeout_ms.clamp(100, 10_000)),
        )
        .await;
        ProbeHostResponse {
            clis: probe.clis,
            omp_installed: probe.omp_installed,
            omp_version: probe.omp_version,
        }
    }

    /// Returns `true` when at least one enabled account is registered for `backend`.
    pub fn has_enabled_account_for(&self, backend: BackendId) -> bool {
        let mut guard = self.state.relock();
        if self.ensure_accounts_loaded(&mut guard).is_err() {
            return false;
        }
        guard
            .accounts_doc
            .accounts
            .iter()
            .any(|acct| acct.enabled && acct.backend == backend)
    }

    /// Returns `true` when at least one enabled account is registered for any backend.
    pub fn has_any_enabled_account(&self) -> bool {
        let mut guard = self.state.relock();
        if self.ensure_accounts_loaded(&mut guard).is_err() {
            return false;
        }
        guard.accounts_doc.accounts.iter().any(|acct| acct.enabled)
    }

    /// Hold a profile across an async CLI or usage probe. A stale work list cannot open a
    /// profile after its metadata commit, even during the grace period before deletion.
    pub(crate) fn use_profile(&self, id: &str) -> Option<Arc<()>> {
        let mut state = self.state.relock();
        self.ensure_accounts_loaded(&mut state).ok()?;
        state.accounts_doc.accounts.iter().find(|a| a.id == id)?;
        Some(
            state
                .profile_users
                .entry(id.to_owned())
                .or_default()
                .acquire(),
        )
    }

    /// Looks up a single registered account by ID (wire representation).
    pub fn get_account(&self, id: &str) -> Option<RegisteredAccount> {
        let mut guard = self.state.relock();
        self.ensure_accounts_loaded(&mut guard).ok()?;
        guard
            .accounts_doc
            .accounts
            .iter()
            .find(|acct| acct.id == id)
            .map(StoredAccount::to_wire)
    }

    /// Returns the status (including late-arriving `authUrl` > 1.2 s and terminal `"completed"` /
    /// `"error"` outcome) for a CLI login session started by local desktop.
    pub fn cli_login_status(&self, login_id: &str) -> CliLoginStatusResponse {
        self.cli_login_status_for_caller(login_id, "local")
            .unwrap_or_else(|_| CliLoginStatusResponse::not_found(login_id))
    }

    /// Returns the status for `login_id` strictly scoped to the caller that started it
    /// (`"local"` for desktop windows, or `"device:<id>"` / `"conn:<id>"` for paired admins).
    /// Returns `Err("forbidden")` when a different caller attempts to inspect another caller's login.
    pub fn cli_login_status_for_caller(
        &self,
        login_id: &str,
        caller_owner: &str,
    ) -> Result<CliLoginStatusResponse, String> {
        if let Some(entry) = self.pending_logins.relock().get(login_id) {
            if entry.owner_key != caller_owner {
                return Err("forbidden: login session belongs to a different caller".to_owned());
            }
            let auth_url = entry.auth_url.relock().clone();
            return Ok(CliLoginStatusResponse {
                device_code: entry.device_code.relock().clone(),
                login_id: login_id.to_owned(),
                account_id: Some(entry.account_id.clone()),
                auth_url,
                status: "pending".to_owned(),
                error: None,
            });
        }
        if let Some(terminal) = self.terminal_logins.relock().get(login_id).cloned() {
            if terminal.owner_key != caller_owner {
                return Err("forbidden: login session belongs to a different caller".to_owned());
            }
            return Ok(terminal.response);
        }
        Ok(CliLoginStatusResponse::not_found(login_id))
    }

    pub async fn answer_cli_login(
        &self,
        login_id: &str,
        owner: &str,
        code: &str,
    ) -> Result<(), String> {
        if code.is_empty() || code.len() > 4096 || !code.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("Enter the code from the sign-in page.".into());
        }
        let mut input = self
            .pending_logins
            .relock()
            .get_mut(login_id)
            .filter(|p| p.owner_key == owner && !p.cancelling)
            .and_then(|p| p.login_input.take())
            .ok_or("No pending authorization code for this login.")?;
        input
            .write_all(format!("{code}\n").as_bytes())
            .await
            .map_err(|_| "Sign-in has ended.".to_owned())
    }

    fn record_terminal_login(
        &self,
        owner_key: String,
        login_id: &str,
        account_id: String,
        auth_url: Option<String>,
        error: Option<String>,
    ) {
        let status = match error {
            Some(_) => "error",
            None => "completed",
        };
        let response = CliLoginStatusResponse {
            device_code: None,
            login_id: login_id.to_owned(),
            account_id: Some(account_id),
            auth_url,
            status: status.to_owned(),
            error,
        };
        let mut map = self.terminal_logins.relock();
        if map.len() >= 64 {
            map.clear();
        }
        map.insert(
            response.login_id.clone(),
            TerminalCliLogin {
                owner_key,
                response,
            },
        );
    }

    /// Resolves decrypted API key for a registered enabled Direct API account (never reads ambient env).
    pub fn resolve_api_key(&self, account_id: &str) -> Option<String> {
        let secret_ref = {
            let mut guard = self.state.relock();
            self.ensure_accounts_loaded(&mut guard).ok()?;
            let acct = guard
                .accounts_doc
                .accounts
                .iter()
                .find(|a| a.id == account_id && a.enabled)?;
            acct.storage_spec.secret_ref()?.to_owned()
        };
        self.vault
            .load(&secret_ref)
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
    }

    /// Resolves decrypted API key for `account_id`, verifying that the account is enabled, matches
    /// `expected_backend`, and matches `requested_base_url` (preventing cross-provider or rogue
    /// base-URL credential exfiltration).
    pub fn resolve_api_key_for(
        &self,
        account_id: &str,
        expected_backend: BackendId,
        requested_base_url: Option<&str>,
    ) -> Result<Option<String>, String> {
        let secret_ref = {
            let mut guard = self.state.relock();
            self.ensure_accounts_loaded(&mut guard)?;
            let acct = guard
                .accounts_doc
                .accounts
                .iter()
                .find(|a| a.id == account_id)
                .ok_or_else(|| format!("account `{account_id}` is not registered"))?;
            if !acct.enabled {
                return Err(format!("account `{account_id}` is disabled"));
            }
            if acct.backend != expected_backend {
                return Err(format!(
                    "account `{account_id}` belongs to backend `{}` (expected `{expected_backend}`)",
                    acct.backend
                ));
            }
            let norm_req = normalize_base_url(requested_base_url);
            let norm_acct = normalize_base_url(acct.custom_base_url.as_deref());
            if let Some(req_url) = norm_req
                && norm_acct.as_deref() != Some(req_url.as_str())
            {
                return Err(format!(
                    "requested base URL does not match registered account `{account_id}`"
                ));
            }
            acct.storage_spec.secret_ref().map(str::to_owned)
        };
        let Some(secret_ref) = secret_ref else {
            return Ok(None);
        };
        self.vault
            .load(&secret_ref)
            .map(|opt| opt.filter(|s| !s.trim().is_empty()))
    }

    /// Resolves decrypted Antigravity credentials stored in the encrypted vault for `account_id`,
    /// verifying that the account is enabled and belongs to `ProviderCliKind::Antigravity`.
    pub fn resolve_antigravity_secret(&self, account_id: &str) -> Result<Option<String>, String> {
        let expected = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        self.resolve_api_key_for(account_id, expected, None)
    }

    pub fn save_agy_refresh(
        &self,
        id: &str,
        original: &mut String,
        text: &str,
    ) -> Result<(), String> {
        let state = self.state.relock();
        if state
            .accounts_doc
            .accounts
            .iter()
            .any(|a| a.id == id && a.storage_spec.secret_ref() == Some(id))
        {
            if original == text || self.vault.load(id)?.as_deref() != Some(original.as_str()) {
                return Ok(());
            }
            // Move the shared comparison value only for our own successful
            // replacement, even when its parent directory fails to sync.
            self.vault
                .store_on_publish(id, text, || text.clone_into(original))?;
        }
        Ok(())
    }

    /// Resolves isolation environment and custom base URL for launching a session on `account_id`.
    ///
    /// Fails closed if the store is corrupt, the account is unknown/disabled, or its isolation dir
    /// is invalid or escapes via a symlink.
    pub fn resolve_session(&self, account_id: &str) -> Result<ResolvedAccountSession, String> {
        let stored = {
            let mut guard = self.state.relock();
            self.ensure_accounts_loaded(&mut guard)?;
            guard
                .accounts_doc
                .accounts
                .iter()
                .find(|a| a.id == account_id)
                .cloned()
                .ok_or_else(|| format!("account `{account_id}` is not registered"))?
        };
        if !stored.enabled {
            return Err(format!("account `{account_id}` is disabled"));
        }

        let mut isolated_env = BTreeMap::new();
        match &stored.storage_spec {
            AccountStorageSpec::ManagedCliHome {
                relative_dir,
                isolated,
                env_var,
                ..
            } => {
                if *isolated {
                    let rel = relative_dir.as_deref().ok_or_else(|| {
                        format!(
                            "isolated CLI account `{account_id}` is missing its managed directory"
                        )
                    })?;
                    let dir = resolve_isolated_dir_verified(&self.user_data, rel)?;
                    let dir_str = dir.to_string_lossy().into_owned();
                    if stored.backend == BackendId::ProviderCli(ProviderCliKind::Antigravity) {
                        isolated_env.extend(agy_env(&dir)?);
                    } else {
                        validate_isolated_env_entry(env_var, &dir_str)?;
                        isolated_env.insert(env_var.clone(), dir_str);
                    }
                }
            }
            AccountStorageSpec::OmpProfile {
                relative_dir,
                isolated,
            } => {
                if *isolated {
                    let rel = relative_dir.as_deref().ok_or_else(|| {
                        format!(
                            "isolated OMP account `{account_id}` is missing its managed directory"
                        )
                    })?;
                    let dir = resolve_isolated_dir_verified(&self.user_data, rel)?;
                    let dir_str = dir.to_string_lossy().into_owned();
                    validate_isolated_env_entry("OMP_AGENT_DIR", &dir_str)?;
                    validate_isolated_env_entry("PI_CODING_AGENT_DIR", &dir_str)?;
                    // Stock pi-utils/dirs gives a named profile priority over PI_CODING_AGENT_DIR.
                    // Pin default (also across dotenv loading) without changing HOME for tools.
                    for key in ["OMP_PROFILE", "PI_PROFILE"] {
                        isolated_env.insert(key.into(), "default".into());
                    }
                    // Stock also loads <config root>/.env even with an agent directory.
                    // PI_CONFIG_DIR is relative to the OS home, never an absolute path.
                    // A redirected app-data folder can even be on another drive. In
                    // that case reserve a per-account config name instead of ~/.omp.
                    let root = self
                        .host_home_override
                        .clone()
                        .or_else(detect_host_home_dir)
                        .and_then(|home| dir.strip_prefix(home).ok())
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| PathBuf::from(".momo/accounts").join(rel));
                    let root = root.to_string_lossy();
                    validate_isolated_env_entry("PI_CONFIG_DIR", &root)?;
                    isolated_env.insert("PI_CONFIG_DIR".into(), root.into_owned());
                    isolated_env.insert("OMP_AGENT_DIR".to_owned(), dir_str.clone());
                    isolated_env.insert("PI_CODING_AGENT_DIR".to_owned(), dir_str);
                }
            }
            AccountStorageSpec::EncryptedSecret { .. } => {}
        }

        Ok(ResolvedAccountSession {
            account_id: stored.id,
            backend: stored.backend,
            isolated_env,
            custom_base_url: stored.custom_base_url,
        })
    }

    /// Test-only helper to register a synthetic pending login for deterministic reap-timeout and
    /// late-arriving `pendingAuthUrl` verification.
    #[cfg(any(test, feature = "test-support"))]
    pub fn insert_pending_login_for_test(
        &self,
        login_id: &str,
        account_id: &str,
        account_dir: PathBuf,
        staging_dir: Option<PathBuf>,
        initial_auth_url: Option<String>,
    ) -> (
        tokio::sync::watch::Sender<bool>,
        Arc<StdMutex<Option<String>>>,
    ) {
        self.register_pending_login_for_test_with_owner(
            login_id,
            account_id,
            "local",
            account_dir,
            staging_dir,
            initial_auth_url,
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn register_pending_login_for_test_with_owner(
        &self,
        login_id: &str,
        account_id: &str,
        owner_key: &str,
        account_dir: PathBuf,
        staging_dir: Option<PathBuf>,
        initial_auth_url: Option<String>,
    ) -> (
        tokio::sync::watch::Sender<bool>,
        Arc<StdMutex<Option<String>>>,
    ) {
        let (cancel_tx, _cancel_rx) = tokio::sync::oneshot::channel();
        let (exit_tx, exit_rx) = tokio::sync::watch::channel(false);
        let auth_url = Arc::new(StdMutex::new(initial_auth_url));
        self.pending_logins.relock().insert(
            login_id.to_owned(),
            PendingCliLogin {
                account_id: account_id.to_owned(),
                owner_key: owner_key.to_owned(),
                fresh_account: true,
                account_dir,
                staging_dir,
                login_input: None,
                cancel_tx: Some(cancel_tx),
                exit_rx,
                device_code: Default::default(),
                auth_url: Arc::clone(&auth_url),
                cancelling: false,
            },
        );
        (exit_tx, auth_url)
    }

    /// Returns any captured (including late-arriving >1.2s) auth URL for an active CLI login.
    pub fn pending_login_auth_url(&self, login_id: &str) -> Option<String> {
        let pending = self.pending_logins.relock();
        let entry = pending.get(login_id)?;
        entry.auth_url.relock().clone()
    }

    /// Starts onboarding a Provider CLI account (`fresh_login` or explicit `import_host`).
    pub async fn add_cli_start(self: &Arc<Self>, req: AddCliStartRequest) -> AddCliStartResponse {
        self.add_cli_start_for_caller(req, "local").await
    }

    /// Starts onboarding a Provider CLI account scoped to `owner_key` so only the initiating
    /// caller (local desktop or the paired `accounts-admin` who started the flow) may poll its
    /// late OAuth `authUrl` via `accounts:cli-login-status`.
    pub async fn add_cli_start_for_caller(
        self: &Arc<Self>,
        req: AddCliStartRequest,
        owner_key: &str,
    ) -> AddCliStartResponse {
        self.start_login(req, owner_key, None).await
    }

    pub async fn reauthenticate(
        self: &Arc<Self>,
        id: &str,
        owner: &str,
    ) -> Result<AddCliStartResponse, String> {
        let lease = {
            let mut state = self.state.relock();
            self.ensure_accounts_loaded(&mut state)?;
            let account = state
                .accounts_doc
                .accounts
                .iter()
                .find(|a| a.id == id && matches!(a.backend, BackendId::ProviderCli(_)))
                .cloned()
                .ok_or("CLI account not found.")?;
            if self
                .pending_logins
                .relock()
                .values()
                .any(|p| p.account_id == id)
                || !state.reauthenticating.insert(id.into())
            {
                return Err("A login is already pending for this account.".into());
            }
            Reauthentication {
                registry: self.clone(),
                account,
            }
        };
        let request = AddCliStartRequest {
            backend: lease.account.backend,
            label: lease.account.label.clone(),
            mode: CliAddMode::FreshLogin,
        };
        Ok(self.start_login(request, owner, Some(lease)).await)
    }

    async fn start_login(
        self: &Arc<Self>,
        req: AddCliStartRequest,
        owner_key: &str,
        reauth: Option<Reauthentication>,
    ) -> AddCliStartResponse {
        let fresh = reauth.is_none();
        let owner_key = owner_key.to_owned();
        let login_id = generate_id("login").unwrap_or_else(|_| format!("login_{}", now_unix_ms()));
        if let Err(err) = self.verify_accounts_store_readable() {
            return AddCliStartResponse::failed(Some(login_id), redact_secrets(&err));
        }
        let BackendId::ProviderCli(cli_kind) = req.backend else {
            return AddCliStartResponse::failed(
                Some(login_id),
                "backend must be a Provider CLI (claude_code, codex, or antigravity)".to_owned(),
            );
        };
        let Some(env_var) = cli_isolation_env_var(cli_kind) else {
            return AddCliStartResponse::failed(
                Some(login_id),
                format!("unsupported CLI backend `{}`", req.backend),
            );
        };
        let label = match sanitize_label(&req.label) {
            Ok(label) => label,
            Err(err) => {
                return AddCliStartResponse::failed(Some(login_id), err);
            }
        };

        let account_id = match reauth
            .as_ref()
            .map(|r| Ok(r.account.id.clone()))
            .unwrap_or_else(|| generate_id("acc"))
        {
            Ok(id) => id,
            Err(err) => {
                return AddCliStartResponse::failed(Some(login_id), err);
            }
        };
        let provider_dir = cli_kind.to_string();
        let relative_dir = reauth
            .as_ref()
            .and_then(|r| r.account.storage_spec.relative_dir())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{provider_dir}/{account_id}"));
        let isolated_dir = match resolve_isolated_dir_verified(&self.user_data, &relative_dir) {
            Ok(dir) => dir,
            Err(err) => {
                return AddCliStartResponse::failed(Some(login_id), err);
            }
        };
        if let Err(err) = create_owner_dir(&isolated_dir) {
            return AddCliStartResponse::failed(Some(login_id), err);
        }
        if let Err(err) = verify_no_symlink_escape(&self.user_data, &isolated_dir) {
            return AddCliStartResponse::failed(Some(login_id), err);
        }

        // A missing CLI is installed first (its progress shows in Settings › Accounts), then the sign-in carries on.
        // An injected discovery environment (a test's) is looked at as it is.
        if self.discovery_env_override.is_none()
            && let Err(error) = crate::agent::cli_manager::ensure_cli_available(cli_kind).await
        {
            if fresh {
                let _ = fs::remove_dir(&isolated_dir);
            }
            return AddCliStartResponse {
                login_id: Some(login_id),
                account: None,
                auth_url: None,
                status: "error".into(),
                error: Some(redact_secrets(&error)),
            };
        }
        let env = self.effective_discovery_env();
        let cli_info = detect_cli_in(req.backend, &env);
        if cli_kind == ProviderCliKind::Antigravity
            && let Some(bin) = cli_info.binary_path.as_deref()
            && let Err(error) = async {
                let profile = agy_env(&isolated_dir)?;
                require_file_storage(probe_agy_version(bin, env.is_windows, &profile).await)
                    .map_err(|error| error.to_string())
            }
            .await
        {
            if fresh {
                let _ = fs::remove_dir(&isolated_dir);
            }
            return AddCliStartResponse {
                login_id: Some(login_id),
                account: None,
                auth_url: None,
                status: "error".into(),
                error: Some(error.to_string()),
            };
        }
        let now = now_unix_ms();

        let secret_ref = if cli_kind == ProviderCliKind::Antigravity {
            Some(
                reauth
                    .as_ref()
                    .and_then(|lease| lease.account.storage_spec.secret_ref())
                    .unwrap_or(&account_id)
                    .to_owned(),
            )
        } else {
            None
        };

        match req.mode {
            CliAddMode::ImportHost => {
                // Explicit user-triggered import ONLY: copy existing host login artifacts into
                // this account's isolated managed directory (and encrypted vault for Antigravity).
                let host_home = self.effective_host_home();
                let imported = match import_host_cli_credentials(
                    cli_kind,
                    host_home.as_deref(),
                    &isolated_dir,
                    secret_ref.as_deref(),
                    &self.vault,
                ) {
                    Ok(imported) => imported,
                    Err(err) => {
                        if fresh && verify_no_symlink_escape(&self.user_data, &isolated_dir).is_ok()
                        {
                            let _ = fs::remove_dir_all(&isolated_dir);
                        }
                        return AddCliStartResponse::failed(Some(login_id), redact_secrets(&err));
                    }
                };
                let identity = if imported && cli_info.is_available() {
                    self.import_identity(
                        cli_kind,
                        cli_info.binary_path.as_deref(),
                        &isolated_dir,
                        secret_ref.as_deref(),
                        env.is_windows,
                    )
                    .await
                } else {
                    None
                };
                let status = if !cli_info.is_available() {
                    AccountStatus::BinaryMissing
                } else if identity.is_some() {
                    AccountStatus::Ready
                } else {
                    AccountStatus::NeedsAuth
                };

                if imported
                    && status == AccountStatus::NeedsAuth
                    && let Some(key) = &secret_ref
                {
                    let _ = self.vault.remove(key);
                }

                let stored = StoredAccount {
                    id: account_id,
                    kind: AccountRuntimeKind::ProviderCli,
                    backend: req.backend,
                    label,
                    enabled: true,
                    identity: identity.unwrap_or_default(),
                    storage_spec: AccountStorageSpec::ManagedCliHome {
                        relative_dir: Some(relative_dir),
                        isolated: true,
                        env_var: env_var.to_owned(),
                        secret_ref,
                    },
                    custom_base_url: None,
                    catalog: Default::default(),
                    cached_models: curated_models_for(req.backend),
                    status: status.clone(),
                    created_at_ms: now,
                    updated_at_ms: now,
                    last_verified_at_ms: (status == AccountStatus::Ready).then_some(now),
                };

                if fresh && let Err(err) = self.insert_account(stored.clone()) {
                    if verify_no_symlink_escape(&self.user_data, &isolated_dir).is_ok() {
                        let _ = fs::remove_dir_all(&isolated_dir);
                    }
                    if let Some(sref) = stored.storage_spec.secret_ref() {
                        let _ = self.vault.remove(sref);
                    }
                    return AddCliStartResponse::failed(Some(login_id), redact_secrets(&err));
                }

                let (status_str, err_msg) = match status {
                    AccountStatus::Ready => ("completed", None),
                    AccountStatus::BinaryMissing => (
                        "error",
                        Some(format!("{} CLI binary is not installed", req.backend)),
                    ),
                    AccountStatus::NeedsAuth => (
                        "error",
                        Some("No usable login file could be imported. Choose fresh sign-in for this account.".to_owned()),
                    ),
                    AccountStatus::Error { ref message } => ("error", Some(message.clone())),
                };
                AddCliStartResponse {
                    login_id: Some(login_id),
                    account: Some(stored.to_wire()),
                    auth_url: None,
                    status: status_str.to_owned(),
                    error: err_msg,
                }
            }
            CliAddMode::FreshLogin => {
                // For Codex, stage fresh login in `.reauth-login` so cancellation never corrupts
                // committed credentials in `isolated_dir`.
                let staging_dir = if cli_kind == ProviderCliKind::Codex
                    || (!fresh && cli_kind == ProviderCliKind::Antigravity)
                {
                    let stage =
                        isolated_dir.join(if fresh { REAUTH_STAGING_DIR } else { &login_id });
                    if let Err(err) = create_owner_dir(&stage) {
                        if fresh && verify_no_symlink_escape(&self.user_data, &isolated_dir).is_ok()
                        {
                            let _ = fs::remove_dir_all(&isolated_dir);
                        }
                        return AddCliStartResponse::failed(Some(login_id), err);
                    }
                    Some(stage)
                } else {
                    None
                };

                let initial_status = if cli_info.is_available() {
                    AccountStatus::NeedsAuth
                } else {
                    AccountStatus::BinaryMissing
                };

                let stored = StoredAccount {
                    id: account_id.clone(),
                    kind: AccountRuntimeKind::ProviderCli,
                    backend: req.backend,
                    label,
                    enabled: true,
                    identity: AccountIdentity::default(),
                    storage_spec: AccountStorageSpec::ManagedCliHome {
                        relative_dir: Some(relative_dir),
                        isolated: true,
                        env_var: env_var.to_owned(),
                        secret_ref: secret_ref.clone(),
                    },
                    custom_base_url: None,
                    catalog: Default::default(),
                    cached_models: curated_models_for(req.backend),
                    status: initial_status.clone(),
                    created_at_ms: now,
                    updated_at_ms: now,
                    last_verified_at_ms: None,
                };

                if fresh && let Err(err) = self.insert_account(stored.clone()) {
                    if verify_no_symlink_escape(&self.user_data, &isolated_dir).is_ok() {
                        let _ = fs::remove_dir_all(&isolated_dir);
                    }
                    return AddCliStartResponse::failed(Some(login_id), redact_secrets(&err));
                }

                let Some(binary_path) = cli_info.binary_path else {
                    if let Some(stage) = &staging_dir
                        && verify_no_symlink_escape(&self.user_data, stage).is_ok()
                    {
                        let _ = fs::remove_dir_all(stage);
                    }
                    return AddCliStartResponse {
                        login_id: Some(login_id),
                        account: Some(stored.to_wire()),
                        auth_url: None,
                        status: "error".to_owned(),
                        error: Some(format!("{} CLI binary is not installed", req.backend)),
                    };
                };

                // Build isolated login command and spawn managed child process (scrubbing host auth env).
                let login_home = staging_dir.as_deref().unwrap_or(&isolated_dir);
                let login_home_str = login_home.to_string_lossy().into_owned();
                let profile = if cli_kind == ProviderCliKind::Antigravity {
                    agy_env(login_home).and_then(|profile| {
                        prepare_agy_conversations(&self.user_data, &login_home.join(".gemini"))?;
                        Ok(profile)
                    })
                } else {
                    validate_isolated_env_entry(env_var, &login_home_str)
                        .map(|()| BTreeMap::from([(env_var.to_owned(), login_home_str)]))
                };
                let mut child_env = match profile {
                    Ok(env) => env,
                    Err(err) => {
                        if fresh {
                            let _ = self.remove(&account_id);
                        }
                        return AddCliStartResponse::failed(Some(login_id), err);
                    }
                };
                crate::agent::backends::detect::with_host_tool_env(&mut child_env).await;

                // Only a sign-in started at this computer's own windows may open a browser here.
                let remote = owner_key != "local";
                let inert_browser = if remote {
                    match inert_login_browser() {
                        Ok(browser) => browser,
                        Err(_) => {
                            return AddCliStartResponse {
                                login_id: Some(login_id),
                                account: Some(stored.to_wire()),
                                auth_url: None,
                                status: "error".into(),
                                error: Some("Could not configure unattended sign-in.".into()),
                            };
                        }
                    }
                } else {
                    String::new()
                };
                let launch = cli_login_launch(cli_kind, remote, env.is_windows, &inert_browser);
                child_env.extend(launch.env);
                let login_args = launch.args;
                let mut env_remove = Vec::with_capacity(AMBIENT_AUTH_ENV_VARS.len() + 1);
                env_remove.push("CLAUDECODE");
                env_remove.extend_from_slice(AMBIENT_AUTH_ENV_VARS);
                let mut cmd_spec =
                    CliCommandSpec::new(binary_path.clone(), login_args, env.is_windows);
                if cli_kind == ProviderCliKind::Antigravity {
                    crate::agent::backends::antigravity::pin_acp_profile(&mut cmd_spec, &child_env);
                }
                let mut cmd =
                    build_tokio_command(&cmd_spec, Some(login_home), &child_env, &env_remove);

                let spawned = crate::agent::backends::detect::spawn_cli_child(
                    &mut cmd,
                    cli_kind.to_string().as_str(),
                    cli_kind,
                    &binary_path,
                );
                let (mut child, mut tree) = match spawned {
                    Ok(pair) => pair,
                    Err(err) => {
                        if let Some(stage) = &staging_dir
                            && verify_no_symlink_escape(&self.user_data, stage).is_ok()
                        {
                            let _ = fs::remove_dir_all(stage);
                        }
                        return AddCliStartResponse {
                            login_id: Some(login_id),
                            account: Some(stored.to_wire()),
                            auth_url: None,
                            status: "error".to_owned(),
                            error: Some(redact_secrets(&err.to_string())),
                        };
                    }
                };

                let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();
                let (url_tx, url_rx) = oneshot::channel::<Option<String>>();
                let (exit_tx, exit_rx) = watch::channel(false);
                let device_code: Arc<StdMutex<Option<String>>> = Default::default();
                let auth_url_slot = Arc::new(StdMutex::new(None::<String>));

                {
                    let mut pending = self.pending_logins.relock();
                    pending.insert(
                        login_id.clone(),
                        PendingCliLogin {
                            account_id: account_id.clone(),
                            owner_key: owner_key.clone(),
                            fresh_account: fresh,
                            staging_dir: staging_dir.clone(),
                            account_dir: isolated_dir.clone(),
                            login_input: if matches!(
                                cli_kind,
                                ProviderCliKind::ClaudeCode | ProviderCliKind::Antigravity
                            ) {
                                child.stdin.take()
                            } else {
                                None
                            },
                            cancel_tx: Some(cancel_tx),
                            exit_rx,
                            device_code: device_code.clone(),
                            auth_url: Arc::clone(&auth_url_slot),
                            cancelling: false,
                        },
                    );
                }

                let stdout = child.stdout.take();
                let stderr = child.stderr.take();
                let registry = Arc::clone(self);
                let bg_login_id = login_id.clone();
                let bg_account_id = account_id.clone();
                let bg_owner_key = owner_key.clone();
                let bg_staging = staging_dir.clone();
                let bg_dir = isolated_dir.clone();
                let agy_login_dir = login_home.to_path_buf();
                let bg_secret_ref = secret_ref.clone();
                let bg_auth_url = Arc::clone(&auth_url_slot);

                tokio::spawn(async move {
                    let _reauth = reauth;
                    let (found_tx, mut found_rx) = tokio::sync::mpsc::channel::<String>(4);
                    if let Some(out) = stdout {
                        let ftx = found_tx.clone();
                        let code = device_code.clone();
                        tokio::spawn(async move {
                            scan_stream_for_url(out, ftx, cli_kind, remote, code).await;
                        });
                    }
                    if let Some(err) = stderr {
                        let ftx = found_tx.clone();
                        let code = device_code.clone();
                        tokio::spawn(async move {
                            scan_stream_for_url(err, ftx, cli_kind, remote, code).await;
                        });
                    }
                    drop(found_tx);

                    let deadline = tokio::time::sleep(Duration::from_secs(
                        if remote && cli_kind == ProviderCliKind::Codex {
                            900
                        } else {
                            600
                        },
                    ));
                    tokio::pin!(deadline);
                    let mut url_sender = Some(url_tx);
                    let mut url_stream_open = true;
                    let mut cancelled = false;
                    let mut exit_code: Option<i32> = None;
                    let mut succeeded = false;

                    loop {
                        tokio::select! {
                            maybe_url = found_rx.recv(), if url_stream_open => {
                                match maybe_url {
                                    Some(url) => {
                                        *bg_auth_url
                                            .relock() =
                                            Some(url.clone());
                                        if let Some(tx) = url_sender.take() {
                                            let _ = tx.send(Some(url));
                                        }
                                        // Late OAuth URLs are kept strictly inside `pending_logins`
                                        // and served ONLY to local desktop windows via
                                        // `accounts:cli-login-status` (never broadcast to web).
                                        url_stream_open = false;
                                    }
                                    None => {
                                        // Do not wake `url_rx` early on EOF: wait until the child
                                        // exits and terminal status commits so fast failures report
                                        // `status: "error"` deterministically inside `add_cli_start`.
                                        url_stream_open = false;
                                    }
                                }
                            }
                            _ = &mut deadline, if remote || cli_kind != ProviderCliKind::Codex => { tree.terminate_and_wait(&mut child).await; break; }
                            _ = &mut cancel_rx => {
                                cancelled = true;
                                tree.terminate_and_wait(&mut child).await;
                                break;
                            }
                            status = child.wait() => {
                                tree.mark_reaped();
                                if let Ok(exit) = status {
                                    exit_code = exit.code();
                                    succeeded = exit.success();
                                }
                                break;
                            }
                        }
                    }

                    if cli_kind == ProviderCliKind::Antigravity && !succeeded {
                        let token = agy_login_dir.join(".gemini").join(AGY_TOKEN);
                        if verify_no_symlink_escape(&registry.user_data, &token).is_ok() {
                            let _ = fs::remove_file(token);
                        }
                    }
                    let captured_url = bg_auth_url.relock().clone();
                    let record_terminal = |error| {
                        registry.record_terminal_login(
                            bg_owner_key,
                            &bg_login_id,
                            bg_account_id.clone(),
                            captured_url,
                            error,
                        );
                    };

                    let mut retain_pending_for_cancel_retry = false;
                    if cancelled {
                        let mut cleanup_succeeded = true;
                        if let Some(stage) = &bg_staging
                            && verify_no_symlink_escape(&registry.user_data, stage).is_ok()
                            && stage.exists()
                            && fs::remove_dir_all(stage).is_err()
                        {
                            cleanup_succeeded = false;
                        }
                        // R6 P2-14 & R9 P2-14: Even if `add_cli_cancel` previously timed out waiting
                        // for reap OR already removed metadata on an earlier attempt whose profile
                        // directory / pending-cleanup tombstone failed to clear, clean up both the
                        // unauthenticated account record and any residual isolated directory /
                        // tombstone before dropping `bg_login_id`.
                        {
                            if fresh
                                && let Some(acct) = registry.get_account(&bg_account_id)
                                && acct.last_verified_at_ms.is_none()
                                && acct.status != AccountStatus::Ready
                            {
                                // R7 P1-11 & R8 P2-15: Check metadata removal result BEFORE touching
                                // the profile dir; if metadata or dir removal fails, keep `bg_login_id`
                                // in `pending_logins` so a subsequent `add_cli_cancel` retry can complete it!
                                let rm = registry.remove_with(
                                    &bg_account_id,
                                    Some(&bg_login_id),
                                    |dir| fs::remove_dir_all(dir),
                                    std::thread::sleep,
                                );
                                if !rm.ok {
                                    cleanup_succeeded = false;
                                    eprintln!(
                                        "[accounts] cancel cleanup deferred for `{bg_account_id}`: {}",
                                        rm.error
                                            .as_deref()
                                            .unwrap_or("failed to remove account metadata")
                                    );
                                }
                            }
                            if cleanup_succeeded
                                && registry.get_account(&bg_account_id).is_none()
                                && registry
                                    .cleanup_cancelled_profile(&bg_account_id, &bg_dir)
                                    .is_err()
                            {
                                cleanup_succeeded = false;
                            }
                        }
                        if cleanup_succeeded {
                            record_terminal(Some(CLI_LOGIN_CANCELLED.to_owned()));
                        } else {
                            retain_pending_for_cancel_retry = true;
                        }
                    } else if succeeded {
                        let mut auth_verified =
                            verify_no_symlink_escape(&registry.user_data, &bg_dir).is_ok();
                        let mut identity = None;
                        let mut fetch_identity = false;
                        if auth_verified
                            && cli_kind == ProviderCliKind::Codex
                            && let Some(stage) = &bg_staging
                            && (verify_no_symlink_escape(&registry.user_data, stage).is_err()
                                || codex_auth(&stage.join("auth.json")).is_none()
                                || promote_reauth_staging(stage, &bg_dir).is_err())
                        {
                            auth_verified = false;
                        }
                        if auth_verified && cli_kind == ProviderCliKind::Antigravity {
                            if let Some(sref) = &bg_secret_ref
                                && verify_no_symlink_escape(
                                    &registry.user_data,
                                    &agy_login_dir.join(".gemini").join(AGY_TOKEN),
                                )
                                .is_ok()
                            {
                                identity = cli_profile_identity(
                                    cli_kind,
                                    &binary_path,
                                    &agy_login_dir,
                                    env.is_windows,
                                )
                                .await;
                                let token = agy_login_dir.join(".gemini").join(AGY_TOKEN);
                                if verify_no_symlink_escape(&registry.user_data, &token).is_err() {
                                    auth_verified = false;
                                } else if identity.is_some() {
                                    auth_verified =
                                        crate::agent::backends::antigravity::with_inactive_profile(
                                            &bg_dir,
                                            || {
                                                encrypt_antigravity_dir_credentials(
                                                    &agy_login_dir,
                                                    sref,
                                                    &registry.vault,
                                                )
                                            },
                                        )
                                        .await
                                        .is_ok();
                                } else {
                                    let _ = fs::remove_file(token);
                                    auth_verified = false;
                                }
                            } else {
                                auth_verified = false;
                            }
                        } else if auth_verified
                            && fresh
                            && cli_kind == ProviderCliKind::ClaudeCode
                            && let Some(proof) = fresh_claude_identity(&bg_dir).await
                        {
                            // A successful login in an empty, isolated profile just wrote a
                            // usable OAuth grant. The CLI's display metadata can arrive later.
                            identity = Some(proof);
                            fetch_identity = true;
                        } else if auth_verified {
                            identity = cli_profile_identity(
                                cli_kind,
                                &binary_path,
                                &bg_dir,
                                env.is_windows,
                            )
                            .await;
                            auth_verified = identity.is_some();
                        }
                        if let Some(stage) = &bg_staging
                            && verify_no_symlink_escape(&registry.user_data, stage).is_ok()
                        {
                            let _ = fs::remove_dir_all(stage);
                        }
                        if auth_verified
                            && registry.mark_account_status(
                                &bg_account_id,
                                AccountStatus::Ready,
                                identity,
                            )
                        {
                            crate::agent::backends::shared_server::notify_account_changed(
                                &bg_account_id,
                            );
                            record_terminal(None);
                            if fetch_identity
                                && let Some(account) = registry.get_account(&bg_account_id)
                            {
                                registry.refresh_claude_identity(vec![account]);
                            }
                        } else {
                            let message = "CLI sign-in finished without creating valid authentication credentials.".to_owned();
                            record_terminal(Some(message.clone()));
                            if fresh {
                                registry.mark_account_status(
                                    &bg_account_id,
                                    AccountStatus::Error { message },
                                    None,
                                );
                            }
                        }
                    } else {
                        if let Some(stage) = &bg_staging
                            && verify_no_symlink_escape(&registry.user_data, stage).is_ok()
                        {
                            let _ = fs::remove_dir_all(stage);
                        }
                        let message = match exit_code {
                            Some(code) => format!("CLI sign-in failed (exit code {code})."),
                            None => "CLI sign-in terminated before completing.".to_owned(),
                        };
                        record_terminal(Some(message.clone()));
                        if fresh {
                            registry.mark_account_status(
                                &bg_account_id,
                                AccountStatus::Error { message },
                                None,
                            );
                        }
                    }

                    let _ = exit_tx.send(true);
                    if retain_pending_for_cancel_retry {
                        // R8 P2-15: Keep entry alive with `cancelling = false` so retry succeeds.
                        if let Some(entry) = registry.pending_logins.relock().get_mut(&bg_login_id)
                        {
                            entry.cancelling = false;
                        }
                    } else {
                        registry.pending_logins.relock().remove(&bg_login_id);
                    }
                    // Wake `add_cli_start` AFTER terminal status has been recorded so fast exits
                    // within the initial 1.2s window return `"completed"` / `"error"` immediately.
                    if let Some(tx) = url_sender.take() {
                        let _ = tx.send(None);
                    }
                });

                let auth_url =
                    tokio::time::timeout(Duration::from_millis(INITIAL_AUTH_URL_WAIT_MS), url_rx)
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .flatten()
                        .or_else(|| auth_url_slot.relock().clone());

                let current = self
                    .get_account(&account_id)
                    .unwrap_or_else(|| stored.to_wire());
                let (status, error) = match self.cli_login_status_for_caller(&login_id, &owner_key)
                {
                    Ok(result) => (result.status, result.error),
                    Err(error) => ("error".into(), Some(error)),
                };
                AddCliStartResponse {
                    login_id: Some(login_id),
                    account: Some(current),
                    auth_url,
                    status,
                    error,
                }
            }
        }
    }

    /// Cancels an in-flight CLI login, waiting for the child process to exit & be reaped BEFORE
    /// cleaning up `.reauth-login` or unverified account files (avoiding late credential-write races).
    ///
    /// Fails closed if child termination is not confirmed within the reap timeout (leaving disk
    /// untouched so a still-running login process cannot race with directory deletion) or if cleanup
    /// fails.
    pub async fn add_cli_cancel(&self, login_id: &str) -> AddCliCancelResponse {
        self.add_cli_cancel_with_timeout(login_id, Duration::from_secs(5))
            .await
    }

    pub async fn add_cli_cancel_with_timeout(
        &self,
        login_id: &str,
        reap_timeout: Duration,
    ) -> AddCliCancelResponse {
        // R5 P2-13: Keep the entry in `pending_logins` (marked `cancelling = true`) while waiting
        // for child reap so concurrent `cli_login_status` polls NEVER receive a spurious `not_found`!
        let (cancel_tx, mut exit_rx, account_id, staging_dir, account_dir, fresh_account) = {
            let mut map = self.pending_logins.relock();
            let Some(entry) = map.get_mut(login_id) else {
                return AddCliCancelResponse::refused("login session not found");
            };
            entry.cancelling = true;
            (
                entry.cancel_tx.take(),
                entry.exit_rx.clone(),
                entry.account_id.clone(),
                entry.staging_dir.clone(),
                entry.account_dir.clone(),
                entry.fresh_account,
            )
        };
        if let Some(tx) = cancel_tx {
            let _ = tx.send(());
        }
        // Wait for the child process tree to terminate and be reaped BEFORE touching disk!
        let exit_confirmed = matches!(
            tokio::time::timeout(reap_timeout, exit_rx.wait_for(|exited| *exited)).await,
            Ok(Ok(_))
        );
        if !exit_confirmed {
            // Leave entry registered (clearing `cancelling`) so callers can keep polling or retry
            // cancel; NEVER delete a directory while the login child process may still be alive!
            if let Some(entry) = self.pending_logins.relock().get_mut(login_id) {
                entry.cancelling = false;
            }
            return AddCliCancelResponse::refused(
                "timed out waiting for CLI login process to exit; directory left untouched"
                    .to_owned(),
            );
        }

        let clear_cancelling = || {
            if let Some(entry) = self.pending_logins.relock().get_mut(login_id) {
                entry.cancelling = false;
            }
        };

        // R8 P2-15: Keep `login_id` in `pending_logins` until ALL cleanup steps (staging removal,
        // metadata removal, and profile dir removal) succeed so any transient failure can be retried!
        // Remove `.reauth-login` staging dir without disturbing committed account files.
        if let Some(stage) = &staging_dir {
            if let Err(err) = verify_no_symlink_escape(&self.user_data, stage) {
                clear_cancelling();
                return AddCliCancelResponse::refused(err);
            }
            if stage.exists()
                && let Err(err) = fs::remove_dir_all(stage)
            {
                clear_cancelling();
                return AddCliCancelResponse::refused(format!(
                    "failed to remove login staging directory: {err}"
                ));
            }
        }
        // R9 P2-14: If this account was freshly created and never completed auth, clean up its
        // unverified record AND any residual profile directory or pending-cleanup tombstone
        // (including on retry after metadata was already removed on an earlier failed attempt!).
        if fresh_account {
            if let Some(acct) = self.get_account(&account_id)
                && acct.last_verified_at_ms.is_none()
                && acct.status != AccountStatus::Ready
            {
                let rm = self.remove(&account_id);
                if !rm.ok {
                    clear_cancelling();
                    return AddCliCancelResponse {
                        ok: false,
                        error: rm
                            .error
                            .or_else(|| Some("failed to remove unverified account".to_owned())),
                    };
                }
            }
            if self.get_account(&account_id).is_none()
                && let Err(err) = self.cleanup_cancelled_profile(&account_id, &account_dir)
            {
                clear_cancelling();
                return AddCliCancelResponse::refused(err);
            }
        }
        // Cleanup succeeded: now remove `login_id` from `pending_logins` and record terminal status.
        if let Some(entry) = self.pending_logins.relock().remove(login_id) {
            let captured_url = entry.auth_url.relock().clone();
            self.record_terminal_login(
                entry.owner_key,
                login_id,
                account_id,
                captured_url,
                Some(CLI_LOGIN_CANCELLED.to_owned()),
            );
        }
        AddCliCancelResponse {
            ok: true,
            error: None,
        }
    }

    /// Registers a Direct API account, storing its `apiKey` ONLY in the encrypted `0600` vault.
    pub fn add_api(&self, req: AddApiRequest) -> AccountMutationResponse {
        if let Err(err) = self.verify_accounts_store_readable() {
            return AccountMutationResponse::refused(redact_secrets(&err));
        }
        let BackendId::DirectApi(provider) = req.backend else {
            return AccountMutationResponse::refused("backend must be a Direct API provider");
        };
        let label = match sanitize_label(&req.label) {
            Ok(label) => label,
            Err(err) => {
                return AccountMutationResponse::refused(err);
            }
        };
        let clean_key = req.api_key.trim();
        if clean_key.is_empty() && provider != DirectApiProvider::OpenAiCompatible {
            return AccountMutationResponse::refused("apiKey is required for this provider");
        }

        let custom_base_url = req
            .custom_base_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(str::to_owned);
        if let Some(url) = &custom_base_url
            && let Err(err) = validate_account_custom_base_url(url, !clean_key.is_empty())
        {
            return AccountMutationResponse::refused(redact_secrets(&err));
        }

        let account_id = match generate_id("acc") {
            Ok(id) => id,
            Err(err) => {
                return AccountMutationResponse::refused(err);
            }
        };

        if !clean_key.is_empty()
            && let Err(err) = self.vault.store(&account_id, clean_key)
        {
            return AccountMutationResponse::refused(redact_secrets(&err));
        }

        let now = now_unix_ms();
        let stored = StoredAccount {
            id: account_id.clone(),
            kind: AccountRuntimeKind::DirectApi,
            backend: req.backend,
            label,
            enabled: true,
            identity: AccountIdentity::default(),
            storage_spec: AccountStorageSpec::EncryptedSecret {
                secret_ref: account_id,
            },
            custom_base_url,
            catalog: Default::default(),
            cached_models: curated_models_for(req.backend),
            status: AccountStatus::Ready,
            created_at_ms: now,
            updated_at_ms: now,
            last_verified_at_ms: Some(now),
        };

        if let Err(err) = self.insert_account(stored.clone()) {
            let _ = self.vault.remove(&stored.id);
            return AccountMutationResponse::refused(redact_secrets(&err));
        }

        AccountMutationResponse {
            ok: true,
            account: Some(stored.to_wire()),
            error: None,
        }
    }

    /// Registers an OMP account (`isolated` profile dir or explicit `existing_host` opt-in).
    pub fn add_omp(&self, req: AddOmpRequest) -> AccountMutationResponse {
        if let Err(err) = self.verify_accounts_store_readable() {
            return AccountMutationResponse::refused(redact_secrets(&err));
        }
        let label = match sanitize_label(&req.label) {
            Ok(label) => label,
            Err(err) => {
                return AccountMutationResponse::refused(err);
            }
        };
        let account_id = match generate_id("acc") {
            Ok(id) => id,
            Err(err) => {
                return AccountMutationResponse::refused(err);
            }
        };

        let (storage_spec, created_dir) = match req.mode {
            OmpAddMode::Isolated => {
                let relative_dir = format!("omp/{account_id}");
                let dir = match resolve_isolated_dir_verified(&self.user_data, &relative_dir) {
                    Ok(dir) => dir,
                    Err(err) => {
                        return AccountMutationResponse::refused(err);
                    }
                };
                if let Err(err) = create_owner_dir(&dir) {
                    return AccountMutationResponse::refused(err);
                }
                if let Err(err) = verify_no_symlink_escape(&self.user_data, &dir) {
                    return AccountMutationResponse::refused(err);
                }
                (
                    AccountStorageSpec::OmpProfile {
                        relative_dir: Some(relative_dir),
                        isolated: true,
                    },
                    Some(dir),
                )
            }
            OmpAddMode::ExistingHost => (
                AccountStorageSpec::OmpProfile {
                    relative_dir: None,
                    isolated: false,
                },
                None,
            ),
        };

        let env = self.effective_discovery_env();
        let omp_installed = detect_cli_in(BackendId::Omp, &env).is_available();
        let now = now_unix_ms();
        let status = if omp_installed {
            AccountStatus::Ready
        } else {
            AccountStatus::BinaryMissing
        };

        let stored = StoredAccount {
            id: account_id,
            kind: AccountRuntimeKind::Omp,
            backend: BackendId::Omp,
            label,
            enabled: true,
            identity: AccountIdentity::default(),
            storage_spec,
            custom_base_url: None,
            catalog: super::types::CatalogStamp {
                omp_providers: created_dir.as_ref().map(|_| Default::default()),
                ..Default::default()
            },
            cached_models: curated_models_for(BackendId::Omp),
            status: status.clone(),
            created_at_ms: now,
            updated_at_ms: now,
            last_verified_at_ms: (status == AccountStatus::Ready).then_some(now),
        };

        if let Err(err) = self.insert_account(stored.clone()) {
            if let Some(dir) = created_dir {
                let _ = fs::remove_dir_all(dir);
            }
            return AccountMutationResponse::refused(redact_secrets(&err));
        }

        AccountMutationResponse {
            ok: true,
            account: Some(stored.to_wire()),
            error: None,
        }
    }

    /// Updates mutable metadata (`label`, `enabled`, `customBaseUrl`) on a registered account.
    pub fn replace_api_key(&self, id: &str, key: &str) -> Result<AccountMutationResponse, String> {
        let mut state = self.state.relock();
        self.ensure_accounts_loaded(&mut state)?;
        let account = state
            .accounts_doc
            .accounts
            .iter()
            .find(|a| a.id == id)
            .ok_or("Account not found.")?;
        let AccountStorageSpec::EncryptedSecret { secret_ref } = &account.storage_spec else {
            return Err("Select a direct API account.".into());
        };
        if key.trim().is_empty() {
            return Err("Enter an API key.".into());
        }
        if let Some(url) = &account.custom_base_url {
            validate_account_custom_base_url(url, true)?;
        }
        self.vault.store(secret_ref, key.trim())?;
        crate::usage::book_for_dir(&self.user_data).clear_auth_failure(id);
        Ok(AccountMutationResponse {
            ok: true,
            account: Some(account.to_wire()),
            error: None,
        })
    }

    pub fn update(&self, req: UpdateAccountRequest) -> AccountMutationResponse {
        let mut guard = self.state.relock();
        if let Err(err) = self.ensure_accounts_loaded(&mut guard) {
            return AccountMutationResponse::refused(redact_secrets(&err));
        }

        let Some(pos) = guard
            .accounts_doc
            .accounts
            .iter()
            .position(|a| a.id == req.id)
        else {
            return AccountMutationResponse::refused(format!("account `{}` not found", req.id));
        };

        let mut updated = guard.accounts_doc.accounts[pos].clone();
        if let Some(raw_label) = req.label {
            match sanitize_label(&raw_label) {
                Ok(label) => updated.label = label,
                Err(err) => {
                    return AccountMutationResponse::refused(err);
                }
            }
        }
        if let Some(enabled) = req.enabled {
            updated.enabled = enabled;
        }
        if let Some(maybe_url) = req.custom_base_url {
            let clean_url = maybe_url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .map(str::to_owned);
            if let Some(url) = &clean_url {
                let has_secret = updated
                    .storage_spec
                    .secret_ref()
                    .is_some_and(|sref| self.vault.has_secret(sref));
                if let Err(err) = validate_account_custom_base_url(url, has_secret) {
                    return AccountMutationResponse::refused(redact_secrets(&err));
                }
            }
            updated.custom_base_url = clean_url;
        }
        updated.updated_at_ms = now_unix_ms();

        let mut next_doc = guard.accounts_doc.clone();
        next_doc.accounts[pos] = updated.clone();
        if let Err(err) = self.commit_accounts(&mut guard, next_doc) {
            return AccountMutationResponse::refused(redact_secrets(&err));
        }
        drop(guard);
        crate::agent::backends::shared_server::notify_account_changed(&updated.id);

        AccountMutationResponse {
            ok: true,
            account: Some(updated.to_wire()),
            error: None,
        }
    }

    async fn import_identity(
        &self,
        kind: ProviderCliKind,
        binary: Option<&Path>,
        dir: &Path,
        secret: Option<&str>,
        windows: bool,
    ) -> Option<AccountIdentity> {
        let binary = binary?;
        if kind != ProviderCliKind::Antigravity {
            return cli_profile_identity(kind, binary, dir, windows).await;
        }
        let key = secret?;
        let text = self.vault.load(key).ok()??;
        let temp = tempfile::tempdir_in(dir).ok()?;
        let root = temp.path().join(".gemini");
        prepare_agy_conversations(&self.user_data, &root).ok()?;
        let file = root.join(AGY_TOKEN);
        if write_durable_bytes(&file, text.as_bytes(), Some(0o600), 0o700).is_err() {
            return None;
        }
        let identity = cli_profile_identity(kind, binary, temp.path(), windows).await?;
        verify_no_symlink_escape(&self.user_data, &file).ok()?;
        let refreshed = read_agy_token(&file)?;
        (refreshed == text || self.vault.store(key, &refreshed).is_ok()).then_some(identity)
    }

    /// Re-verifies a registered account's binary, isolation dir, and encrypted credentials.
    pub async fn verify(self: &Arc<Self>, id: &str) -> AccountMutationResponse {
        let env = self.effective_discovery_env();
        let (snapshot, _profile) = {
            let mut guard = self.state.relock();
            if let Err(err) = self.ensure_accounts_loaded(&mut guard) {
                return AccountMutationResponse::refused(redact_secrets(&err));
            }

            let Some(pos) = guard.accounts_doc.accounts.iter().position(|a| a.id == id) else {
                return AccountMutationResponse::refused(format!("account `{id}` not found"));
            };

            (
                guard.accounts_doc.accounts[pos].clone(),
                guard
                    .profile_users
                    .entry(id.to_owned())
                    .or_default()
                    .acquire(),
            )
        };
        let mut acct = snapshot.clone();
        let now = now_unix_ms();
        let mut transient_verify_error: Option<String> = None;
        let new_status = match acct.backend {
            BackendId::DirectApi(provider) => {
                let has_key = acct
                    .storage_spec
                    .secret_ref()
                    .is_some_and(|sref| self.vault.has_secret(sref));
                if let Some(url) = &acct.custom_base_url {
                    if let Err(err) = validate_account_custom_base_url(url, has_key) {
                        AccountStatus::Error {
                            message: redact_secrets(&err),
                        }
                    } else if has_key || provider == DirectApiProvider::OpenAiCompatible {
                        AccountStatus::Ready
                    } else {
                        AccountStatus::NeedsAuth
                    }
                } else if has_key || provider == DirectApiProvider::OpenAiCompatible {
                    AccountStatus::Ready
                } else {
                    AccountStatus::NeedsAuth
                }
            }
            BackendId::ProviderCli(cli_kind) => {
                let info = detect_cli_in(acct.backend, &env);
                if !info.is_available() {
                    AccountStatus::BinaryMissing
                } else if let (Some(dir), Some(bin)) = (
                    self.identity_dir(&acct, cli_kind),
                    info.binary_path.as_deref(),
                ) {
                    let probe = if cli_kind == ProviderCliKind::Antigravity {
                        let isolated = match agy_env(&dir) {
                            Ok(env) => env,
                            Err(error) => return AccountMutationResponse::refused(error),
                        };
                        let version = probe_agy_version(bin, env.is_windows, &isolated).await;
                        // A version check says nothing about the account's credentials.
                        if let Err(error) = require_file_storage(version) {
                            CliIdentityProbe::Transient(error.to_string())
                        } else {
                            match materialize_antigravity_auth(Arc::clone(self), id, &isolated) {
                                Ok(_lease) => {
                                    cli_profile_identity_probe(cli_kind, bin, &dir, env.is_windows)
                                        .await
                                }
                                Err(crate::agent::types::AgentError::InvalidSpec { message })
                                    if message.starts_with("Sign in") =>
                                {
                                    CliIdentityProbe::SignedOut
                                }
                                Err(err) => CliIdentityProbe::Transient(err.to_string()),
                            }
                        }
                    } else {
                        cli_profile_identity_probe(cli_kind, bin, &dir, env.is_windows).await
                    };
                    match probe {
                        CliIdentityProbe::SignedIn(mut identity) => {
                            // A Codex ID token can omit a tier already reported by this account's app-server.
                            if cli_kind == ProviderCliKind::Codex
                                && identity.plan_tier.is_none()
                                && (identity.email.is_none()
                                    || identity.email == acct.identity.email)
                            {
                                identity.plan_tier = acct.identity.plan_tier.take();
                            }
                            acct.identity.email = identity.email;
                            acct.identity.plan_tier = identity.plan_tier;
                            AccountStatus::Ready
                        }
                        CliIdentityProbe::SignedOut => AccountStatus::NeedsAuth,
                        CliIdentityProbe::Transient(message) => {
                            // Transient timeout/network/Keychain hiccup: NEVER downgrade an
                            // already-Ready account to NeedsAuth!
                            transient_verify_error = Some(message);
                            acct.status.clone()
                        }
                    }
                } else {
                    AccountStatus::NeedsAuth
                }
            }
            BackendId::Omp => {
                if detect_cli_in(BackendId::Omp, &env).is_available() {
                    AccountStatus::Ready
                } else {
                    AccountStatus::BinaryMissing
                }
            }
        };

        if let Some(err_message) = transient_verify_error {
            return AccountMutationResponse {
                ok: false,
                account: Some(acct.to_wire()),
                error: Some(redact_secrets(&err_message)),
            };
        }

        if acct.catalog.models_source == super::types::ModelsSource::Fallback
            && let Some(models) = self.codex_models(&acct)
        {
            acct.cached_models = models;
        }
        acct.status = new_status.clone();
        acct.updated_at_ms = now;
        acct.last_verified_at_ms = Some(now);

        let mut guard = self.state.relock();
        let Some(pos) = guard
            .accounts_doc
            .accounts
            .iter()
            .position(|a| a == &snapshot)
        else {
            return AccountMutationResponse::refused("Account changed during verification.");
        };
        let mut next_doc = guard.accounts_doc.clone();
        next_doc.accounts[pos] = acct.clone();
        if let Err(err) = self.commit_accounts(&mut guard, next_doc) {
            return AccountMutationResponse::refused(redact_secrets(&err));
        }
        drop(guard);
        if new_status == AccountStatus::Ready {
            crate::usage::book_for_dir(&self.user_data).clear_auth_failure(&acct.id);
            crate::usage::active::clear_account_pace(&self.user_data, &acct.id);
        } else {
            crate::agent::backends::shared_server::notify_account_changed(&acct.id);
        }

        let ok = new_status == AccountStatus::Ready;
        let error = match new_status {
            AccountStatus::Error { message } => Some(message),
            AccountStatus::BinaryMissing => Some(format!("{} binary is missing", acct.backend)),
            AccountStatus::NeedsAuth => Some("account requires authentication".to_owned()),
            AccountStatus::Ready => None,
        };
        AccountMutationResponse {
            ok,
            account: Some(acct.to_wire()),
            error,
        }
    }

    /// Removes a registered account, deletes its isolated profile dir and encrypted secret,
    /// cleans up all dangling references in `OrchestrationConfig`, and reports `clearedRoles`.
    pub fn remove(&self, id: &str) -> RemoveAccountResponse {
        self.remove_with(id, None, |dir| fs::remove_dir_all(dir), std::thread::sleep)
    }

    pub(super) fn remove_with(
        &self,
        id: &str,
        reaped_login: Option<&str>,
        delete: impl FnMut(&Path) -> std::io::Result<()>,
        mut sleep: impl FnMut(Duration),
    ) -> RemoveAccountResponse {
        let mut guard = self.state.relock();
        if guard.reauthenticating.contains(id)
            || self.pending_logins.relock().iter().any(|(login, entry)| {
                entry.account_id == id
                    && Some(login.as_str()) != reaped_login
                    && !*entry.exit_rx.borrow()
            })
        {
            return RemoveAccountResponse::refused("Cancel the pending login first.");
        }
        if let Err(err) = self
            .ensure_accounts_loaded(&mut guard)
            .and_then(|()| self.ensure_orchestration_loaded(&mut guard))
        {
            return RemoveAccountResponse::refused(redact_secrets(&err));
        }

        let Some(pos) = guard.accounts_doc.accounts.iter().position(|a| a.id == id) else {
            return RemoveAccountResponse::refused(format!("account `{id}` not found"));
        };

        let removed = guard.accounts_doc.accounts[pos].clone();

        // 1. Verify isolated profile dir against symlink escapes BEFORE touching disk.
        let verified_dir = if let Some(rel) = removed.storage_spec.relative_dir() {
            match resolve_isolated_dir_verified(&self.user_data, rel) {
                Ok(dir) => Some(dir),
                Err(err) => {
                    return RemoveAccountResponse::refused(redact_secrets(&err));
                }
            }
        } else {
            None
        };

        // 2. Persist cleared orchestration refs FIRST so a metadata save failure can NEVER leave
        // an existing account whose vault secret or isolated profile directory was already wiped!
        let prev_orch = guard.orchestration_doc.clone();
        let mut next_orch = prev_orch.clone();
        let mut next_accounts = guard.accounts_doc.clone();
        next_accounts.accounts.remove(pos);
        let cleared_roles = prune_missing_accounts(&mut next_orch.config, &next_accounts.accounts);
        let orch_changed = !cleared_roles.is_empty();
        if orch_changed {
            next_orch.revision = next_orch.revision.saturating_add(1);
            if let Err(err) = self.persist_orchestration(&next_orch) {
                return RemoveAccountResponse::refused(redact_secrets(&err));
            }
        }

        // 2b. R5 P1-7: Persist the pending-cleanup tombstone BEFORE removing the account from
        // `accounts.json` so a crash or transient OS file-lock failure after metadata commit can
        // NEVER orphan vault secrets or isolated profile directories! If persisting the tombstone
        // fails, abort cleanly before modifying `accounts.json`.
        let tombstone = PendingAccountCleanup {
            account_id: Some(id.to_owned()),
            secret_ref: removed.storage_spec.secret_ref().map(str::to_owned),
            relative_dir: removed.storage_spec.relative_dir().map(str::to_owned),
        };
        let has_tombstone = tombstone.secret_ref.is_some() || tombstone.relative_dir.is_some();
        if has_tombstone && let Err(err) = self.record_pending_cleanup(tombstone.clone()) {
            if orch_changed {
                let _ = self.persist_orchestration(&prev_orch);
            }
            return RemoveAccountResponse::refused(redact_secrets(&err));
        }

        // 3. Persist updated `accounts.json` BEFORE destroying credentials or profile directory;
        // if this fails, roll back the tombstone & prior `orchestration.json` best-effort.
        if let Err(err) = self.commit_accounts(&mut guard, next_accounts) {
            if has_tombstone {
                self.update_pending_cleanup(&tombstone, None);
            }
            if orch_changed {
                let _ = self.persist_orchestration(&prev_orch);
            }
            return RemoveAccountResponse::refused(redact_secrets(&err));
        }
        if orch_changed {
            guard.orchestration_doc = next_orch;
        }
        let users = guard.profile_users.entry(id.to_owned()).or_default();
        users.removing = true;
        users.servers = crate::agent::backends::shared_server::notify_account_changed(id);
        let users = users.clone();
        drop(guard);

        // R16 B2a: Main reads an open tab's saved session once it hears of the removal, by which time the profile below
        // may be gone: what those sessions hold is kept first.
        if let Some(dir) = &verified_dir {
            crate::agent::ipc::keep_saved_sessions_under(dir);
        }

        // Item 10: Always emit `accounts.changed` (with `removedAccountId`) and
        // `orchestration.changed` IMMEDIATELY once metadata commits — EVEN IF post-commit vault or
        // directory cleanup hits an OS error — so Main ALWAYS kills/invalidates open sidecars!
        super::ipc::notify_accounts_changed(self, None, Some(id));
        if orch_changed {
            super::ipc::notify_orchestration_changed(self);
        }

        // 4. Now that metadata removal is durably committed and subscribers notified, delete
        // encrypted secret from vault and isolated profile dir (strictly verified under
        // `<userData>/accounts/`). Narrow or clear the pre-recorded tombstone once deleted!
        if verified_dir.is_some() && !users.wait(&mut sleep) {
            if let Some(entry) = self.state.relock().profile_users.get_mut(id) {
                entry.removing = false;
            }
            return RemoveAccountResponse {
                ok: false,
                cleared_roles,
                error: Some("Account profile is still in use. Cleanup deferred.".into()),
            };
        }
        let mut pending_secret: Option<String> = None;
        let mut pending_dir: Option<String> = None;
        let mut cleanup_errors: Vec<String> = Vec::new();

        if let Some(sref) = removed.storage_spec.secret_ref()
            && let Err(err) = self.vault.remove(sref)
        {
            pending_secret = Some(sref.to_owned());
            cleanup_errors.push(redact_secrets(&err));
        }

        if let Some(dir) = &verified_dir
            && matches!(
                removed.storage_spec,
                AccountStorageSpec::OmpProfile { isolated: true, .. }
            )
        {
            let _lock = self.cleanup_lock.relock();
            if verify_no_symlink_escape(&self.user_data, dir).is_ok() {
                reconsent::preserve(dir);
            }
        }
        if let Some(dir) = &verified_dir
            && let Err(err) = cleanup::remove_dir(&self.user_data, dir, delete, sleep)
        {
            pending_dir = removed.storage_spec.relative_dir().map(str::to_owned);
            cleanup_errors.push(err);
        }
        if pending_secret.is_some() || pending_dir.is_some() {
            self.update_pending_cleanup(
                &tombstone,
                Some(PendingAccountCleanup {
                    account_id: Some(id.to_owned()),
                    secret_ref: pending_secret,
                    relative_dir: pending_dir,
                }),
            );
            self.state.relock().profile_users.remove(id);
            return RemoveAccountResponse {
                ok: false,
                cleared_roles,
                error: Some(cleanup_errors.join("; ")),
            };
        }

        if has_tombstone {
            self.update_pending_cleanup(&tombstone, None);
        }
        self.state.relock().profile_users.remove(id);
        let _ = self.sweep_pending_cleanups();
        RemoveAccountResponse {
            ok: true,
            cleared_roles,
            error: None,
        }
    }

    /// Reads the persisted [`OrchestrationConfig`] and its monotonic revision.
    pub fn orchestration_get(&self) -> Result<OrchestrationGetResponse, String> {
        self.orchestration_get_checked()
            .map_err(|fault| fault.message)
    }

    /// Role resolution needs both documents. Keep the failing store's code through IPC.
    pub(super) fn orchestration_get_checked(&self) -> Result<OrchestrationGetResponse, Fault> {
        let mut guard = self.state.relock();
        self.ensure_accounts_loaded(&mut guard).map_err(|err| {
            Fault::new(
                "corrupt_accounts_store",
                format!("Cannot load {ACCOUNTS_FILE_NAME} for orchestration: {err}"),
            )
        })?;
        self.ensure_orchestration_loaded(&mut guard)
            .map_err(|err| {
                Fault::new(
                    "corrupt_orchestration_store",
                    format!("Cannot load {ORCHESTRATION_FILE_NAME}: {err}"),
                )
            })?;
        Ok(OrchestrationGetResponse {
            config: orchestration_snapshot(&guard),
            revision: guard.orchestration_doc.revision,
            core_instance_id: Some(super::ipc::core_instance_id().to_owned()),
        })
    }

    /// Validates all referenced `accountId`s against `AccountRegistry` and atomically persists
    /// `<userData>/orchestration.json` with `0600` permissions.
    pub fn orchestration_update(&self, config: OrchestrationConfig) -> OrchestrationUpdateResponse {
        self.orchestration_update_checked(config, None)
    }

    /// Optimistic-concurrency `orchestration:update`: when `expected_revision` is supplied and does
    /// not match the persisted revision, refuses with `"revision_conflict"` and returns the current
    /// authoritative `config` + `revision` so concurrent windows never silently clobber each other.
    pub fn orchestration_update_checked(
        &self,
        mut config: OrchestrationConfig,
        expected_revision: Option<u64>,
    ) -> OrchestrationUpdateResponse {
        let cid = Some(super::ipc::core_instance_id().to_owned());
        let mut guard = self.state.relock();
        if let Err(err) = self
            .ensure_accounts_loaded(&mut guard)
            .and_then(|()| self.ensure_orchestration_loaded(&mut guard))
        {
            return OrchestrationUpdateResponse {
                ok: false,
                config: None,
                revision: guard.orchestration_doc.revision,
                core_instance_id: cid,
                error: Some(redact_secrets(&err)),
            };
        }

        if let Some(expected) = expected_revision
            && guard.orchestration_doc.revision != expected
        {
            return OrchestrationUpdateResponse {
                ok: false,
                config: Some(orchestration_snapshot(&guard)),
                revision: guard.orchestration_doc.revision,
                core_instance_id: cid,
                error: Some("revision_conflict".to_owned()),
            };
        }

        // Old clients may round-trip the raw document. Only forgive missing IDs already
        // present at this revision. Newly supplied unknown accounts still fail validation.
        let state = &mut *guard;
        let accounts = &state.accounts_doc.accounts;
        let stale: HashSet<_> = orchestration_refs_mut(&mut state.orchestration_doc.config)
            .map(|r| r.account_id.as_str())
            .filter(|id| !accounts.iter().any(|a| a.id == *id))
            .collect();
        if !stale.is_empty() {
            clear_model_refs(&mut config, |r| stale.contains(r.account_id.as_str()));
        }
        if let Err(err) = validate_orchestration_refs(&config, &guard.accounts_doc.accounts) {
            return OrchestrationUpdateResponse {
                ok: false,
                config: None,
                revision: guard.orchestration_doc.revision,
                core_instance_id: cid,
                error: Some(err),
            };
        }
        resolve_legacy_models(&mut config, &guard.accounts_doc.accounts);
        clamp_orchestration_options(&mut config, &guard.accounts_doc.accounts);
        // Automatic account rotation is always ON and cannot be disabled.
        config.rotate_on_usage_limit = true;

        let mut next_doc = guard.orchestration_doc.clone();
        role_sync::record_edits(
            &mut next_doc,
            &orchestration_snapshot(&guard),
            &config,
            &guard.accounts_doc.accounts,
        );
        next_doc.config = config.clone();
        next_doc.revision = next_doc.revision.saturating_add(1);
        if let Err(err) = self.persist_orchestration(&next_doc) {
            return OrchestrationUpdateResponse {
                ok: false,
                config: None,
                revision: guard.orchestration_doc.revision,
                core_instance_id: cid,
                error: Some(redact_secrets(&err)),
            };
        }
        let changed = guard.orchestration_doc.role_sync != next_doc.role_sync;
        guard.orchestration_doc = next_doc;
        if changed && let Some(events) = self.desktop_events.relock().as_ref() {
            events.send("desktop.rolesChanged", &serde_json::Value::Null);
        }

        OrchestrationUpdateResponse {
            ok: true,
            config: Some(config),
            revision: guard.orchestration_doc.revision,
            core_instance_id: cid,
            error: None,
        }
    }

    fn insert_account(&self, account: StoredAccount) -> Result<(), String> {
        let mut guard = self.state.relock();
        self.ensure_accounts_loaded(&mut guard)?;
        let mut next_doc = guard.accounts_doc.clone();
        let isolated_omp = match &account.storage_spec {
            AccountStorageSpec::OmpProfile {
                isolated: true,
                relative_dir: Some(rel),
            } => Some(resolve_isolated_dir_verified(&self.user_data, rel)?),
            _ => None,
        };
        next_doc.accounts.push(account);
        self.commit_accounts(&mut guard, next_doc)?;
        // Consume only on successful registration, before readers can open the profile.
        if let Some(dir) = isolated_omp {
            let _lock = self.cleanup_lock.relock();
            reconsent::seed(&dir);
        }
        Ok(())
    }

    fn mark_account_status(
        self: &Arc<Self>,
        account_id: &str,
        status: AccountStatus,
        identity: Option<AccountIdentity>,
    ) -> bool {
        let mut guard = self.state.relock();
        if self.ensure_accounts_loaded(&mut guard).is_err() {
            return false;
        }
        let Some(pos) = guard
            .accounts_doc
            .accounts
            .iter()
            .position(|a| a.id == account_id)
        else {
            return false;
        };
        let now = now_unix_ms();
        let mut next_doc = guard.accounts_doc.clone();
        next_doc.accounts[pos].status = status.clone();
        if let Some(identity) = identity {
            next_doc.accounts[pos].identity = identity;
        }
        next_doc.accounts[pos].updated_at_ms = now;
        if status == AccountStatus::Ready {
            next_doc.accounts[pos].last_verified_at_ms = Some(now);
        }
        if self.commit_accounts(&mut guard, next_doc).is_ok() {
            drop(guard);
            if status == AccountStatus::Ready {
                crate::usage::book_for_dir(&self.user_data).clear_auth_failure(account_id);
                crate::usage::active::clear_account_pace(&self.user_data, account_id);
            }
            super::ipc::notify_accounts_changed(self, None, None);
            if status == AccountStatus::Ready {
                self.start_catalog(account_id.to_owned(), true);
                if self.discovery_env_override.is_none() {
                    crate::usage::active::after_login(self, account_id);
                }
            }
            return true;
        }
        false
    }
}

/// Strips userinfo, query parameters, and URL fragments from any legacy persisted `customBaseUrl`
/// so previously stored URLs carrying embedded credentials or tokens can never leak via
/// `accounts:list` or `accounts:changed`.
pub fn sanitize_stored_custom_base_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parsed = url::Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    parsed.set_query(None);
    parsed.set_fragment(None);
    let cleaned = parsed.to_string();
    Some(cleaned.trim_end_matches('/').to_owned())
}

/// `accounts.json` as loaded: `sanitized` when the loaded document differs from the file (a
/// stripped `customBaseUrl`, a schema upgrade) and must be written back; `dropped` names the
/// host-`~/.omp` OMP accounts a v1 file held without the person's choice.
struct LoadedAccounts {
    doc: AccountsDocument,
    sanitized: bool,
    dropped: Vec<String>,
    reset: bool,
}

#[derive(Clone, Copy)]
enum Load {
    ReadOnly,
    Repair,
    // Cleanup must never infer that credentials are unused from a damaged registry.
    Strict,
}

fn save_document<T: serde::de::DeserializeOwned>(
    path: &Path,
    bytes: &[u8],
) -> Result<(), crate::server::Fault> {
    write_json::<T>(path, bytes, |_| Ok(()))
}

fn preserve_corrupt(path: &Path, bytes: &[u8]) -> Result<PathBuf, crate::server::Fault> {
    quarantine(path, bytes, |stamp| format!("corrupt.{stamp}.bak"))
}

/// The flag marks a reset without a trustworthy active account set. Only the locked
/// registry may repair a file. Read-only callers can still use its previous version.
fn read_document<T: Default + Serialize + serde::de::DeserializeOwned>(
    path: &Path,
    mode: Load,
) -> Result<(T, bool), String> {
    let Some(bytes) = read_optional(path).map_err(|fault| fault.message)? else {
        return Ok((T::default(), false));
    };
    let backup_path = path.with_added_extension("bak");
    match serde_json::from_slice(&bytes) {
        Ok(doc) => {
            if matches!(mode, Load::Repair)
                && matches!(read_backup::<T>(&backup_path), Ok(None))
                && let Err(err) = save_document::<T>(&backup_path, &bytes)
            {
                eprintln!("[accounts] could not seed backup: {}", err.message);
            }
            return Ok((doc, false));
        }
        Err(err) if matches!(mode, Load::Strict) => return Err(err.to_string()),
        Err(_) => {}
    }
    let backup = read_backup::<T>(&backup_path).map_err(|fault| fault.message)?;
    let reset = backup.is_none();
    let doc = backup.unwrap_or_default();
    if matches!(mode, Load::Repair) {
        let aside = preserve_corrupt(path, &bytes).map_err(|fault| fault.message)?;
        let replacement = serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())?;
        if reset {
            save_document::<T>(&backup_path, &replacement).map_err(|fault| fault.message)?;
        }
        save_document::<T>(path, &replacement).map_err(|fault| fault.message)?;
        crate::prefs::record_recovery(path, &aside, !reset, None);
    }
    Ok((doc, reset))
}

fn read_accounts_doc(path: &Path, mode: Load) -> Result<LoadedAccounts, String> {
    let (mut doc, reset) = read_document::<AccountsDocument>(path, mode)?;
    let mut sanitized = false;
    for acct in &mut doc.accounts {
        // A read-only caller does not run ensure_accounts_loaded's catalog migrations.
        if matches!(mode, Load::ReadOnly) {
            if acct.backend == BackendId::ProviderCli(ProviderCliKind::ClaudeCode) {
                acct.cached_models = super::models::settle_stored_claude_aliases(std::mem::take(
                    &mut acct.cached_models,
                ));
            }
            clean_catalog(acct.backend, &mut acct.cached_models);
        }
        let cleaned = acct
            .custom_base_url
            .as_deref()
            .and_then(sanitize_stored_custom_base_url);
        if cleaned != acct.custom_base_url {
            acct.custom_base_url = cleaned;
            sanitized = true;
        }
    }
    let dropped = drop_unconsented_host_omp_accounts(&mut doc);
    if doc.version < ACCOUNTS_SCHEMA_VERSION {
        doc.version = ACCOUNTS_SCHEMA_VERSION;
        sanitized = true;
    }
    Ok(LoadedAccounts {
        doc,
        sanitized,
        dropped,
        reset,
    })
}

/// Removes, from a pre-v2 document, every OMP account that runs on the host's shared `~/.omp`
/// (see [`ACCOUNTS_SCHEMA_VERSION`]) and returns their ids. Isolated OMP accounts, CLI accounts and
/// API accounts stay as they are; a v2 document is never changed.
fn drop_unconsented_host_omp_accounts(doc: &mut AccountsDocument) -> Vec<String> {
    if doc.version >= ACCOUNTS_SCHEMA_VERSION {
        return Vec::new();
    }
    let mut dropped = Vec::new();
    doc.accounts.retain(|acct| {
        let host_omp = acct.backend == BackendId::Omp
            && matches!(
                acct.storage_spec,
                AccountStorageSpec::OmpProfile {
                    isolated: false,
                    ..
                }
            );
        if host_omp {
            dropped.push(acct.id.clone());
        }
        !host_omp
    });
    if !dropped.is_empty() {
        doc.revision = doc.revision.saturating_add(1);
    }
    dropped
}

fn sanitize_label(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("account label must not be empty".to_owned());
    }
    if trimmed.chars().count() > MAX_LABEL_LEN {
        return Err(format!(
            "account label must be at most {MAX_LABEL_LEN} characters"
        ));
    }
    if trimmed.bytes().any(|b| matches!(b, b'\0' | b'\r' | b'\n')) {
        return Err("account label contains forbidden control characters".to_owned());
    }
    Ok(trimmed.to_owned())
}

fn generate_id(prefix: &str) -> Result<String, String> {
    let mut bytes = [0u8; 16];
    crate::sys::random(&mut bytes)
        .map_err(|err| format!("failed to generate random identifier: {err}"))?;
    Ok(format!("{prefix}_{}", crate::hex(&bytes[..10])))
}

fn create_owner_dir(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder
            .create(dir)
            .map_err(|err| format!("failed to create isolated directory: {err}"))
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir).map_err(|err| format!("failed to create isolated directory: {err}"))
    }
}

fn detect_host_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            })
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

fn copy_file_0600(src: &Path, dst: &Path) -> std::io::Result<()> {
    let src_meta = fs::symlink_metadata(src)?;
    if src_meta.file_type().is_symlink() || !src_meta.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "refusing to copy symlink or non-regular file",
        ));
    }
    if let Ok(dst_meta) = fs::symlink_metadata(dst)
        && dst_meta.file_type().is_symlink()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "refusing to overwrite symlinked destination file",
        ));
    }
    let bytes = fs::read(src)?;
    write_durable_bytes(dst, &bytes, Some(0o600), 0o700)
        .map_err(|fault| std::io::Error::other(fault.message))?;
    Ok(())
}

/// Copies host CLI login artifacts into the newly created isolated directory ONLY when the user
/// explicitly requested `CliAddMode::ImportHost`.
///
/// Returns `Ok(true)` ONLY when actual credential/auth proof was imported (never for config-only
/// files like `settings.json` or `config.toml`), and fails closed (`Err`) if vault encryption
/// fails for Antigravity (never falling back to plaintext copy).
fn import_host_cli_credentials(
    cli: ProviderCliKind,
    host_home: Option<&Path>,
    isolated_dir: &Path,
    secret_ref: Option<&str>,
    vault: &SecretVault,
) -> Result<bool, String> {
    let Some(home) = host_home else {
        return Ok(false);
    };
    match cli {
        ProviderCliKind::ClaudeCode => {
            let source = home.join(".claude/.credentials.json");
            if !claude_file_current(&source) {
                return Ok(false);
            }
            copy_file_0600(&source, &isolated_dir.join(".credentials.json"))
                .map_err(|e| e.to_string())?;
            Ok(true)
        }
        ProviderCliKind::Codex => {
            let mut imported_auth = false;
            let host_codex = home.join(".codex");
            // Copy optional config.toml without counting as auth proof.
            let cfg_src = host_codex.join("config.toml");
            if cfg_src.is_file() {
                let _ = copy_file_0600(&cfg_src, &isolated_dir.join("config.toml"));
            }
            let auth_src = host_codex.join("auth.json");
            let auth_dst = isolated_dir.join("auth.json");
            if auth_src.is_file()
                && copy_file_0600(&auth_src, &auth_dst).is_ok()
                && codex_auth(&auth_dst).is_some()
            {
                imported_auth = true;
            }
            Ok(imported_auth)
        }
        ProviderCliKind::Antigravity => {
            let file = home.join(".gemini").join(AGY_TOKEN);
            let Some(text) = read_agy_token(&file) else {
                return Ok(false);
            };
            vault.store(
                secret_ref.ok_or("missing Antigravity vault reference")?,
                &text,
            )?;
            Ok(true)
        }
        ProviderCliKind::GenericPty => Ok(false),
    }
}

fn non_empty_str_field(val: &serde_json::Value, key: &str) -> bool {
    val.get(key)
        .and_then(serde_json::Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

/// Whether Claude Code can run on the sign-in in `path`: an access token in date, or an expired one its refresh token
/// (in date) renews on the next run. An isolated home whose access token lapsed overnight is not signed out.
fn claude_file_current(path: &Path) -> bool {
    crate::usage::active::claude::credentials_file(path)
        .is_some_and(|credentials| credentials.usable(now_unix_ms()))
}

pub const AGY_TOKEN: &str = "antigravity-cli/antigravity-oauth-token";

/// ACP lists conversations even for a new sign-in or a disposable catalog probe.
/// A token alone leaves this sibling directory missing on the first read.
pub(crate) fn prepare_agy_conversations(user_data: &Path, root: &Path) -> Result<(), String> {
    let dir = root.join("antigravity-cli").join("conversations");
    verify_no_symlink_escape(user_data, &dir)?;
    create_owner_dir(&dir)
}

/// Keep the same path in the token lease, the ACP flag and the quota subprocess.
/// Do not resolve a relative account directory against the core's working directory.
pub fn agy_env(dir: &Path) -> Result<BTreeMap<String, String>, String> {
    let path = dir.join(".gemini");
    let value = path.to_str().ok_or("Invalid Antigravity account path.")?;
    validate_isolated_env_entry("ANTIGRAVITY_GEMINI_DIR", value)?;
    let value = if cfg!(windows) {
        windows_agy_path(value).ok_or("Invalid Windows Antigravity account path.")?
    } else {
        value.to_owned()
    };
    Ok(BTreeMap::from([
        ("ANTIGRAVITY_GEMINI_DIR".into(), value),
        ("AGY_CLI_FORCE_FILE_TOKEN_STORAGE".into(), "true".into()),
    ]))
}

/// Unlike Win32's isAbsolute, an agy profile cannot be rooted on an implicit drive.
/// Keep UNC and extended-length prefixes so the registry's containment check sees the same root.
pub(crate) fn windows_agy_path(raw: &str) -> Option<String> {
    if raw.contains(['\0', '\r', '\n']) || raw.split(['/', '\\']).any(|part| part == "..") {
        return None;
    }
    let path = crate::fs::path::normalize_win32(raw);
    let plain = crate::fs::disk::spelled(Path::new(&path));
    if let Some(share) = plain.strip_prefix(r"\\") {
        let mut parts = share.split('\\');
        if matches!(parts.next(), None | Some("" | "." | "?"))
            || matches!(parts.next(), None | Some("" | "."))
            || share.contains(':')
        {
            return None;
        }
    } else if !matches!(plain.as_bytes(), [drive, b':', b'\\', tail @ ..]
        if drive.is_ascii_alphabetic() && !tail.contains(&b':'))
    {
        return None;
    }
    Some(path)
}

/// The arguments and extra environment of a CLI sign-in's child.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct CliLoginLaunch {
    pub(super) args: Vec<String>,
    pub(super) env: BTreeMap<String, String>,
}

/// How a CLI sign-in starts. A remote one (started from a paired computer or a paired page) finishes in the
/// initiator's browser, so nothing may open a browser on this computer:
/// - Claude Code opens its loopback URL with `BROWSER` when set (`url,OpenURL` through rundll32 or `open` otherwise),
///   so `BROWSER` names an exit-0 no-op (`inert_browser`) and Momo forwards the printed manual URL instead.
/// - Codex signs in with its device code (`--device-auth`), which opens no browser.
/// - Antigravity's `agy acp --login` ignores `BROWSER` and runs `rundll32 url.dll,FileProtocolHandler` on Windows
///   (`open` on macOS) unless it sees an SSH session, where it only prints the URL and reads the pasted code; the
///   marker gives it that terminal flow, whose redirect is Google's hosted page either way.
///
/// `HOME`/`USERPROFILE` are never set here: Claude Code reads its macOS Keychain item through them.
pub(super) fn cli_login_launch(
    kind: ProviderCliKind,
    remote: bool,
    windows: bool,
    inert_browser: &str,
) -> CliLoginLaunch {
    let args = match kind {
        ProviderCliKind::ClaudeCode => vec!["auth".into(), "login".into()],
        ProviderCliKind::Codex if remote => vec!["login".into(), "--device-auth".into()],
        ProviderCliKind::Codex => vec!["login".into()],
        ProviderCliKind::Antigravity => vec!["acp".into(), "--login".into()],
        ProviderCliKind::GenericPty => Vec::new(),
    };
    let mut env = BTreeMap::new();
    if remote {
        env.insert("BROWSER".into(), inert_browser.into());
        if windows {
            env.insert(INERT_BROWSER_ENV.into(), "1".into());
        }
        env.insert("NO_COLOR".into(), "1".into());
        if kind == ProviderCliKind::Antigravity {
            env.insert("SSH_CONNECTION".into(), "127.0.0.1 0 127.0.0.1 0".into());
        }
    }
    CliLoginLaunch { args, env }
}

/// Set in a remote sign-in's environment on Windows, where `BROWSER` is this executable: `main.rs` then exits 0 for
/// the URL it is handed instead of starting a core.
pub const INERT_BROWSER_ENV: &str = "MOMO_NO_LOGIN_BROWSER";

/// The no-op a remote sign-in's `BROWSER` names (Windows has no `true`; a path with spaces is fine, as CLIs run it
/// without a shell).
fn inert_login_browser() -> Result<String, String> {
    #[cfg(windows)]
    {
        std::env::current_exe()
            .map(|exe| exe.to_string_lossy().into_owned())
            .map_err(|err| err.to_string())
    }
    #[cfg(not(windows))]
    {
        Ok("/usr/bin/true".into())
    }
}

/// Whether this process was started as the inert `BROWSER` of a remote sign-in: the variable is set and the one
/// argument is the URL (some CLIs wrap it in quotes on Windows).
pub fn is_inert_browser_call(
    marker: Option<&std::ffi::OsStr>,
    args: &[std::ffi::OsString],
) -> bool {
    if marker.is_none() || args.len() != 1 {
        return false;
    }
    let arg = args[0].to_string_lossy();
    let url = arg.trim().trim_matches('"');
    url.starts_with("https://") || url.starts_with("http://")
}

pub fn read_agy_token(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 65536 {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
    let token = json.get("token").unwrap_or(&json);
    non_empty_str_field(token, "access_token").then_some(text)
}

/// Result of probing a CLI account's authentication status, distinguishing confirmed sign-out
/// from transient CLI/network/timeout/Keychain errors so verification never causes false
/// `NeedsAuth` downgrades.
enum CliIdentityProbe {
    SignedIn(AccountIdentity),
    SignedOut,
    Transient(String),
}

/// Fast proof only for a newly created profile after the login CLI exited
/// successfully. Existing profiles may still contain a previous user's grant.
async fn fresh_claude_identity(dir: &Path) -> Option<AccountIdentity> {
    use crate::usage::active::claude_oauth;
    if !claude_files_safe(dir) {
        return None;
    }
    let claude_oauth::StoredRaw::Found(raw) = claude_oauth::load_stored(Some(dir)).await else {
        return None;
    };
    let credentials = &raw.credentials;
    if credentials
        .access_expires_ms
        .is_some_and(|expires| expires <= now_unix_ms())
    {
        return None;
    }
    Some(AccountIdentity {
        plan_tier: credentials
            .plan
            .as_ref()
            .and_then(crate::usage::normalize::account_tier),
        ..Default::default()
    })
}

fn claude_files_safe(dir: &Path) -> bool {
    [".credentials.json", ".claude.json", "config.json"]
        .iter()
        .all(|name| !fs::symlink_metadata(dir.join(name)).is_ok_and(|m| !m.is_file()))
}

async fn cli_profile_identity(
    kind: ProviderCliKind,
    binary: &Path,
    dir: &Path,
    windows: bool,
) -> Option<AccountIdentity> {
    match cli_profile_identity_probe(kind, binary, dir, windows).await {
        CliIdentityProbe::SignedIn(identity) => Some(identity),
        CliIdentityProbe::SignedOut | CliIdentityProbe::Transient(_) => None,
    }
}

async fn cli_profile_identity_probe(
    kind: ProviderCliKind,
    binary: &Path,
    dir: &Path,
    windows: bool,
) -> CliIdentityProbe {
    if kind == ProviderCliKind::Codex {
        return match codex_auth(&dir.join("auth.json")) {
            Some(auth) => CliIdentityProbe::SignedIn(super::identity::codex(&auth)),
            None => CliIdentityProbe::SignedOut,
        };
    }
    let (args, mut env) = match kind {
        ProviderCliKind::ClaudeCode => (
            vec!["auth", "status", "--json"],
            BTreeMap::from([(
                "CLAUDE_CONFIG_DIR".into(),
                dir.to_string_lossy().into_owned(),
            )]),
        ),
        ProviderCliKind::Antigravity => match agy_env(dir) {
            Ok(env) => (vec!["acp"], env),
            Err(error) => return CliIdentityProbe::Transient(error),
        },
        _ => return CliIdentityProbe::SignedOut,
    };
    crate::agent::backends::detect::with_host_tool_env(&mut env).await;
    let mut spec = CliCommandSpec::new(
        binary.into(),
        args.into_iter().map(String::from).collect(),
        windows,
    );
    if kind == ProviderCliKind::Antigravity {
        crate::agent::backends::antigravity::pin_acp_profile(&mut spec, &env);
    }
    let mut cmd = build_tokio_command(&spec, Some(dir), &env, &["CLAUDECODE"]);
    cmd.kill_on_drop(true);
    cmd.stderr(std::process::Stdio::null());
    if kind == ProviderCliKind::ClaudeCode {
        if !claude_files_safe(dir) {
            return CliIdentityProbe::SignedOut;
        }
        // CLAUDE_CONFIG_DIR selects the account. macOS Keychain discovery needs the login's HOME.
        let file = dir.join(".credentials.json");
        if file.exists() && !claude_file_current(&file) {
            match crate::usage::active::claude_oauth::has_usable_credentials(dir).await {
                Some(false) => return CliIdentityProbe::SignedOut,
                None => {
                    return CliIdentityProbe::Transient(
                        "Could not read Claude credentials from Keychain.".to_owned(),
                    );
                }
                Some(true) => {}
            }
        }
        let user_data = crate::accounts::shared_registry().user_data().to_path_buf();
        if crate::usage::active::claude_oauth::preflight_for_cli(Some(dir), &user_data)
            .await
            .is_err()
        {
            return CliIdentityProbe::SignedOut;
        }
        let out = match tokio::time::timeout(Duration::from_secs(12), cmd.output()).await {
            Ok(Ok(out)) => out,
            Ok(Err(_)) => {
                return CliIdentityProbe::Transient(
                    "Could not run Claude authentication check.".to_owned(),
                );
            }
            Err(_) => {
                return CliIdentityProbe::Transient(
                    "Claude authentication check timed out.".to_owned(),
                );
            }
        };
        let Ok(status) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
            // Unparseable output on a non-zero exit: check stored credentials before assuming signed out.
            return if crate::usage::active::claude_oauth::has_usable_credentials(dir).await
                == Some(false)
            {
                CliIdentityProbe::SignedOut
            } else {
                CliIdentityProbe::Transient(
                    "Claude authentication check returned an unreadable response.".to_owned(),
                )
            };
        };
        if out.status.success() && status["loggedIn"] == true {
            return CliIdentityProbe::SignedIn(super::identity::claude(&status));
        }
        if status.get("loggedIn") == Some(&serde_json::Value::Bool(false)) {
            return CliIdentityProbe::SignedOut;
        }
        return if crate::usage::active::claude_oauth::has_usable_credentials(dir).await
            == Some(false)
        {
            CliIdentityProbe::SignedOut
        } else {
            CliIdentityProbe::Transient(
                "Claude authentication check failed transiently.".to_owned(),
            )
        };
    }
    // ACP initialization alone succeeds while signed out. session/list requires a login and never starts a turn.
    let Ok((mut child, mut tree)) = spawn_managed_child(&mut cmd, "agy auth check") else {
        return CliIdentityProbe::Transient("Could not start agy authentication check.".to_owned());
    };
    enum AgyProbe {
        Ready,
        SignedOut,
        Transient(String),
    }
    let outcome = match tokio::time::timeout(Duration::from_secs(15), async {
        let Some(mut input) = child.stdin.take() else {
            return AgyProbe::Transient("agy auth check stdin unavailable.".to_owned());
        };
        let Some(stdout) = child.stdout.take() else {
            return AgyProbe::Transient("agy auth check stdout unavailable.".to_owned());
        };
        let mut lines = BufReader::new(stdout).lines();
        for (id, method, params) in [
            (
                1,
                "initialize",
                serde_json::json!({"protocolVersion":1,"clientCapabilities":{}}),
            ),
            (2, "session/list", serde_json::json!({"cwd":dir})),
        ] {
            let request =
                serde_json::json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
            if input
                .write_all(format!("{request}\n").as_bytes())
                .await
                .is_err()
            {
                return AgyProbe::Transient("agy auth check pipe closed.".to_owned());
            }
            loop {
                let Ok(Some(line)) = lines.next_line().await else {
                    return AgyProbe::SignedOut;
                };
                let Ok(reply) = serde_json::from_str::<serde_json::Value>(&line) else {
                    return AgyProbe::Transient("agy auth check returned invalid JSON.".to_owned());
                };
                if reply["id"] != id {
                    continue;
                }
                if !reply["result"].is_object()
                    || (id == 2 && !reply["result"]["sessions"].is_array())
                {
                    let err_text = reply["error"].to_string().to_ascii_lowercase();
                    let transient = [
                        "unavailable",
                        "deadline_exceeded",
                        "timeout",
                        "timed out",
                        "resource_exhausted",
                        "429",
                        "502",
                        "503",
                        "504",
                        "connection reset",
                        "connection refused",
                    ]
                    .iter()
                    .any(|needle| err_text.contains(needle));
                    return if transient {
                        AgyProbe::Transient(
                            "agy authentication check failed transiently.".to_owned(),
                        )
                    } else {
                        AgyProbe::SignedOut
                    };
                }
                break;
            }
        }
        AgyProbe::Ready
    })
    .await
    {
        Ok(probe) => probe,
        Err(_) => AgyProbe::Transient("agy authentication check timed out.".to_owned()),
    };
    tree.terminate_and_wait(&mut child).await;
    match outcome {
        AgyProbe::Ready => {
            let identity = if [".gemini", ".gemini/antigravity-cli"]
                .iter()
                .any(|name| !fs::symlink_metadata(dir.join(name)).is_ok_and(|m| m.is_dir()))
            {
                AccountIdentity::default()
            } else {
                read_agy_token(&dir.join(".gemini").join(AGY_TOKEN))
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .as_ref()
                    .map(super::identity::antigravity)
                    .unwrap_or_default()
            };
            CliIdentityProbe::SignedIn(identity)
        }
        AgyProbe::SignedOut => CliIdentityProbe::SignedOut,
        AgyProbe::Transient(msg) => CliIdentityProbe::Transient(msg),
    }
}

/// Checks whether a Codex `auth.json` file contains an actual non-empty API key or OAuth token
/// (rejecting empty `{}` or tokenless JSON objects).
fn codex_auth(path: &Path) -> Option<serde_json::Value> {
    if !fs::symlink_metadata(path)
        .ok()
        .is_some_and(|m| m.is_file() && m.len() <= 65536)
    {
        return None;
    }
    let val: serde_json::Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    let has_token = |object: &serde_json::Value| {
        [
            "access_token",
            "refresh_token",
            "id_token",
            "accessToken",
            "refreshToken",
        ]
        .iter()
        .any(|key| non_empty_str_field(object, key))
    };
    let authenticated = val.get("tokens").is_some_and(has_token)
        || has_token(&val)
        || ["OPENAI_API_KEY", "api_key", "apiKey"]
            .iter()
            .any(|key| non_empty_str_field(&val, key));
    authenticated.then_some(val)
}

/// Promotes completed `.reauth-login` artifacts into the committed isolated account dir
/// and removes the staging dir. Uses `symlink_metadata` (lstat) on every entry so a symlink
/// dropped inside `.reauth-login` can NEVER exfiltrate host files or overwrite symlinked targets.
pub(super) fn promote_reauth_staging(
    staging_dir: &Path,
    account_dir: &Path,
) -> std::io::Result<()> {
    let stage_meta = fs::symlink_metadata(staging_dir)?;
    if stage_meta.file_type().is_symlink() || !stage_meta.file_type().is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "refusing to promote symlinked reauth staging directory",
        ));
    }
    let acct_meta = fs::symlink_metadata(account_dir)?;
    if acct_meta.file_type().is_symlink() || !acct_meta.file_type().is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "refusing to promote into symlinked account directory",
        ));
    }
    let mut files_to_copy = Vec::new();
    for entry in fs::read_dir(staging_dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "refusing to promote symlink from reauth staging",
            ));
        }
        if meta.file_type().is_file()
            && let Some(name) = path.file_name()
        {
            let dst = account_dir.join(name);
            if let Ok(dst_meta) = fs::symlink_metadata(&dst)
                && dst_meta.file_type().is_symlink()
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "refusing to overwrite symlinked file in account directory",
                ));
            }
            files_to_copy.push((path, dst));
        }
    }
    for (src, dst) in files_to_copy {
        copy_file_0600(&src, &dst)?;
    }
    let _ = fs::remove_dir_all(staging_dir);
    Ok(())
}

fn encrypt_antigravity_dir_credentials(
    dir: &Path,
    secret_ref: &str,
    vault: &SecretVault,
) -> Result<(), String> {
    let file = dir.join(".gemini").join(AGY_TOKEN);
    let result = read_agy_token(&file)
        .ok_or_else(|| "Antigravity login did not produce a credential.".to_owned())
        .and_then(|text| vault.store(secret_ref, &text));
    fs::remove_file(file).map_err(|e| e.to_string())?;
    result
}

/// Forwards the sign-in link a CLI prints (and, for a remote Codex sign-in, its device code).
pub(super) async fn scan_stream_for_url<R: tokio::io::AsyncRead + Unpin>(
    reader: R,
    tx: tokio::sync::mpsc::Sender<String>,
    kind: ProviderCliKind,
    remote: bool,
    code: Arc<StdMutex<Option<String>>>,
) {
    let mut after_marker = false;
    let mut buf_reader = BufReader::new(reader);
    let mut line = String::new();
    while let Ok(read) = buf_reader.read_line(&mut line).await {
        if read == 0 {
            break;
        }
        if remote && kind == ProviderCliKind::Codex {
            if after_marker && let Some(value) = codex_device_code(&line) {
                *code.relock() = Some(value.to_owned());
                after_marker = false;
            } else if line.to_ascii_lowercase().contains("one-time code") {
                after_marker = true;
            }
        }
        if let Some(link) = extract_https_url(&line)
            && ((kind != ProviderCliKind::Antigravity && !remote)
                || allowed_login_link(&link, kind))
        {
            let _ = tx.send(link).await;
            if !(remote && kind == ProviderCliKind::Codex) {
                let _ = tokio::io::copy(&mut buf_reader, &mut tokio::io::sink()).await;
                break;
            }
        }
        line.clear();
    }
}

// A full line following Codex's prompt, optionally wrapped in terminal color.
pub(super) fn codex_device_code(line: &str) -> Option<&str> {
    let text = line.trim();
    let text = text
        .strip_prefix("\x1b[")
        .and_then(|s| s.split_once('m'))
        .map_or(text, |(_, code)| code);
    let text = text.split('\x1b').next()?;
    let (left, right) = text.split_once('-')?;
    [left, right]
        .iter()
        .all(|part| {
            (4..=8).contains(&part.len())
                && part
                    .bytes()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        })
        .then_some(text)
}

/// Whether a remote sign-in may hand `raw` to its initiator. Origins compare with their port, so a link on another
/// port of a known host never passes.
pub(super) fn allowed_login_link(raw: &str, kind: ProviderCliKind) -> bool {
    let Ok(url) = url::Url::parse(raw) else {
        return false;
    };
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let origin = url.origin().ascii_serialization();
    match kind {
        ProviderCliKind::Codex => {
            origin == "https://auth.openai.com" && url.path() == "/codex/device"
        }
        ProviderCliKind::Antigravity => {
            origin == "https://accounts.google.com"
                && matches!(url.path(), "/o/oauth2/auth" | "/o/oauth2/v2/auth")
        }
        ProviderCliKind::ClaudeCode => {
            // Subscription sign-in on claude.ai/claude.com; a Console sign-in (`forceLoginMethod: "console"`) on
            // the official Console origin only.
            (matches!(origin.as_str(), "https://claude.ai" | "https://claude.com")
                && matches!(url.path(), "/oauth/authorize" | "/cai/oauth/authorize")
                || origin == "https://platform.claude.com" && url.path() == "/oauth/authorize")
                && !url
                    .query_pairs()
                    .any(|(k, v)| k == "redirect_uri" && !v.starts_with("https://"))
        }
        ProviderCliKind::GenericPty => false,
    }
}

fn extract_https_url(line: &str) -> Option<String> {
    let start = line.find("https://")?;
    let rest = &line[start..];
    let end = rest
        .find(|c: char| {
            c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | ')' | ']' | '>' | ',')
        })
        .unwrap_or(rest.len());
    let candidate = &rest[..end];
    if candidate.len() > "https://".len() {
        Some(candidate.to_owned())
    } else {
        None
    }
}

fn validate_model_ref(
    role: &str,
    model_ref: &AccountModelRef,
    accounts: &[StoredAccount],
) -> Result<(), String> {
    if model_ref.account_id.trim().is_empty() {
        return Err(format!("orchestration `{role}` has an empty accountId"));
    }
    if model_ref.model_id.trim().is_empty() {
        return Err(format!("orchestration `{role}` has an empty modelId"));
    }
    if !accounts.iter().any(|a| a.id == model_ref.account_id) {
        return Err(format!(
            "orchestration `{role}` references unknown accountId `{}`",
            model_ref.account_id
        ));
    }
    Ok(())
}

fn validate_orchestration_refs(
    config: &OrchestrationConfig,
    accounts: &[StoredAccount],
) -> Result<(), String> {
    for (role, _) in OrchestrationConfig::settings_roles() {
        for model in config.role_models(role) {
            validate_model_ref(role, model, accounts)?;
        }
    }
    if config
        .role_alternates
        .keys()
        .any(|role| !OrchestrationConfig::settings_roles().any(|(key, _)| key == role))
    {
        return Err("unknown orchestration role".to_owned());
    }
    if config.fallback.role_chains.contains_key("curator") {
        return Err("The curator falls back to local rules and has no fallback chain.".into());
    }
    for r in &config.fallback.default_chain {
        validate_model_ref("fallback.defaultChain", r, accounts)?;
    }
    for (role, chain) in &config.fallback.role_chains {
        for r in chain {
            validate_model_ref(&format!("fallback.roleChains.{role}"), r, accounts)?;
        }
    }
    Ok(())
}

/// Keeps a role's speed only while its model offers it on its account (`agent::speed`): a role saved as Fast on a
/// model without Fast is saved Standard, never left to fail at its first turn.
pub fn clamp_model_ref_speed(model_ref: &mut AccountModelRef, accounts: &[StoredAccount]) {
    if model_ref.speed.is_standard() {
        return;
    }
    let support = accounts
        .iter()
        .find(|acct| acct.id == model_ref.account_id)
        .map_or(crate::agent::speed::SpeedSupport::NONE, |acct| {
            let descriptor = acct
                .cached_models
                .iter()
                .find(|model| model.answers_to(&model_ref.model_id));
            crate::agent::speed::speed_support(
                acct.backend,
                descriptor.map_or(model_ref.model_id.as_str(), |d| d.id.as_str()),
                model_ref
                    .sub_provider
                    .as_deref()
                    .or_else(|| descriptor.and_then(|d| d.sub_provider.as_deref())),
                descriptor.and_then(|d| d.service_tiers.as_deref()),
            )
        });
    model_ref.speed = support.clamp(model_ref.speed);
}

/// Keeps a role's effort only while its model offers it (`reasoning_efforts`; a model id saved before its catalog
/// collapsed effort rows reads as its family, `models::effort_variant_of`). A model the catalog does not list yet keeps
/// it: the lane drops a level its model lacks when it opens.
fn clamp_model_ref_effort(model_ref: &mut AccountModelRef, accounts: &[StoredAccount]) {
    let Some(effort) = model_ref.effort.as_deref() else {
        return;
    };
    let Some(account) = accounts.iter().find(|a| a.id == model_ref.account_id) else {
        return;
    };
    let models = &account.cached_models;
    let sub = model_ref.sub_provider.as_deref();
    let model = models
        .iter()
        .find(|m| {
            m.answers_to(&model_ref.model_id) && (sub.is_none() || m.sub_provider.as_deref() == sub)
        })
        .or_else(|| {
            super::models::effort_variant_on(models, &model_ref.model_id, sub)
                .map(|(family, _)| family)
        });

    // Auto is also the implicit default on adjustable models. A missing or
    // changed catalog row must never veto a save of an unrelated role.
    let offered = match (effort, model) {
        ("auto", row) => row.is_some_and(|m| super::models::supports_auto(&m.reasoning_efforts)),
        (_, None) => true,
        (_, Some(m)) => {
            m.reasoning_efforts.iter().any(|level| level == effort)
                || (effort == "off"
                    && !m.reasoning_efforts.is_empty()
                    && account.backend == BackendId::Omp)
        }
    };
    if !offered {
        model_ref.effort = None;
    }
}

/// Resolve against the current host catalog without rewriting the document or advancing its revision.
fn orchestration_snapshot(state: &RegistryState) -> OrchestrationConfig {
    resolved_config(
        state.orchestration_doc.config.clone(),
        &state.accounts_doc.accounts,
    )
}

fn resolved_config(
    mut config: OrchestrationConfig,
    accounts: &[StoredAccount],
) -> OrchestrationConfig {
    // Older clients could save arbitrary chain names. Never offer or run one for curation.
    config.fallback.role_chains.remove("curator");
    prune_missing_accounts(&mut config, accounts);
    resolve_legacy_models(&mut config, accounts);
    for model_ref in orchestration_refs_mut(&mut config) {
        clamp_model_ref_effort(model_ref, accounts);
    }
    config
}

fn clamp_orchestration_options(config: &mut OrchestrationConfig, accounts: &[StoredAccount]) {
    for model_ref in orchestration_refs_mut(config) {
        clamp_model_ref_speed(model_ref, accounts);
        clamp_model_ref_effort(model_ref, accounts);
    }
}

fn orchestration_refs_mut(
    config: &mut OrchestrationConfig,
) -> impl Iterator<Item = &mut AccountModelRef> {
    [
        &mut config.default_coordinator,
        &mut config.worker,
        &mut config.review,
        &mut config.fast_helper,
        &mut config.design,
        &mut config.image,
        &mut config.curator,
    ]
    .into_iter()
    .flatten()
    .chain(config.role_alternates.values_mut().flatten())
    .chain(&mut config.fallback.default_chain)
    .chain(config.fallback.role_chains.values_mut().flatten())
}

/// Resolve old selectors on the same account. A read while the catalog is empty must not
/// overwrite the saved reference: the next snapshot can resolve it after discovery.
fn resolve_legacy_models(config: &mut OrchestrationConfig, accounts: &[StoredAccount]) {
    for r in orchestration_refs_mut(config).filter(|r| placeholder(&r.model_id)) {
        let Some(account) = accounts.iter().find(|a| a.id == r.account_id) else {
            continue;
        };
        let rows = &account.cached_models;
        let alias = super::models::is_default_alias(&r.model_id)
            .then(|| super::models::claude_default(account.backend, rows))
            .flatten();
        if let Some(row) = alias
            .or_else(|| {
                rows.iter()
                    .find(|m| r.sub_provider.is_some() && m.sub_provider == r.sub_provider)
            })
            .or_else(|| rows.first())
        {
            r.model_id.clone_from(&row.id);
            r.sub_provider.clone_from(&row.sub_provider);
        }
    }
    clear_model_refs(config, |r| placeholder(&r.model_id));
}

fn prune_missing_accounts(
    config: &mut OrchestrationConfig,
    accounts: &[StoredAccount],
) -> Vec<String> {
    clear_model_refs(config, |r| !accounts.iter().any(|a| a.id == r.account_id))
}

fn clear_model_refs(
    config: &mut OrchestrationConfig,
    remove: impl Fn(&AccountModelRef) -> bool,
) -> Vec<String> {
    let mut cleared = Vec::new();
    for (role, primary) in [
        ("defaultCoordinator", &mut config.default_coordinator),
        ("worker", &mut config.worker),
        ("review", &mut config.review),
        ("fastHelper", &mut config.fast_helper),
        ("design", &mut config.design),
        ("image", &mut config.image),
        ("curator", &mut config.curator),
    ] {
        let alternates = config.role_alternates.get_mut(role);
        let primary_removed = primary.as_ref().is_some_and(&remove);
        if primary_removed {
            *primary = None;
        }
        let mut changed = primary_removed;
        if let Some(pool) = alternates {
            let previous = pool.len();
            pool.retain(|r| !remove(r));
            changed |= previous != pool.len();
            if changed && primary.is_none() && !pool.is_empty() {
                *primary = Some(pool.remove(0));
            }
            if changed && pool.is_empty() {
                config.role_alternates.remove(role);
            }
        }
        if changed {
            cleared.push(role.to_owned());
        }
    }
    let before_default = config.fallback.default_chain.len();
    config.fallback.default_chain.retain(|r| !remove(r));
    if config.fallback.default_chain.len() != before_default {
        cleared.push("fallback.defaultChain".to_owned());
    }
    for (role, chain) in &mut config.fallback.role_chains {
        let before = chain.len();
        chain.retain(|r| !remove(r));
        if chain.len() != before {
            cleared.push(format!("fallback.roleChains.{role}"));
        }
    }
    cleared
}
