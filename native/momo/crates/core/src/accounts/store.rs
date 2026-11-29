//! Core account registry, per-account isolation, CLI login/import management,
//! and orchestration configuration store.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::oneshot;

use crate::agent::backends::detect::{
    CliCommandSpec, DiscoveryEnv, build_tokio_command, detect_cli_in, probe_host_environment_in,
    spawn_managed_child,
};
use crate::agent::backends::direct_api::validate_direct_api_url;
use crate::agent::journal::now_unix_ms;
use crate::agent::service::redact_secrets;
use crate::agent::types::{BackendId, DirectApiProvider, ProviderCliKind};
use crate::disk::tree::write_atomic_if;

use super::models::curated_models_for;
use super::secrets::SecretVault;
use super::types::{
    AccountIdentity, AccountModelRef, AccountMutationResponse, AccountRuntimeKind, AccountStatus,
    AccountStorageSpec, AccountsListResponse, AddApiRequest, AddCliCancelResponse,
    AddCliStartRequest, AddCliStartResponse, AddOmpRequest, CliAddMode, OmpAddMode,
    OrchestrationConfig, OrchestrationGetResponse, OrchestrationUpdateResponse, ProbeHostResponse,
    RegisteredAccount, RemoveAccountResponse, ResolvedAccountSession, StoredAccount,
    UpdateAccountRequest,
};

const ACCOUNTS_FILE_NAME: &str = "accounts.json";
const ORCHESTRATION_FILE_NAME: &str = "orchestration.json";
const ACCOUNTS_SCHEMA_VERSION: u32 = 1;
const ORCHESTRATION_SCHEMA_VERSION: u32 = 1;
const REAUTH_STAGING_DIR: &str = ".reauth-login";
const MAX_LABEL_LEN: usize = 120;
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
}

impl Default for OrchestrationDocument {
    fn default() -> Self {
        Self {
            version: ORCHESTRATION_SCHEMA_VERSION,
            revision: 0,
            config: OrchestrationConfig::default(),
        }
    }
}

struct PendingCliLogin {
    account_id: String,
    staging_dir: Option<PathBuf>,
    account_dir: PathBuf,
    cancel_tx: Option<oneshot::Sender<()>>,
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
            | "ANTIGRAVITY_HOME"
            | "OMP_AGENT_DIR"
            | "HOME"
            | "XDG_CONFIG_HOME"
            | "XDG_DATA_HOME"
            | "GOOGLE_APPLICATION_CREDENTIALS"
    )
}

/// Validates a single isolated environment variable entry fail-closed.
pub fn validate_isolated_env_entry(key: &str, value: &str) -> Result<(), String> {
    if key.is_empty()
        || key
            .bytes()
            .any(|b| matches!(b, b'=' | b'\0' | b'\r' | b'\n'))
    {
        return Err(format!("invalid isolated env var key `{key}`"));
    }
    if value.trim().is_empty() || value.bytes().any(|b| matches!(b, b'\0' | b'\r' | b'\n')) {
        return Err(format!(
            "invalid isolated env var value for `{key}` (empty or contains control characters)"
        ));
    }
    if is_path_isolation_env_key(key) {
        let path = Path::new(value);
        if !path.is_absolute() {
            return Err(format!("isolated env var `{key}` must be an absolute path"));
        }
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(format!(
                "isolated env var `{key}` must not contain parent-dir traversal (`..`)"
            ));
        }
    }
    Ok(())
}

/// Returns the canonical isolation environment variable name for a CLI backend.
pub const fn cli_isolation_env_var(cli: ProviderCliKind) -> Option<&'static str> {
    match cli {
        ProviderCliKind::ClaudeCode => Some("CLAUDE_CONFIG_DIR"),
        ProviderCliKind::Codex => Some("CODEX_HOME"),
        ProviderCliKind::Antigravity => Some("ANTIGRAVITY_HOME"),
        ProviderCliKind::GenericPty => None,
    }
}

/// Thread-safe multi-account registry and orchestration config manager rooted at `<userData>`.
pub struct AccountRegistry {
    user_data: PathBuf,
    vault: SecretVault,
    state: StdMutex<RegistryState>,
    pending_logins: Arc<StdMutex<HashMap<String, PendingCliLogin>>>,
    discovery_env_override: Option<DiscoveryEnv>,
    host_home_override: Option<PathBuf>,
}

struct RegistryState {
    accounts_doc: AccountsDocument,
    orchestration_doc: OrchestrationDocument,
    accounts_loaded: bool,
    orchestration_loaded: bool,
}

