//! What the agents (`crates/agent`) ask of this crate (`momo_agent::hooks`): the sidecar lanes a selection reaches,
//! the agent-control service's hosts of native and GUI tools, the session files and their tombstones; the page's
//! tabs and the host tools' environment through `momo-core`'s hooks (`hooks`). Installed with them (`hooks::install`)
//! and by this crate's tests (`install`).

use momo_agent::hooks::{BotQuery, Boxed, Hooks, Hosted, Selection, ToolAnswer, ToolHost};
use serde_json::Value;

use crate::agent::{BackendId, ToolInvocation, ToolSchema};
use crate::agentctl::service::AgentControl;
use crate::agentctl::service::types::ToolOutcome;

/// Installs the hooks (once; a later call keeps the first).
pub fn install() {
    crate::autopilot::set_quota_wait(momo_agent::resume::quota_wait_until);
    momo_agent::hooks::install(Hooks {
        native_host,
        gui_host,
        bot_of,
        limit_build_jobs: crate::agentctl::resources::limit_build_jobs,
        spawn_env_map: crate::hooks::spawn_env_map,
        catalog_prompt_title: crate::sidecar::catalog_prompt_title,
        has_live_lane: crate::sidecar::has_live_lane,
        is_lane_busy: |tab| Box::pin(crate::sidecar::is_lane_busy(tab)),
        set_tab_selection: |tab, selection| Box::pin(set_tab_selection(tab, selection)),
        tabs_connected: crate::hooks::tabs_connected,
        forward_set_selection: crate::hooks::forward_set_selection,
        open_session: crate::sessions::open_checked,
        session_deleted: |path| crate::sessions::deleted::has(path, None),
    });
}

async fn set_tab_selection(tab: &str, selection: Selection) -> Result<(), crate::server::Fault> {
    crate::sidecar::set_tab_selection(
        tab,
        selection.account_id,
        selection.backend,
        selection.model_id,
        selection.sub_provider,
        selection.isolated_env,
        selection.custom_base_url,
    )
    .await
}

fn native_host(lane: &str, backend: BackendId, session: &str) -> Option<Hosted> {
    crate::agentctl::service::native_host(lane, backend, session)
        .map(|(control, tab)| (Box::new(control) as Box<dyn ToolHost>, tab))
}

fn gui_host(lane: &str, backend: BackendId, session: &str) -> Option<Hosted> {
    crate::agentctl::service::gui_host(lane, backend, session)
        .map(|(control, tab)| (Box::new(control) as Box<dyn ToolHost>, tab))
}

/// The bot a session belongs to: by its id, its session file, a worker on this computer holding its tab or file, or
/// its folder.
fn bot_of(port: u64, session: BotQuery<'_>) -> Option<(String, String)> {
    let control = crate::agentctl::service::instance(port).ok()?;
    let bots = control.bots();
    let BotQuery {
        bot_id,
        session_path: path,
        tab_id: tab,
        cwd,
    } = session;
    let bot = bot_id
        .and_then(|id| bots.find(id))
        .or_else(|| path.and_then(|p| bots.of_session(p)))
        .or_else(|| {
            bots.all().iter().find(|b| {
                b.workers
                    .iter()
                    .any(|w| w.device.is_none() && [tab, path].contains(&Some(w.session.as_str())))
            })
        })
        .or_else(|| cwd.and_then(|cwd| bots.of_folder(cwd)))?;
    Some((bot.id.clone(), bot.name.clone()))
}

fn answer(outcome: ToolOutcome) -> ToolAnswer {
    ToolAnswer {
        text: outcome.text,
        is_error: outcome.is_error,
    }
}

impl ToolHost for AgentControl {
    fn native_tools(&self) -> &[ToolSchema] {
        AgentControl::native_tools(self)
    }

    fn native_tool<'a>(
        &'a self,
        tab: &'a str,
        lane: &'a str,
        session: &'a str,
        call: &'a ToolInvocation,
    ) -> Boxed<'a, ToolAnswer> {
        Box::pin(
            async move { answer(AgentControl::native_tool(self, tab, lane, session, call).await) },
        )
    }

    fn gui_tools(&self) -> &[ToolSchema] {
        AgentControl::gui_tools(self)
    }

    fn gui_tool<'a>(
        &'a self,
        tab: &'a str,
        session: &'a str,
        tool: &'a str,
        args: Value,
        call_id: Option<&'a str>,
    ) -> Boxed<'a, ToolAnswer> {
        Box::pin(async move {
            answer(AgentControl::gui_tool_call(self, tab, session, tool, args, call_id).await)
        })
    }
}
