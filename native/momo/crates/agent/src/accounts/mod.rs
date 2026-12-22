//! Account-First 1:N Multi-Account registry, encrypted secret vault, per-account CLI isolation,
//! passive host probing, and orchestration configuration.

mod cleanup;
pub mod identity;
pub mod ipc;
mod live;
pub mod models;
pub mod omp_policy;
pub mod rotation;
pub mod secrets;
pub mod store;
#[cfg(test)]
mod tests;
pub mod types;

use crate::relock::RelockRw;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, RwLock, Weak};

use crate::agent::types::BackendId;

pub use ipc::register;
pub use models::curated_models_for;
pub use secrets::SecretVault;
pub use store::{
    AccountRegistry, cli_isolation_env_var, is_path_isolation_env_key, normalize_base_url,
    resolve_isolated_dir, resolve_isolated_dir_verified, validate_account_custom_base_url,
    validate_isolated_env_entry, validate_safe_segment, verify_no_symlink_escape,
};
pub use types::{
    AccountIdRequest, AccountIdentity, AccountModelDescriptor, AccountModelRef,
    AccountMutationResponse, AccountRuntimeKind, AccountStatus, AccountStorageSpec,
    AccountStorageSummary, AccountsListResponse, AddApiRequest, AddCliCancelRequest,
    AddCliCancelResponse, AddCliStartRequest, AddCliStartResponse, AddOmpRequest, CliAddMode,
    CliLoginStatusRequest, CliLoginStatusResponse, FallbackConfig, FallbackTrigger,
    HostCliProbeItem, OmpAddMode, OrchestrationConfig, OrchestrationGetResponse,
    OrchestrationUpdateRequest, OrchestrationUpdateResponse, ProbeHostResponse, RegisteredAccount,
    RemoveAccountResponse, ResolvedAccountSession, RotationStrategy, SetTabSelectionRequest,
    SetTabSelectionResponse, StoredAccount, UpdateAccountRequest,
};

static REGISTRY: LazyLock<RwLock<Option<Arc<AccountRegistry>>>> =
    LazyLock::new(|| RwLock::new(None));
static BY_DIR: LazyLock<RwLock<HashMap<PathBuf, Weak<AccountRegistry>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));
static PROFILE_CONFIGURED: AtomicBool = AtomicBool::new(false);

/// Default `<userData>` directory when `ipc.start` has not yet configured one.
///
/// Under `#[cfg(test)]`, always resolves into an isolated per-process temp directory so unit
/// tests can never read or write the user's real Momo profile.
pub fn default_user_data_dir() -> PathBuf {
    #[cfg(any(test, feature = "test-support"))]
    {
        std::env::temp_dir().join(format!("momo-test-user-data-{}", std::process::id()))
    }
    #[cfg(not(any(test, feature = "test-support")))]
    {
        #[cfg(windows)]
        if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(appdata).join("momo");
        }
        #[cfg(target_os = "macos")]
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("momo");
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(xdg).join("momo");
        } else if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("momo");
        }
        std::env::temp_dir().join("momo-accounts")
    }
}

/// Returns the shared [`AccountRegistry`] for a specific `<userData>` directory, reusing any live
/// instance for the same path so pool, lane, and IPC callers stay coherent without leaking temp dirs.
pub fn registry_for_dir(user_data: &Path) -> Arc<AccountRegistry> {
    if let Some(existing) = BY_DIR.reread().get(user_data).and_then(Weak::upgrade) {
        return existing;
    }
    let mut map = BY_DIR.rewrite();
    map.retain(|_, weak| weak.strong_count() > 0);
    if let Some(existing) = map.get(user_data).and_then(Weak::upgrade) {
        return existing;
    }
    let reg = Arc::new(AccountRegistry::new(user_data));
    map.insert(user_data.to_path_buf(), Arc::downgrade(&reg));
    reg
}