impl AccountRegistry {
    pub fn new(user_data: impl Into<PathBuf>) -> Self {
        let user_data = user_data.into();
        let vault = SecretVault::in_user_data(&user_data);
        Self {
            user_data,
            vault,
            state: StdMutex::new(RegistryState {
                accounts_doc: AccountsDocument::default(),
                orchestration_doc: OrchestrationDocument::default(),
                accounts_loaded: false,
                orchestration_loaded: false,
            }),
            pending_logins: Arc::new(StdMutex::new(HashMap::new())),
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

    /// Read-only load of stored accounts from `<userData>/accounts.json` without creating files
    /// or auto-registering anything. Returns an empty list on a fresh install or corrupt file
    /// (never mutating disk).
    pub fn load_accounts_readonly(user_data: &Path) -> Vec<RegisteredAccount> {
        read_accounts_doc(&user_data.join(ACCOUNTS_FILE_NAME))
            .map(|doc| doc.accounts.iter().map(StoredAccount::to_wire).collect())
            .unwrap_or_default()
    }

    /// Read-only load of `<userData>/orchestration.json`. Returns defaults when absent or corrupt
    /// (never mutating disk).
    pub fn load_orchestration_readonly(user_data: &Path) -> OrchestrationConfig {
        read_orchestration_doc(&user_data.join(ORCHESTRATION_FILE_NAME))
            .map(|doc| doc.config)
            .unwrap_or_default()
    }

    fn ensure_accounts_loaded(&self, guard: &mut RegistryState) -> Result<(), String> {
        if guard.accounts_loaded {
            return Ok(());
        }
        guard.accounts_doc = read_accounts_doc(&self.accounts_file())?;
        guard.accounts_loaded = true;
        Ok(())
    }

    fn ensure_orchestration_loaded(&self, guard: &mut RegistryState) -> Result<(), String> {
        if guard.orchestration_loaded {
            return Ok(());
        }
        guard.orchestration_doc = read_orchestration_doc(&self.orchestration_file())?;
        guard.orchestration_loaded = true;
        Ok(())
    }

    fn verify_accounts_store_readable(&self) -> Result<(), String> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.ensure_accounts_loaded(&mut guard)
    }

    fn persist_accounts(&self, doc: &AccountsDocument) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(doc)
            .map_err(|err| format!("failed to serialize accounts.json: {err}"))?;
        write_atomic_if(&self.accounts_file(), &bytes, Some(0o600), 0o700, &|| true)
            .map_err(|fault| format!("failed to persist accounts.json: {}", fault.message))?;
        Ok(())
    }

