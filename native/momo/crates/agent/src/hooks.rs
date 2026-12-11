//! What this crate asks of the layer above it (`momo-core`), which installs it once at its start
//! (`server::registry`): the sidecar lanes and the page's tabs a selection reaches, the agent-control service's hosts
//! of native and GUI tools, the session files and their tombstones, the host tools' environment.
//! Without hooks (this crate's own tests) each answers what a core with nothing running would.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::OnceLock;

use serde_json::Value;

use crate::agent::{BackendId, ToolInvocation, ToolSchema};
use crate::ipc::IpcContext;
use crate::server::Fault;

/// A boxed future the hooks answer with.
pub type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What a host tool answered: its text and whether it failed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolAnswer {
    pub text: String,
    pub is_error: bool,
}

/// The agent-control service of one app as a direct-API turn sees it (`agentctl::service::AgentControl`): the native
/// and GUI tools it hosts for a tab, and running them.
pub trait ToolHost: Send + Sync {
    /// The native tools (`AgentControl::native_tools`).
    fn native_tools(&self) -> &[ToolSchema];
    /// Runs `call` for tab `tab`, lane `lane`, conversation `session` (`AgentControl::native_tool`).
    fn native_tool<'a>(
        &'a self,
        tab: &'a str,
        lane: &'a str,
        session: &'a str,
        call: &'a ToolInvocation,
    ) -> Boxed<'a, ToolAnswer>;
    /// The GUI tools main runs (`AgentControl::gui_tools`).
    fn gui_tools(&self) -> &[ToolSchema];
    /// Runs GUI tool `tool` with `args` for tab `tab` holding `session`; `call_id` is the backend's own id of the call
    /// (`AgentControl::gui_tool_call`).
    fn gui_tool<'a>(
        &'a self,
        tab: &'a str,
        session: &'a str,
        tool: &'a str,
        args: Value,
        call_id: Option<&'a str>,
    ) -> Boxed<'a, ToolAnswer>;
}

/// Asks the page's tabs to take a selection, answering what they said.
pub type ForwardSelection =
    fn(ctx: IpcContext, payload: Value) -> Boxed<'static, Result<Option<Value>, Fault>>;

/// A tool host and the tab it serves.
pub type Hosted = (Box<dyn ToolHost>, String);

/// A tab's new selection as the sidecar lane takes it (`sidecar::set_tab_selection`).
pub struct Selection {
    pub account_id: String,
    pub backend: BackendId,
    pub model_id: String,
    pub sub_provider: Option<String>,
    pub isolated_env: BTreeMap<String, String>,
    pub custom_base_url: Option<String>,
}

/// What a workspace report knows of a session to find its bot.
#[derive(Clone, Copy, Debug, Default)]
pub struct BotQuery<'a> {
    pub bot_id: Option<&'a str>,
    pub session_path: Option<&'a str>,
    pub tab_id: Option<&'a str>,
    pub cwd: Option<&'a str>,
}

/// What `momo-core` does for this crate.
pub struct Hooks {
    /// The host of native tools for lane `lane` of `backend` holding `session` (`agentctl::service::native_host`).
    pub native_host: fn(lane: &str, backend: BackendId, session: &str) -> Option<Hosted>,
    /// The host of GUI tools for the same (`agentctl::service::gui_host`).
    pub gui_host: fn(lane: &str, backend: BackendId, session: &str) -> Option<Hosted>,
    /// The bot (id, name) of a session the agent-control service on `port` knows (`procs::workspaces`).
    pub bot_of: fn(port: u64, session: BotQuery<'_>) -> Option<(String, String)>,
    /// Caps a spawn's build parallelism (`agentctl::resources::limit_build_jobs`).
    pub limit_build_jobs: fn(env: &mut BTreeMap<String, String>),
    /// The host tools' environment (`tools::ipc::spawn_env_map`).
    pub spawn_env_map: fn(with_proxy: bool) -> Boxed<'static, BTreeMap<String, String>>,
    /// The title a catalog prompt shows (`sidecar::catalog_prompt_title`).
    pub catalog_prompt_title: fn(prompt: &str) -> Option<String>,
    /// Whether tab `tab` has a live sidecar lane (`sidecar::has_live_lane`).
    pub has_live_lane: fn(tab: &str) -> bool,
    /// Whether that lane runs a turn (`sidecar::is_lane_busy`).
    pub is_lane_busy: for<'a> fn(tab: &'a str) -> Boxed<'a, bool>,
    /// Hands tab `tab`'s lane a new selection (`sidecar::set_tab_selection`).
    pub set_tab_selection:
        for<'a> fn(tab: &'a str, selection: Selection) -> Boxed<'a, Result<(), Fault>>,
    /// Whether the page's tabs port is connected (`ipc::tabs::is_connected`).
    pub tabs_connected: fn() -> bool,
    /// Asks the page's tabs to take a selection (`ipc::tabs::forward_set_selection`).
    pub forward_set_selection: ForwardSelection,
    /// Opens a session file once it is checked to be one (`sessions::open_checked`).
    pub open_session: fn(real: &Path) -> Option<std::fs::File>,
    /// Whether the session at `path` was deleted on this computer (`sessions::deleted::has`).
    pub session_deleted: fn(path: &str) -> bool,
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();

