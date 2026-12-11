//! Agent-control and app-action gates from the same profile store the Settings page changes.

use serde_json::Value;

use super::HostState;
use crate::server::Fault;

pub(super) fn apply(state: &mut HostState, file: &str) -> Result<(), Fault> {
    // Only a stored boolean false switches off a power (shared/agent-control.ts).
    let on = |key| crate::prefs::get(file, key).map(|v| v != Some(Value::Bool(false)));
    state.enabled = on("agentControl")?;
    state.app.full = on("agentControlFull")?;
    state.app.manage = on("agentControlManage")?;
    state.full_enabled = state.app.full;
    state.manage_enabled = state.full_enabled || state.app.manage;
    state.approve_enabled = state.full_enabled || on("agentControlApprove")?;
    let hidden = crate::prefs::get(file, "sidebar.agentHidden")?;
    let paths: std::collections::HashSet<&str> = hidden
        .as_ref()
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    for tab in &mut state.tabs {
        tab.hidden = tab.device.is_none()
            && tab
                .session_path
                .as_deref()
                .is_some_and(|p| paths.contains(p));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn profile_switches_are_read_on_every_snapshot() {
        let profile = tempfile::tempdir().unwrap();
        let file = profile.path().join("prefs.json");
        let file = file.to_str().unwrap();
        let read = || serde_json::from_value::<HostState>(json!({"prefsFile":file})).unwrap();
        let initial = read();
        assert!(
            initial.enabled
                && initial.full_enabled
                && initial.approve_enabled
                && initial.manage_enabled
        );
        for key in ["agentControl", "agentControlManage", "agentControlApprove"] {
            crate::prefs::set(file, key, json!(false)).unwrap();
        }
        let full = read();
        assert!(
            !full.enabled
                && full.app.full
                && !full.app.manage
                && full.manage_enabled
                && full.approve_enabled
        );
        crate::prefs::set(file, "agentControlFull", json!(false)).unwrap();
        let limited = read();
        assert!(!limited.full_enabled && !limited.manage_enabled && !limited.approve_enabled);
    }
}
