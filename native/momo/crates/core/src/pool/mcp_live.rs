//! An MCP change one session made reaches every live session on this computer (was `src/main/mcp-live.ts`). Each tab
//! is its own omp with its own MCPManager, and a credential or config file another omp wrote is read only at start:
//! before this, a server added, turned on or signed in from one tab stayed unusable in every other open tab until it
//! was restarted (the user's report, 21 Oct 2026: Higgsfield signed in, `No such tool: xd://mcp__…` in the session
//! that asked).
//!
//! Main's local MCP handlers (`local/extensions.ts`, `local/agent-host.ts`) call `pool.mcpChanged` once a change
//! succeeded. The core makes it an extension apply plan (`ExtensionApplyPlan.mcp`): main's pool applies it to its tabs
//! (`apply_extension_update`: a ready tab gets the bridge's `mcp_sync` at once, a tab in a turn when its turn ends),
//! and the `hostExtensionPlan` item hands the same plan to the tabs this computer hosts for paired devices. A paired
//! host's tab runs its handlers on the host, so the host's sessions follow there.

use serde_json::{Value, json};

use super::state::{Ctx, R};

/// The apply plan of `change` (`{names, all?}`), or none when it names nothing.
pub(super) fn plan_of(change: &Value) -> Option<Value> {
    let all = change["all"].as_bool().unwrap_or(false);
    let names: Vec<Value> = change["names"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|name| name.is_string())
        .cloned()
        .collect();
    if !all && names.is_empty() {
        return None;
    }
    let mut mcp = json!({"names": names});
    if all {
        mcp["all"] = json!(true);
    }
    let mut plan = crate::ext::plan::empty();
    plan["mcp"] = mcp;
    Some(plan)
}

impl Ctx {
    /// One session's MCP change: the tabs this computer hosts for paired devices, then the pool's own.
    pub(super) async fn mcp_changed(&self, change: &Value) -> R<()> {
        let Some(plan) = plan_of(change) else {
            return Ok(());
        };
        self.push(&json!({"k": "hostExtensionPlan", "plan": plan}));
        self.apply_extension_update(&plan).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_names_its_servers_or_all_of_them_and_one_naming_nothing_is_none() {
        assert_eq!(
            plan_of(&json!({"names": ["higgsfield"]})),
            Some(
                json!({"reload": false, "restart": false, "reconnect": [], "mcp": {"names": ["higgsfield"]}})
            )
        );
        assert_eq!(
            plan_of(&json!({"names": [], "all": true})),
            Some(
                json!({"reload": false, "restart": false, "reconnect": [], "mcp": {"names": [], "all": true}})
            )
        );
        assert_eq!(plan_of(&json!({"names": []})), None);
        assert_eq!(plan_of(&json!({})), None);
        assert_eq!(plan_of(&json!({"names": [], "all": false})), None);
    }
}
