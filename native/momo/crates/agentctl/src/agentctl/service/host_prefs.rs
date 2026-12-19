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
    let hidden = crate::sessions::ipc::peer::hidden_paths(file)?;
    let profile = std::path::Path::new(file).parent();
    for tab in &mut state.tabs {
        if tab.device.is_some() || hidden.is_empty() {
            continue;
        }
        if let Some(path) = tab.session_path.as_deref() {
            tab.hidden |= hidden.iter().any(|key| key == path)
                || super::super::work::effective_native_handle(tab, path).is_some_and(|handle| {
                    profile.is_none_or(|dir| {
                        crate::sessions::agent_journal_hidden(dir, &hidden, &handle)
                    })
                });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_provider_tab_hidden_by_its_journal_reference_is_private() {
        let profile = tempfile::tempdir().unwrap();
        let file = profile.path().join("prefs.json");
        let backend =
            serde_json::from_value(json!({"kind":"provider_cli","provider":"codex"})).unwrap();
        let handle = crate::agent::ResumeHandle::new(backend, "thread-829");
        let journal = crate::sessions::journal_ref(backend, &handle.journal_id().unwrap());
        crate::prefs::set(
            file.to_str().unwrap(),
            "sidebar.agentHidden",
            json!([journal]),
        )
        .unwrap();
        let state: HostState = serde_json::from_value(json!({"prefsFile":file,"tabs":[
            {"tabId":"v","status":"ready","backend":backend,"sessionPath":"thread-829"},
            {"tabId":"other","status":"ready","backend":backend,"sessionPath":"another-thread"}
        ]}))
        .unwrap();
        assert!(state.tabs[0].hidden);
        assert!(!state.tabs[1].hidden);
    }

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