    fn persist_orchestration(&self, doc: &OrchestrationDocument) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(doc)
            .map_err(|err| format!("failed to serialize orchestration.json: {err}"))?;
        write_atomic_if(
            &self.orchestration_file(),
            &bytes,
            Some(0o600),
            0o700,
            &|| true,
        )
        .map_err(|fault| format!("failed to persist orchestration.json: {}", fault.message))?;
        Ok(())
    }

    fn effective_discovery_env(&self) -> DiscoveryEnv {
        self.discovery_env_override
            .clone()
            .unwrap_or_else(DiscoveryEnv::from_host)
    }

    fn effective_host_home(&self) -> Option<PathBuf> {
        self.host_home_override
            .clone()
            .or_else(detect_host_home_dir)
    }

    /// Lists all registered accounts. NEVER auto-populates on a fresh install and fails closed
    /// on corrupt `accounts.json` (never silently treating it as empty).
    pub fn list(&self) -> Result<AccountsListResponse, String> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.ensure_accounts_loaded(&mut guard)?;
        Ok(AccountsListResponse {
            accounts: guard
                .accounts_doc
                .accounts
                .iter()
                .map(StoredAccount::to_wire)
                .collect(),
            revision: guard.accounts_doc.revision,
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
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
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
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.ensure_accounts_loaded(&mut guard).is_err() {
            return false;
        }
        guard.accounts_doc.accounts.iter().any(|acct| acct.enabled)
    }

    /// Looks up a single registered account by ID (wire representation).
    pub fn get_account(&self, id: &str) -> Option<RegisteredAccount> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.ensure_accounts_loaded(&mut guard).ok()?;
        guard
            .accounts_doc
            .accounts
            .iter()
            .find(|acct| acct.id == id)
            .map(StoredAccount::to_wire)
    }

    /// Resolves decrypted API key for a registered enabled Direct API account (never reads ambient env).
    pub fn resolve_api_key(&self, account_id: &str) -> Option<String> {
        let secret_ref = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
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

    /// Resolves isolation environment and custom base URL for launching a session on `account_id`.
    ///
    /// Fails closed if the store is corrupt, the account is unknown/disabled, or its isolation dir is invalid.
    pub fn resolve_session(&self, account_id: &str) -> Result<ResolvedAccountSession, String> {
        let stored = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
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
                    let dir = resolve_isolated_dir(&self.user_data, rel)?;
                    let dir_str = dir.to_string_lossy().into_owned();
                    validate_isolated_env_entry(env_var, &dir_str)?;
                    isolated_env.insert(env_var.clone(), dir_str);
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
                    let dir = resolve_isolated_dir(&self.user_data, rel)?;
                    let dir_str = dir.to_string_lossy().into_owned();
                    validate_isolated_env_entry("OMP_AGENT_DIR", &dir_str)?;
                    isolated_env.insert("OMP_AGENT_DIR".to_owned(), dir_str);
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

    /// Starts onboarding a Provider CLI account (`fresh_login` or explicit `import_host`).
    pub async fn add_cli_start(self: &Arc<Self>, req: AddCliStartRequest) -> AddCliStartResponse {
        if let Err(err) = self.verify_accounts_store_readable() {
            return AddCliStartResponse {
                login_id: None,
                account: None,
                auth_url: None,
                status: "error".to_owned(),
                error: Some(redact_secrets(&err)),
            };
        }
        let BackendId::ProviderCli(cli_kind) = req.backend else {
            return AddCliStartResponse {
                login_id: None,
                account: None,
                auth_url: None,
                status: "error".to_owned(),
                error: Some(
                    "backend must be a Provider CLI (claude_code, codex, or antigravity)"
                        .to_owned(),
                ),
            };
        };
        let Some(env_var) = cli_isolation_env_var(cli_kind) else {
            return AddCliStartResponse {
                login_id: None,
                account: None,
                auth_url: None,
                status: "error".to_owned(),
                error: Some(format!("unsupported CLI backend `{}`", req.backend)),
            };
        };
        let label = match sanitize_label(&req.label) {
            Ok(label) => label,
            Err(err) => {
                return AddCliStartResponse {
                    login_id: None,
                    account: None,
                    auth_url: None,
                    status: "error".to_owned(),
                    error: Some(err),
                };
            }
        };

        let account_id = match generate_id("acc") {
            Ok(id) => id,
            Err(err) => {
                return AddCliStartResponse {
                    login_id: None,
                    account: None,
                    auth_url: None,
                    status: "error".to_owned(),
                    error: Some(err),
                };
            }
        };
        let provider_dir = cli_kind.to_string();
        let relative_dir = format!("{provider_dir}/{account_id}");
        let isolated_dir = match resolve_isolated_dir(&self.user_data, &relative_dir) {
            Ok(dir) => dir,
            Err(err) => {
                return AddCliStartResponse {
                    login_id: None,
                    account: None,
                    auth_url: None,
                    status: "error".to_owned(),
                    error: Some(err),
                };
            }
        };
        if let Err(err) = create_owner_dir(&isolated_dir) {
            return AddCliStartResponse {
                login_id: None,
                account: None,
                auth_url: None,
                status: "error".to_owned(),
                error: Some(err),
            };
        }

        let env = self.effective_discovery_env();
        let cli_info = detect_cli_in(req.backend, &env);
        let now = now_unix_ms();

        let secret_ref = if cli_kind == ProviderCliKind::Antigravity {
            Some(account_id.clone())
        } else {
            None
        };

        match req.mode {
            CliAddMode::ImportHost => {
                // Explicit user-triggered import ONLY: copy existing host login artifacts into
                // this account's isolated managed directory (and encrypted vault for Antigravity).
                let host_home = self.effective_host_home();
                let imported = import_host_cli_credentials(
                    cli_kind,
                    host_home.as_deref(),
                    &isolated_dir,
                    secret_ref.as_deref(),
                    &self.vault,
                );
                let status = if !cli_info.is_available() {
                    AccountStatus::BinaryMissing
                } else if imported {
                    AccountStatus::Ready
                } else {
                    AccountStatus::NeedsAuth
                };

                let stored = StoredAccount {
                    id: account_id,
                    kind: AccountRuntimeKind::ProviderCli,
                    backend: req.backend,
                    label,
                    enabled: true,
                    identity: AccountIdentity::default(),
                    storage_spec: AccountStorageSpec::ManagedCliHome {
                        relative_dir: Some(relative_dir),
                        isolated: true,
                        env_var: env_var.to_owned(),
                        secret_ref,
                    },
                    custom_base_url: None,
                    cached_models: curated_models_for(req.backend),
                    status: status.clone(),
                    created_at_ms: now,
                    updated_at_ms: now,
                    last_verified_at_ms: (status == AccountStatus::Ready).then_some(now),
                };

                if let Err(err) = self.insert_account(stored.clone()) {
                    let _ = fs::remove_dir_all(&isolated_dir);
                    return AddCliStartResponse {
                        login_id: None,
                        account: None,
                        auth_url: None,
                        status: "error".to_owned(),
                        error: Some(redact_secrets(&err)),
                    };
                }

                let status_str = match status {
                    AccountStatus::Ready => "completed",
                    AccountStatus::BinaryMissing => "binary_missing",
                    _ => "needs_auth",
                };
                AddCliStartResponse {
                    login_id: None,
                    account: Some(stored.to_wire()),
                    auth_url: None,
                    status: status_str.to_owned(),
                    error: None,
                }
            }
            CliAddMode::FreshLogin => {
                // For Codex, stage fresh login in `.reauth-login` so cancellation never corrupts
                // committed credentials in `isolated_dir`.
                let staging_dir = if cli_kind == ProviderCliKind::Codex {
                    let stage = isolated_dir.join(REAUTH_STAGING_DIR);
                    if let Err(err) = create_owner_dir(&stage) {
                        let _ = fs::remove_dir_all(&isolated_dir);
                        return AddCliStartResponse {
                            login_id: None,
                            account: None,
                            auth_url: None,
                            status: "error".to_owned(),
                            error: Some(err),
                        };
                    }
                    Some(stage)
                } else {
                    None
                };

                let login_id = match generate_id("login") {
                    Ok(id) => id,
                    Err(err) => {
                        let _ = fs::remove_dir_all(&isolated_dir);
                        return AddCliStartResponse {
                            login_id: None,
                            account: None,
                            auth_url: None,
                            status: "error".to_owned(),
                            error: Some(err),
                        };
                    }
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
                    cached_models: curated_models_for(req.backend),
                    status: initial_status.clone(),
                    created_at_ms: now,
                    updated_at_ms: now,
                    last_verified_at_ms: None,
                };

                if let Err(err) = self.insert_account(stored.clone()) {
                    let _ = fs::remove_dir_all(&isolated_dir);
                    return AddCliStartResponse {
                        login_id: None,
                        account: None,
                        auth_url: None,
                        status: "error".to_owned(),
                        error: Some(redact_secrets(&err)),
                    };
                }

                let Some(binary_path) = cli_info.binary_path else {
                    if let Some(stage) = &staging_dir {
                        let _ = fs::remove_dir_all(stage);
                    }
                    return AddCliStartResponse {
                        login_id: None,
                        account: Some(stored.to_wire()),
                        auth_url: None,
                        status: "binary_missing".to_owned(),
                        error: Some(format!("{} CLI binary is not installed", req.backend)),
                    };
                };

                // Build isolated login command and spawn managed child process.
                let login_home = staging_dir.as_deref().unwrap_or(&isolated_dir);
                let login_home_str = login_home.to_string_lossy().into_owned();
                if let Err(err) = validate_isolated_env_entry(env_var, &login_home_str) {
                    let _ = self.remove(&account_id);
                    return AddCliStartResponse {
                        login_id: None,
                        account: None,
                        auth_url: None,
                        status: "error".to_owned(),
                        error: Some(err),
                    };
                }
                let mut child_env = BTreeMap::new();
                child_env.insert(env_var.to_owned(), login_home_str);

                let login_args: Vec<String> = match cli_kind {
                    ProviderCliKind::ClaudeCode => vec!["setup-token".to_owned()],
                    ProviderCliKind::Codex => vec!["login".to_owned()],
                    ProviderCliKind::Antigravity => vec!["login".to_owned()],
                    ProviderCliKind::GenericPty => Vec::new(),
                };
                let cmd_spec = CliCommandSpec::new(binary_path, login_args, env.is_windows);
                let mut cmd = build_tokio_command(&cmd_spec, None, &child_env, &["CLAUDECODE"]);

                let spawned = spawn_managed_child(&mut cmd, cli_kind.to_string().as_str());
                let (mut child, mut tree) = match spawned {
                    Ok(pair) => pair,
                    Err(err) => {
                        if let Some(stage) = &staging_dir {
                            let _ = fs::remove_dir_all(stage);
                        }
                        return AddCliStartResponse {
                            login_id: None,
                            account: Some(stored.to_wire()),
                            auth_url: None,
                            status: "error".to_owned(),
                            error: Some(redact_secrets(&err.to_string())),
                        };
                    }
                };

                let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();
                let (url_tx, url_rx) = oneshot::channel::<Option<String>>();

                {
                    let mut pending = self
                        .pending_logins
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    pending.insert(
                        login_id.clone(),
                        PendingCliLogin {
                            account_id: account_id.clone(),
                            staging_dir: staging_dir.clone(),
                            account_dir: isolated_dir.clone(),
                            cancel_tx: Some(cancel_tx),
                        },
                    );
                }

                let stdout = child.stdout.take();
                let stderr = child.stderr.take();
                let registry = Arc::clone(self);
                let bg_login_id = login_id.clone();
                let bg_account_id = account_id.clone();
                let bg_staging = staging_dir.clone();
                let bg_dir = isolated_dir.clone();
                let bg_secret_ref = secret_ref.clone();

                tokio::spawn(async move {
                    let (found_tx, mut found_rx) = tokio::sync::mpsc::channel::<String>(4);
                    if let Some(out) = stdout {
                        let ftx = found_tx.clone();
                        tokio::spawn(async move {
                            scan_stream_for_url(out, ftx).await;
                        });
                    }
                    if let Some(err) = stderr {
                        let ftx = found_tx.clone();
                        tokio::spawn(async move {
                            scan_stream_for_url(err, ftx).await;
                        });
                    }
                    drop(found_tx);

                    let mut url_sender = Some(url_tx);
                    let mut cancelled = false;
                    let mut succeeded = false;

                    loop {
                        tokio::select! {
                            maybe_url = found_rx.recv(), if url_sender.is_some() => {
                                if let Some(tx) = url_sender.take() {
                                    let _ = tx.send(maybe_url);
                                }
                            }
                            _ = &mut cancel_rx => {
                                cancelled = true;
                                tree.terminate_and_wait(&mut child).await;
                                break;
                            }
                            status = child.wait() => {
                                tree.mark_reaped();
                                succeeded = status.ok().is_some_and(|s| s.success());
                                break;
                            }
                        }
                    }

                    if let Some(tx) = url_sender.take() {
                        let _ = tx.send(None);
                    }

                    if cancelled {
                        if let Some(stage) = &bg_staging {
                            let _ = fs::remove_dir_all(stage);
                        }
                    } else if succeeded {
                        if let Some(stage) = &bg_staging {
                            let _ = promote_reauth_staging(stage, &bg_dir);
                        }
                        if cli_kind == ProviderCliKind::Antigravity
                            && let Some(sref) = &bg_secret_ref
                        {
                            let _ =
                                encrypt_antigravity_dir_credentials(&bg_dir, sref, &registry.vault);
                        }
                        registry.mark_account_status(&bg_account_id, AccountStatus::Ready);
                    } else {
                        if let Some(stage) = &bg_staging {
                            let _ = fs::remove_dir_all(stage);
                        }
                        registry.mark_account_status(&bg_account_id, AccountStatus::NeedsAuth);
                    }

                    registry
                        .pending_logins
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .remove(&bg_login_id);
                });

                let auth_url =
                    tokio::time::timeout(Duration::from_millis(INITIAL_AUTH_URL_WAIT_MS), url_rx)
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .flatten();

                let current = self
                    .get_account(&account_id)
                    .unwrap_or_else(|| stored.to_wire());
                let status_label = if current.status == AccountStatus::Ready {
                    "completed"
                } else {
                    "pending"
                };

                AddCliStartResponse {
                    login_id: Some(login_id),
                    account: Some(current),
                    auth_url,
                    status: status_label.to_owned(),
                    error: None,
                }
            }
        }
    }

    /// Cancels an in-flight CLI login without corrupting committed account state.
    pub fn add_cli_cancel(&self, login_id: &str) -> AddCliCancelResponse {
        let pending = {
            let mut map = self
                .pending_logins
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.remove(login_id)
        };
        let Some(mut entry) = pending else {
            return AddCliCancelResponse { ok: false };
        };
        if let Some(tx) = entry.cancel_tx.take() {
            let _ = tx.send(());
        }
        // Remove `.reauth-login` staging dir immediately without disturbing committed account files.
        if let Some(stage) = &entry.staging_dir {
            let _ = fs::remove_dir_all(stage);
        }
        // If this account was freshly created and never completed auth, clean up its unverified record.
        let should_cleanup = self
            .get_account(&entry.account_id)
            .is_some_and(|a| a.last_verified_at_ms.is_none() && a.status != AccountStatus::Ready);
        if should_cleanup {
            let _ = self.remove(&entry.account_id);
            let _ = fs::remove_dir_all(&entry.account_dir);
        }
        AddCliCancelResponse { ok: true }
    }

    /// Registers a Direct API account, storing its `apiKey` ONLY in the encrypted `0600` vault.
    pub fn add_api(&self, req: AddApiRequest) -> AccountMutationResponse {
        if let Err(err) = self.verify_accounts_store_readable() {
            return AccountMutationResponse {
                ok: false,
                account: None,
                error: Some(redact_secrets(&err)),
            };
        }
        let BackendId::DirectApi(provider) = req.backend else {
            return AccountMutationResponse {
                ok: false,
                account: None,
                error: Some("backend must be a Direct API provider".to_owned()),
            };
        };
        let label = match sanitize_label(&req.label) {
            Ok(label) => label,
            Err(err) => {
                return AccountMutationResponse {
                    ok: false,
                    account: None,
                    error: Some(err),
                };
            }
        };
        let clean_key = req.api_key.trim();
        if clean_key.is_empty() && provider != DirectApiProvider::OpenAiCompatible {
            return AccountMutationResponse {
                ok: false,
                account: None,
                error: Some("apiKey is required for this provider".to_owned()),
            };
        }

        let custom_base_url = req
            .custom_base_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(str::to_owned);
        if let Some(url) = &custom_base_url
            && let Err(err) = validate_direct_api_url(url, !clean_key.is_empty())
        {
            return AccountMutationResponse {
                ok: false,
                account: None,
                error: Some(redact_secrets(&err.to_string())),
            };
        }

        let account_id = match generate_id("acc") {
            Ok(id) => id,
            Err(err) => {
                return AccountMutationResponse {
                    ok: false,
                    account: None,
                    error: Some(err),
                };
            }
        };

        if !clean_key.is_empty()
            && let Err(err) = self.vault.store(&account_id, clean_key)
        {
            return AccountMutationResponse {
                ok: false,
                account: None,
                error: Some(redact_secrets(&err)),
            };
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
            cached_models: curated_models_for(req.backend),
            status: AccountStatus::Ready,
            created_at_ms: now,
            updated_at_ms: now,
            last_verified_at_ms: Some(now),
        };

        if let Err(err) = self.insert_account(stored.clone()) {
            let _ = self.vault.remove(&stored.id);
            return AccountMutationResponse {
                ok: false,
                account: None,
                error: Some(redact_secrets(&err)),
            };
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
            return AccountMutationResponse {
                ok: false,
                account: None,
                error: Some(redact_secrets(&err)),
            };
        }
        let label = match sanitize_label(&req.label) {
            Ok(label) => label,
            Err(err) => {
                return AccountMutationResponse {
                    ok: false,
                    account: None,
                    error: Some(err),
                };
            }
        };
        let account_id = match generate_id("acc") {
            Ok(id) => id,
            Err(err) => {
                return AccountMutationResponse {
                    ok: false,
                    account: None,
                    error: Some(err),
                };
            }
        };

        let (storage_spec, created_dir) = match req.mode {
            OmpAddMode::Isolated => {
                let relative_dir = format!("omp/{account_id}");
                let dir = match resolve_isolated_dir(&self.user_data, &relative_dir) {
                    Ok(dir) => dir,
                    Err(err) => {
                        return AccountMutationResponse {
                            ok: false,
                            account: None,
                            error: Some(err),
                        };
                    }
                };
                if let Err(err) = create_owner_dir(&dir) {
                    return AccountMutationResponse {
                        ok: false,
                        account: None,
                        error: Some(err),
                    };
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
            return AccountMutationResponse {
                ok: false,
                account: None,
                error: Some(redact_secrets(&err)),
            };
        }

        AccountMutationResponse {
            ok: true,
            account: Some(stored.to_wire()),
            error: None,
        }
    }

    /// Updates mutable metadata (`label`, `enabled`, `customBaseUrl`) on a registered account.
    pub fn update(&self, req: UpdateAccountRequest) -> AccountMutationResponse {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Err(err) = self.ensure_accounts_loaded(&mut guard) {
            return AccountMutationResponse {
                ok: false,
                account: None,
                error: Some(redact_secrets(&err)),
            };
        }

        let Some(pos) = guard
            .accounts_doc
            .accounts
            .iter()
            .position(|a| a.id == req.id)
        else {
            return AccountMutationResponse {
                ok: false,
                account: None,
                error: Some(format!("account `{}` not found", req.id)),
            };
        };

        let mut updated = guard.accounts_doc.accounts[pos].clone();
        if let Some(raw_label) = req.label {
            match sanitize_label(&raw_label) {
                Ok(label) => updated.label = label,
                Err(err) => {
                    return AccountMutationResponse {
                        ok: false,
                        account: None,
                        error: Some(err),
                    };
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
                if let Err(err) = validate_direct_api_url(url, has_secret) {
                    return AccountMutationResponse {
                        ok: false,
                        account: None,
                        error: Some(redact_secrets(&err.to_string())),
                    };
                }
            }
            updated.custom_base_url = clean_url;
        }
        updated.updated_at_ms = now_unix_ms();

        let mut next_doc = guard.accounts_doc.clone();
        next_doc.accounts[pos] = updated.clone();
        next_doc.revision = next_doc.revision.saturating_add(1);
        if let Err(err) = self.persist_accounts(&next_doc) {
            return AccountMutationResponse {
                ok: false,
                account: None,
                error: Some(redact_secrets(&err)),
            };
        }
        guard.accounts_doc = next_doc;

        AccountMutationResponse {
            ok: true,
            account: Some(updated.to_wire()),
            error: None,
        }
    }

    /// Re-verifies a registered account's binary, isolation dir, and encrypted credentials.
    pub fn verify(&self, id: &str) -> AccountMutationResponse {
        let env = self.effective_discovery_env();
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Err(err) = self.ensure_accounts_loaded(&mut guard) {
            return AccountMutationResponse {
                ok: false,
                account: None,
                error: Some(redact_secrets(&err)),
            };
        }

        let Some(pos) = guard.accounts_doc.accounts.iter().position(|a| a.id == id) else {
            return AccountMutationResponse {
                ok: false,
                account: None,
                error: Some(format!("account `{id}` not found")),
            };
        };

        let mut acct = guard.accounts_doc.accounts[pos].clone();
        let now = now_unix_ms();
        let new_status = match acct.backend {
            BackendId::DirectApi(provider) => {
                let has_key = acct
                    .storage_spec
                    .secret_ref()
                    .is_some_and(|sref| self.vault.has_secret(sref));
                if let Some(url) = &acct.custom_base_url {
                    if let Err(err) = validate_direct_api_url(url, has_key) {
                        AccountStatus::Error {
                            message: redact_secrets(&err.to_string()),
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
                if !detect_cli_in(acct.backend, &env).is_available() {
                    AccountStatus::BinaryMissing
                } else {
                    let dir_ok = acct
                        .storage_spec
                        .relative_dir()
                        .and_then(|rel| resolve_isolated_dir(&self.user_data, rel).ok())
                        .is_some_and(|dir| {
                            has_cli_auth_artifacts(cli_kind, &dir)
                                || acct
                                    .storage_spec
                                    .secret_ref()
                                    .is_some_and(|sref| self.vault.has_secret(sref))
                        });
                    if dir_ok {
                        AccountStatus::Ready
                    } else {
                        AccountStatus::NeedsAuth
                    }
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

        acct.status = new_status.clone();
        acct.updated_at_ms = now;
        acct.last_verified_at_ms = Some(now);

        let mut next_doc = guard.accounts_doc.clone();
        next_doc.accounts[pos] = acct.clone();
        next_doc.revision = next_doc.revision.saturating_add(1);
        if let Err(err) = self.persist_accounts(&next_doc) {
            return AccountMutationResponse {
                ok: false,
                account: None,
                error: Some(redact_secrets(&err)),
            };
        }
        guard.accounts_doc = next_doc;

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
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Err(err) = self.ensure_accounts_loaded(&mut guard) {
            return RemoveAccountResponse {
                ok: false,
                cleared_roles: Vec::new(),
                error: Some(redact_secrets(&err)),
            };
        }
        if let Err(err) = self.ensure_orchestration_loaded(&mut guard) {
            return RemoveAccountResponse {
                ok: false,
                cleared_roles: Vec::new(),
                error: Some(redact_secrets(&err)),
            };
        }

        let Some(pos) = guard.accounts_doc.accounts.iter().position(|a| a.id == id) else {
            return RemoveAccountResponse {
                ok: false,
                cleared_roles: Vec::new(),
                error: Some(format!("account `{id}` not found")),
            };
        };

        let removed = guard.accounts_doc.accounts[pos].clone();

        // Remove isolated profile dir (strictly contained under `<userData>/accounts/`).
        if let Some(rel) = removed.storage_spec.relative_dir()
            && let Ok(dir) = resolve_isolated_dir(&self.user_data, rel)
            && dir.exists()
        {
            let _ = fs::remove_dir_all(&dir);
        }

        // Remove encrypted secret from vault.
        if let Some(sref) = removed.storage_spec.secret_ref() {
            let _ = self.vault.remove(sref);
        }

        let mut next_accounts = guard.accounts_doc.clone();
        next_accounts.accounts.remove(pos);
        next_accounts.revision = next_accounts.revision.saturating_add(1);
        if let Err(err) = self.persist_accounts(&next_accounts) {
            return RemoveAccountResponse {
                ok: false,
                cleared_roles: Vec::new(),
                error: Some(redact_secrets(&err)),
            };
        }
        guard.accounts_doc = next_accounts;

        // Clean up any dangling references in OrchestrationConfig.
        let mut next_orch = guard.orchestration_doc.clone();
        let cleared_roles = clear_dangling_account_refs(&mut next_orch.config, id);
        if !cleared_roles.is_empty() {
            next_orch.revision = next_orch.revision.saturating_add(1);
            if let Err(err) = self.persist_orchestration(&next_orch) {
                return RemoveAccountResponse {
                    ok: false,
                    cleared_roles,
                    error: Some(redact_secrets(&err)),
                };
            }
            guard.orchestration_doc = next_orch;
        }

        RemoveAccountResponse {
            ok: true,
            cleared_roles,
            error: None,
        }
    }

    /// Reads the persisted [`OrchestrationConfig`] and its monotonic revision.
    /// Fails closed on corrupt `orchestration.json` (never silently treating it as empty).
    pub fn orchestration_get(&self) -> Result<OrchestrationGetResponse, String> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.ensure_orchestration_loaded(&mut guard)?;
        Ok(OrchestrationGetResponse {
            config: guard.orchestration_doc.config.clone(),
            revision: guard.orchestration_doc.revision,
        })
    }

    /// Validates all referenced `accountId`s against `AccountRegistry` and atomically persists
    /// `<userData>/orchestration.json` with `0600` permissions.
    pub fn orchestration_update(&self, config: OrchestrationConfig) -> OrchestrationUpdateResponse {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Err(err) = self.ensure_accounts_loaded(&mut guard) {
            return OrchestrationUpdateResponse {
                ok: false,
                config: None,
                revision: guard.orchestration_doc.revision,
                error: Some(redact_secrets(&err)),
            };
        }
        if let Err(err) = self.ensure_orchestration_loaded(&mut guard) {
            return OrchestrationUpdateResponse {
                ok: false,
                config: None,
                revision: guard.orchestration_doc.revision,
                error: Some(redact_secrets(&err)),
            };
        }

        if let Err(err) = validate_orchestration_refs(&config, &guard.accounts_doc.accounts) {
            return OrchestrationUpdateResponse {
                ok: false,
                config: None,
                revision: guard.orchestration_doc.revision,
                error: Some(err),
            };
        }

        let mut next_doc = guard.orchestration_doc.clone();
        next_doc.config = config.clone();
        next_doc.revision = next_doc.revision.saturating_add(1);
        if let Err(err) = self.persist_orchestration(&next_doc) {
            return OrchestrationUpdateResponse {
                ok: false,
                config: None,
                revision: guard.orchestration_doc.revision,
                error: Some(redact_secrets(&err)),
            };
        }
        guard.orchestration_doc = next_doc;

        OrchestrationUpdateResponse {
            ok: true,
            config: Some(config),
            revision: guard.orchestration_doc.revision,
            error: None,
        }
    }

    fn insert_account(&self, account: StoredAccount) -> Result<(), String> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.ensure_accounts_loaded(&mut guard)?;
        let mut next_doc = guard.accounts_doc.clone();
        next_doc.accounts.push(account);
        next_doc.revision = next_doc.revision.saturating_add(1);
        self.persist_accounts(&next_doc)?;
        guard.accounts_doc = next_doc;
        Ok(())
    }

    fn mark_account_status(&self, account_id: &str, status: AccountStatus) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.ensure_accounts_loaded(&mut guard).is_err() {
            return;
        }
        let Some(pos) = guard
            .accounts_doc
            .accounts
            .iter()
            .position(|a| a.id == account_id)
        else {
            return;
        };
        let now = now_unix_ms();
        let mut next_doc = guard.accounts_doc.clone();
        next_doc.accounts[pos].status = status.clone();
        next_doc.accounts[pos].updated_at_ms = now;
        if status == AccountStatus::Ready {
            next_doc.accounts[pos].last_verified_at_ms = Some(now);
        }
        next_doc.revision = next_doc.revision.saturating_add(1);
        if self.persist_accounts(&next_doc).is_ok() {
            guard.accounts_doc = next_doc;
        }
    }
}

fn read_accounts_doc(path: &Path) -> Result<AccountsDocument, String> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|err| format!("corrupt accounts.json (refusing to overwrite): {err}")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(AccountsDocument::default()),
        Err(err) => Err(format!(
            "failed to read accounts.json (refusing to overwrite): {err}"
        )),
    }
}

fn read_orchestration_doc(path: &Path) -> Result<OrchestrationDocument, String> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|err| format!("corrupt orchestration.json (refusing to overwrite): {err}")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok(OrchestrationDocument::default())
        }
        Err(err) => Err(format!(
            "failed to read orchestration.json (refusing to overwrite): {err}"
        )),
    }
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
    let bytes = fs::read(src)?;
    write_atomic_if(dst, &bytes, Some(0o600), 0o700, &|| true)
        .map_err(|fault| std::io::Error::other(fault.message))?;
    Ok(())
}

/// Copies host CLI login artifacts into the newly created isolated directory ONLY when the user
/// explicitly requested `CliAddMode::ImportHost`.
fn import_host_cli_credentials(
    cli: ProviderCliKind,
    host_home: Option<&Path>,
    isolated_dir: &Path,
    secret_ref: Option<&str>,
    vault: &SecretVault,
) -> bool {
    let Some(home) = host_home else {
        return false;
    };
    match cli {
        ProviderCliKind::ClaudeCode => {
            let mut copied = false;
            let host_claude = home.join(".claude");
            for name in [".credentials.json", "credentials.json", "settings.json"] {
                let src = host_claude.join(name);
                if src.is_file() && copy_file_0600(&src, &isolated_dir.join(name)).is_ok() {
                    copied = true;
                }
            }
            let legacy = home.join(".claude.json");
            if legacy.is_file()
                && copy_file_0600(&legacy, &isolated_dir.join(".claude.json")).is_ok()
            {
                copied = true;
            }
            copied
        }
        ProviderCliKind::Codex => {
            let mut copied = false;
            let host_codex = home.join(".codex");
            for name in ["auth.json", "config.toml"] {
                let src = host_codex.join(name);
                if src.is_file() && copy_file_0600(&src, &isolated_dir.join(name)).is_ok() {
                    copied = true;
                }
            }
            copied
        }
        ProviderCliKind::Antigravity => {
            let candidates = [
                home.join(".antigravity").join("auth.json"),
                home.join(".antigravity").join("credentials.json"),
                home.join(".config").join("agy").join("auth.json"),
                home.join(".config").join("agy").join("credentials.json"),
            ];
            for src in candidates {
                if src.is_file()
                    && let Ok(text) = fs::read_to_string(&src)
                    && !text.trim().is_empty()
                {
                    if let Some(sref) = secret_ref
                        && vault.store(sref, &text).is_ok()
                    {
                        return true;
                    }
                    if copy_file_0600(&src, &isolated_dir.join("auth.json")).is_ok() {
                        return true;
                    }
                }
            }
            false
        }
        ProviderCliKind::GenericPty => false,
    }
}

fn has_cli_auth_artifacts(cli: ProviderCliKind, dir: &Path) -> bool {
    match cli {
        ProviderCliKind::ClaudeCode => {
            dir.join(".credentials.json").is_file()
                || dir.join("credentials.json").is_file()
                || dir.join(".claude.json").is_file()
        }
        ProviderCliKind::Codex => dir.join("auth.json").is_file(),
        ProviderCliKind::Antigravity => {
            dir.join("auth.json").is_file() || dir.join("credentials.json").is_file()
        }
        ProviderCliKind::GenericPty => false,
    }
}

/// Promotes completed `.reauth-login` artifacts into the committed isolated account dir
/// and removes the staging dir.
fn promote_reauth_staging(staging_dir: &Path, account_dir: &Path) -> std::io::Result<()> {
    let entries = fs::read_dir(staging_dir)?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file()
            && let Some(name) = path.file_name()
        {
            copy_file_0600(&path, &account_dir.join(name))?;
        }
    }
    let _ = fs::remove_dir_all(staging_dir);
    Ok(())
}

fn encrypt_antigravity_dir_credentials(
    dir: &Path,
    secret_ref: &str,
    vault: &SecretVault,
) -> Result<(), String> {
    for name in ["auth.json", "credentials.json"] {
        let candidate = dir.join(name);
        if candidate.is_file()
            && let Ok(text) = fs::read_to_string(&candidate)
            && !text.trim().is_empty()
        {
            vault.store(secret_ref, &text)?;
            let _ = fs::remove_file(&candidate);
            return Ok(());
        }
    }
    Ok(())
}

async fn scan_stream_for_url<R: tokio::io::AsyncRead + Unpin>(
    reader: R,
    tx: tokio::sync::mpsc::Sender<String>,
) {
    let mut buf_reader = BufReader::new(reader);
    let mut line = String::new();
    while let Ok(read) = buf_reader.read_line(&mut line).await {
        if read == 0 {
            break;
        }
        if let Some(url) = extract_https_url(&line) {
            let _ = tx.send(url).await;
            break;
        }
        line.clear();
    }
}

fn extract_https_url(line: &str) -> Option<String> {
    let start = line.find("https://")?;
    let rest = &line[start..];
    let end = rest
        .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | '>' | ','))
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
    if let Some(r) = &config.default_coordinator {
        validate_model_ref("defaultCoordinator", r, accounts)?;
    }
    if let Some(r) = &config.worker {
        validate_model_ref("worker", r, accounts)?;
    }
    if let Some(r) = &config.review {
        validate_model_ref("review", r, accounts)?;
    }
    if let Some(r) = &config.fast_helper {
        validate_model_ref("fastHelper", r, accounts)?;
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

fn clear_dangling_account_refs(config: &mut OrchestrationConfig, account_id: &str) -> Vec<String> {
    let mut cleared = Vec::new();
    if config
        .default_coordinator
        .as_ref()
        .is_some_and(|r| r.account_id == account_id)
    {
        config.default_coordinator = None;
        cleared.push("defaultCoordinator".to_owned());
    }
    if config
        .worker
        .as_ref()
        .is_some_and(|r| r.account_id == account_id)
    {
        config.worker = None;
        cleared.push("worker".to_owned());
    }
    if config
        .review
        .as_ref()
        .is_some_and(|r| r.account_id == account_id)
    {
        config.review = None;
        cleared.push("review".to_owned());
    }
    if config
        .fast_helper
        .as_ref()
        .is_some_and(|r| r.account_id == account_id)
    {
        config.fast_helper = None;
        cleared.push("fastHelper".to_owned());
    }
    let before_default = config.fallback.default_chain.len();
    config
        .fallback
        .default_chain
        .retain(|r| r.account_id != account_id);
    if config.fallback.default_chain.len() != before_default {
        cleared.push("fallback.defaultChain".to_owned());
    }
    for (role, chain) in &mut config.fallback.role_chains {
        let before = chain.len();
        chain.retain(|r| r.account_id != account_id);
        if chain.len() != before {
            cleared.push(format!("fallback.roleChains.{role}"));
        }
    }
    cleared
}
