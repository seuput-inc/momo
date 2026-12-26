//! The GUI tools main runs for a tab's agent (`gui_terminal_read`, `gui_visualize`; `src/main/gui-tools.ts`). omp's
//! lane registers them with stock `set_host_tools`; a non-OMP tab gets them here: its MCP `tools/list` lists them
//! (`available_host_tools`), a direct API's tool loop offers them (`gui_host`), and each call runs through main
//! (`guiTool`, the code omp's `host_tool_call` runs) for the calling tab alone. Like omp's registration they do not
//! follow the control tools' switch. `momo_ui` rides with them (the service adds it to `guiTools` at `open`): an
//! inline card is the chat's own UI, not a control action, so it is offered on every backend with the switch off too,
//! and runs here through `run_a2ui` instead of main. A turn the core scoped (a bot's memory upkeep) runs one only when its scope allows it
//! (`permission_scope::tool_refusal`), as omp's bridge guard and a direct API's tool loop decide.

use crate::relock::Relock;
use serde_json::{Value, json};

use super::fail::{Fail, outcome_of};
use super::types::ToolOutcome;
use super::{AgentControl, CallId, INSTANCES, TAB_GONE, a2ui};
use crate::agent::tools::canonical_gui_tool;
use crate::agent::{BackendId, ToolSchema};

impl AgentControl {
    /// The GUI tools main gave the service (`agentControl.open`'s `guiTools`).
    pub fn gui_tools(&self) -> &[ToolSchema] {
        self.gui_tools.get().map_or(&[], Vec::as_slice)
    }

    fn is_gui_tool(&self, name: &str) -> bool {
        self.gui_tools().iter().any(|tool| tool.name == name)
    }

    /// Runs GUI tool `tool` with `args` for tab `tab`, which holds conversation `session` on this computer now.
    pub async fn gui_tool(&self, tab: &str, session: &str, tool: &str, args: Value) -> ToolOutcome {
        self.gui_tool_call(tab, session, tool, args, None).await
    }

    /// [`Self::gui_tool`] with the backend's own id of the call when it has one (a direct API's tool loop): `momo_ui`
    /// finds that call in the transcript to tell its earlier calls from itself.
    pub async fn gui_tool_call(
        &self,
        tab: &str,
        session: &str,
        tool: &str,
        args: Value,
        call_id: Option<&str>,
    ) -> ToolOutcome {
        let tool = canonical_gui_tool(tool);
        if !self.is_gui_tool(tool) {
            return ToolOutcome {
                text: format!("{tool} failed: no such tool"),
                is_error: true,
            };
        }
        let state = match self.host.fresh().await {
            Ok(state) => state,
            Err(error) => return outcome_of(tool, &error),
        };
        let Some(caller) = state.tabs.iter().find(|known| {
            known.tab_id == tab
                && known.device.is_none()
                && !known.viewing
                && known.status.is_up()
                && known.session_path.as_deref() == Some(session)
        }) else {
            return outcome_of(tool, &Fail::Tool(TAB_GONE.to_owned()));
        };
        if let Some(scoped) = self.turn_scope_of(caller)
            && let Some(reason) =
                crate::agent::permission_scope::tool_refusal(scoped.scope, tool, &args)
        {
            return ToolOutcome {
                text: format!("{tool} failed: {reason}"),
                is_error: true,
            };
        }
        let args = if args.is_object() { args } else { json!({}) };
        if tool == a2ui::A2UI_MCP_TOOL {
            let Some(tabs) = state.tabs(tab) else {
                return outcome_of(tool, &Fail::Tool(TAB_GONE.to_owned()));
            };
            let call = call_id.map(|id| CallId {
                id: id.to_owned(),
                resent: false,
                local_session: Some(session.to_owned()),
            });
            return self.run_a2ui(tab, &tabs, args, call).await;
        }
        match self
            .host
            .ask::<ToolOutcome>(
                "guiTool",
                json!({ "tabId": tab, "tool": tool, "args": args }),
            )
            .await
        {
            Ok(outcome) => outcome,
            Err(error) => outcome_of(tool, &error),
        }
    }
}

/// The GUI tools a session's MCP server lists, whatever the control tools' switch says.
pub fn available_gui_tools() -> Vec<ToolSchema> {
    INSTANCES
        .relock()
        .values()
        .find(|control| !control.gui_tools().is_empty())
        .map_or_else(Vec::new, |control| control.gui_tools().to_vec())
}

/// The service and tab of the non-OMP lane `lane` holding conversation `session` on this computer, for its GUI tools:
/// [`super::native_host`] without the control tools' switch.
pub fn gui_host(lane: &str, backend: BackendId, session: &str) -> Option<(AgentControl, String)> {
    let instances = INSTANCES.relock();
    let mut owners = instances.values().flat_map(|control| {
        let state = control.host.state();
        state
            .tabs
            .iter()
            .filter(|tab| {
                !control.gui_tools().is_empty()
                    && !tab.viewing
                    && tab.device.is_none()
                    && tab.status.is_up()
                    && tab.backend.unwrap_or(BackendId::Omp) == backend
                    && tab.lane_tab.as_deref() == Some(lane)
                    && tab.session_path.as_deref() == Some(session)
            })
            .map(|tab| (control.clone(), tab.tab_id.clone()))
            .collect::<Vec<_>>()
    });
    let owner = owners.next()?;
    owners.next().is_none().then_some(owner)
}

/// A GUI tool call through the control socket (a session lease's MCP server, `control/router.rs`): None when `tool` is
/// none of them. Only a session's own lease (`local_session`) runs one, for its own tab.
pub async fn run_caller_gui_tool(
    caller: &str,
    session: Option<&str>,
    tool: &str,
    args: Value,
) -> Option<ToolOutcome> {
    let tool = canonical_gui_tool(tool);
    let control = INSTANCES
        .relock()
        .values()
        .find(|control| control.is_gui_tool(tool))
        .cloned()?;
    let Some(session) = session.filter(|session| !session.is_empty()) else {
        return Some(ToolOutcome {
            text: format!("{tool} failed: only a Momo session's own agent can use it."),
            is_error: true,
        });
    };
    Some(control.gui_tool(caller, session, tool, args).await)
}