/// An updater only touches the registry already open for its profile. Keep the
/// snapshot read off the updater's thread and let the usual jobs publish changes.
pub fn cli_updated(user_data: &Path, backend: BackendId) {
    let registry = BY_DIR.reread().get(user_data).and_then(Weak::upgrade);
    if let Some(registry) = registry {
        tokio::task::spawn_blocking(move || registry.refresh_updated_cli(backend));
    }
}

/// Configures the shared process-wide [`AccountRegistry`] rooted at `<userData>`.
pub fn configure_profile_dir(user_data: &Path) {
    let reg = registry_for_dir(user_data);
    let mut guard = REGISTRY.rewrite();
    *guard = Some(reg);
    PROFILE_CONFIGURED.store(true, Ordering::Release);
}

/// Replaces the shared [`AccountRegistry`] (used by tests requiring an isolated temp profile).
/// Does not flip `PROFILE_CONFIGURED` so unrelated parallel tests in the same binary are unaffected.
#[cfg(any(test, feature = "test-support"))]
pub fn set_shared_registry_for_test(registry: Option<Arc<AccountRegistry>>) {
    let mut guard = REGISTRY.rewrite();
    *guard = registry;
}

/// Returns `true` once a profile `<userData>` directory has been explicitly configured
/// via `ipc.start` and should enforce the zero-account OMP auto-spawn guard by default.
///
/// Under `#[cfg(test)]`, unrelated unit tests (such as `draft_pictures::tests`) call `ipc.start`
/// with a temporary `userData` inside the shared test binary while legacy `pool::tests` and
/// `sidecar::tests` run concurrently; tests that exercise the account guard opt in per-instance
/// via `accountsDir` (`accounts_override`) without racing on process-global state.
pub fn is_profile_configured() -> bool {
    #[cfg(any(test, feature = "test-support"))]
    {
        false
    }
    #[cfg(not(any(test, feature = "test-support")))]
    {
        PROFILE_CONFIGURED.load(Ordering::Acquire)
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn raw_profile_configured_flag() -> bool {
    PROFILE_CONFIGURED.load(Ordering::Acquire)
}

/// Returns the shared process-wide [`AccountRegistry`].
pub fn shared_registry() -> Arc<AccountRegistry> {
    if let Some(existing) = REGISTRY.reread().as_ref() {
        return Arc::clone(existing);
    }
    let mut guard = REGISTRY.rewrite();
    Arc::clone(guard.get_or_insert_with(|| Arc::new(AccountRegistry::new(default_user_data_dir()))))
}

/// Returns `true` when an enabled account is registered in the active profile for `backend`.
pub fn has_enabled_account_for(backend: BackendId) -> bool {
    shared_registry().has_enabled_account_for(backend)
}

/// Returns `true` when at least one enabled account is registered for any backend.
pub fn has_any_enabled_account() -> bool {
    shared_registry().has_any_enabled_account()
}

/// Resolves the decrypted API key for a registered, enabled Direct API account.
pub fn resolve_api_key(account_id: &str) -> Option<String> {
    shared_registry().resolve_api_key(account_id)
}

/// Resolves the decrypted API key for `account_id`, enforcing enabled state, exact backend match,
/// and exact `custom_base_url` match.
pub fn resolve_api_key_for(
    account_id: &str,
    expected_backend: BackendId,
    requested_base_url: Option<&str>,
) -> Result<Option<String>, String> {
    shared_registry().resolve_api_key_for(account_id, expected_backend, requested_base_url)
}

/// Resolves decrypted Antigravity credentials from the encrypted vault for `account_id`.
pub fn resolve_antigravity_secret(account_id: &str) -> Result<Option<String>, String> {
    shared_registry().resolve_antigravity_secret(account_id)
}

/// Resolves isolated environment variables and custom base URL for a registered, enabled account.
pub fn resolve_session_isolation(account_id: &str) -> Result<ResolvedAccountSession, String> {
    shared_registry().resolve_session(account_id)
}

/// Looks up a registered account by ID in the shared registry.
pub fn get_registered_account(account_id: &str) -> Option<RegisteredAccount> {
    shared_registry().get_account(account_id)
}