/// Installs the hooks (once; a later call keeps the first).
pub fn install(hooks: Hooks) {
    let _ = HOOKS.set(hooks);
}

fn hooks() -> Option<&'static Hooks> {
    HOOKS.get()
}

/// [`Hooks::native_host`]; none without hooks.
pub fn native_host(lane: &str, backend: BackendId, session: &str) -> Option<Hosted> {
    hooks().and_then(|hooks| (hooks.native_host)(lane, backend, session))
}

/// [`Hooks::gui_host`]; none without hooks.
pub fn gui_host(lane: &str, backend: BackendId, session: &str) -> Option<Hosted> {
    hooks().and_then(|hooks| (hooks.gui_host)(lane, backend, session))
}

/// [`Hooks::bot_of`]; none without hooks.
pub fn bot_of(port: u64, session: BotQuery<'_>) -> Option<(String, String)> {
    hooks().and_then(|hooks| (hooks.bot_of)(port, session))
}

/// [`Hooks::limit_build_jobs`]; leaves `env` as it is without hooks.
pub fn limit_build_jobs(env: &mut BTreeMap<String, String>) {
    if let Some(hooks) = hooks() {
        (hooks.limit_build_jobs)(env);
    }
}

/// [`Hooks::spawn_env_map`]; this process's own environment without hooks.
pub async fn spawn_env_map(with_proxy: bool) -> BTreeMap<String, String> {
    match hooks() {
        Some(hooks) => (hooks.spawn_env_map)(with_proxy).await,
        None => std::env::vars().collect(),
    }
}

/// [`Hooks::catalog_prompt_title`]; without hooks the prompt's first line, trimmed.
pub fn catalog_prompt_title(prompt: &str) -> Option<String> {
    match hooks() {
        Some(hooks) => (hooks.catalog_prompt_title)(prompt),
        None => prompt
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(str::to_owned),
    }
}

/// [`Hooks::has_live_lane`]; no lane runs without hooks.
pub fn has_live_lane(tab: &str) -> bool {
    hooks().is_some_and(|hooks| (hooks.has_live_lane)(tab))
}

/// [`Hooks::is_lane_busy`]; no lane runs without hooks.
pub async fn is_lane_busy(tab: &str) -> bool {
    match hooks() {
        Some(hooks) => (hooks.is_lane_busy)(tab).await,
        None => false,
    }
}

/// [`Hooks::set_tab_selection`]; `not_found` without hooks.
pub async fn set_tab_selection(tab: &str, selection: Selection) -> Result<(), Fault> {
    match hooks() {
        Some(hooks) => (hooks.set_tab_selection)(tab, selection).await,
        None => Err(Fault::new(
            "not_found",
            format!("Tab `{tab}` has no active sidecar lane"),
        )),
    }
}

/// [`Hooks::tabs_connected`]; not without hooks.
pub fn tabs_connected() -> bool {
    hooks().is_some_and(|hooks| (hooks.tabs_connected)())
}

/// [`Hooks::forward_set_selection`]; no tab takes it without hooks.
pub async fn forward_set_selection(
    ctx: IpcContext,
    payload: Value,
) -> Result<Option<Value>, Fault> {
    match hooks() {
        Some(hooks) => (hooks.forward_set_selection)(ctx, payload).await,
        None => Ok(None),
    }
}

/// [`Hooks::open_session`]; without hooks a plain read-only open.
pub fn open_session(real: &Path) -> Option<std::fs::File> {
    match hooks() {
        Some(hooks) => (hooks.open_session)(real),
        None => std::fs::File::open(real).ok(),
    }
}

/// [`Hooks::session_deleted`]; nothing is deleted without hooks.
pub fn session_deleted(path: &str) -> bool {
    hooks().is_some_and(|hooks| (hooks.session_deleted)(path))
}
