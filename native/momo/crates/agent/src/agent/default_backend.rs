//! The backend a new session runs when none is named: the one the enabled accounts allow (`tools::setup` in
//! `momo-core` and the agent-control service read the same).

use crate::fs::path::host_join;

/// Unified default execution backend resolver driven strictly by enabled entries in
/// [`crate::accounts::AccountRegistry`] (and optional [`crate::accounts::OrchestrationConfig`]).
///
/// Precedence:
/// 1. When 0 enabled accounts are registered, ALWAYS returns `None` (never auto-sets from host
///    PATH, `omp` presence, or ambient env vars).
/// 2. Orchestration `default_coordinator`'s account backend when it points to an enabled account.
/// 3. Explicit `defaultAgentBackend` user preference when an enabled account exists for it.
/// 4. First enabled registered account's backend.
pub fn resolve_default_backend_from_accounts(
    selected: Option<crate::agent::BackendId>,
    accounts: &[crate::accounts::RegisteredAccount],
    orchestration: Option<&crate::accounts::OrchestrationConfig>,
) -> Option<crate::agent::BackendId> {
    let enabled: Vec<&crate::accounts::RegisteredAccount> =
        accounts.iter().filter(|a| a.enabled).collect();
    if enabled.is_empty() {
        return None;
    }
    if let Some(coord) = orchestration.and_then(|o| o.default_coordinator.as_ref())
        && let Some(acct) = enabled.iter().find(|a| a.id == coord.account_id)
    {
        return Some(acct.backend);
    }
    if let Some(explicit) = selected
        && enabled.iter().any(|a| a.backend == explicit)
    {
        return Some(explicit);
    }
    enabled.first().map(|a| a.backend)
}

/// The `defaultAgentBackend` preference in `<userData>/prefs.json`.
pub fn selected_agent_backend(user_data: &str) -> Option<crate::agent::BackendId> {
    let prefs_file = host_join(&[user_data, "prefs.json"]);
    let value = crate::prefs::get(&prefs_file, "defaultAgentBackend").ok()??;
    serde_json::from_value(value).ok()
}
