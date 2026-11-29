//! Account-First 1:N Multi-Account registry, encrypted secret vault, per-account CLI isolation,
//! passive host probing, and orchestration configuration.

pub mod ipc;
pub mod models;
pub mod secrets;
pub mod store;
#[cfg(test)]
mod tests;
pub mod types;

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, RwLock};

use crate::agent::types::BackendId;

pub use ipc::register;
pub use models::curated_models_for;
pub use secrets::SecretVault;
pub use store::{
    AccountRegistry, cli_isolation_env_var, is_path_isolation_env_key, resolve_isolated_dir,
    validate_isolated_env_entry, validate_safe_segment,
};
pub use types::{
    AccountIdRequest, AccountIdentity, AccountModelDescriptor, AccountModelRef,
    AccountMutationResponse, AccountRuntimeKind, AccountStatus, AccountStorageSpec,
    AccountStorageSummary, AccountsListResponse, AddApiRequest, AddCliCancelRequest,
    AddCliCancelResponse, AddCliStartRequest, AddCliStartResponse, AddOmpRequest, CliAddMode,
    FallbackConfig, FallbackTrigger, HostCliProbeItem, OmpAddMode, OrchestrationConfig,
    OrchestrationGetResponse, OrchestrationUpdateRequest, OrchestrationUpdateResponse,
    ProbeHostResponse, RegisteredAccount, RemoveAccountResponse, ResolvedAccountSession,
    SetTabSelectionRequest, SetTabSelectionResponse, StoredAccount, UpdateAccountRequest,
};

static REGISTRY: LazyLock<RwLock<Option<Arc<AccountRegistry>>>> =
    LazyLock::new(|| RwLock::new(None));

/// Default `<userData>` directory when `ipc.start` has not yet configured one.
pub fn default_user_data_dir() -> PathBuf {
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

/// Configures the shared process-wide [`AccountRegistry`] rooted at `<userData>`.
pub fn configure_profile_dir(user_data: &Path) {
    let reg = Arc::new(AccountRegistry::new(user_data));
    let mut guard = REGISTRY
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(reg);
}

/// Replaces the shared [`AccountRegistry`] (used by tests requiring an isolated temp profile).
#[cfg(test)]
pub fn set_shared_registry_for_test(registry: Option<Arc<AccountRegistry>>) {
    let mut guard = REGISTRY
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = registry;
}

/// Returns the shared process-wide [`AccountRegistry`].
pub fn shared_registry() -> Arc<AccountRegistry> {
    if let Some(existing) = REGISTRY
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
    {
        return Arc::clone(existing);
    }
    let mut guard = REGISTRY
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Arc::clone(guard.get_or_insert_with(|| Arc::new(AccountRegistry::new(default_user_data_dir()))))
}

/// Returns `true` when an enabled account is registered in the active profile for `backend`.
pub fn has_enabled_account_for(backend: BackendId) -> bool {
    shared_registry().has_enabled_account_for(backend)
}

/// Resolves the decrypted API key for a registered, enabled Direct API account.
pub fn resolve_api_key(account_id: &str) -> Option<String> {
    shared_registry().resolve_api_key(account_id)
}

/// Resolves isolated environment variables and custom base URL for a registered, enabled account.
pub fn resolve_session_isolation(account_id: &str) -> Result<ResolvedAccountSession, String> {
    shared_registry().resolve_session(account_id)
}

/// Looks up a registered account by ID in the shared registry.
pub fn get_registered_account(account_id: &str) -> Option<RegisteredAccount> {
    shared_registry().get_account(account_id)
}
