//! What this crate asks of the layer above it (`momo-core`), which installs it once at its start (`server::registry`)
//! and on every hub connection (`hub::install`): the pool a lane's events go through once it named the lane
//! (`pool/page.rs`), the omp processes' ledger (`omp`), the host tools' environment (`tools::ipc`) and the page's tabs
//! (`ipc::tabs`) and the WSL guests (`setup::wsl`). Without hooks (this crate's own tests) no pool names a lane and nothing is recorded.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;
use std::sync::OnceLock;

use crate::ipc::IpcContext;
use crate::server::{Events, Fault, Scope};
use crate::setup::wsl::Distribution;
use momo_agent::hooks::{Boxed, ForwardSelection};

/// The WSL registration a project at `cwd` under `profile` chose, when it is ready.
pub type WslTarget = for<'a> fn(
    profile: &'a Path,
    cwd: &'a str,
    scope: &'a Scope,
) -> Boxed<'a, Result<Option<Distribution>, Fault>>;

/// What `momo-core` does for this crate.
pub struct Hooks {
    /// Lane `lane` sends every event through the hub from now (`pool::page::route`).
    pub route: fn(lane: &str),
    /// Whether lane `lane`'s events go through the hub (`pool::page::routed`).
    pub routed: fn(lane: &str) -> bool,
    /// An event of a routed lane, on the hub thread (`pool::page::lane_event`).
    pub lane_event:
        fn(lane: &str, name: &str, data: Value, bin: Option<Vec<u8>>, agent: bool, events: &Events),
    /// Lane `lane` ended (`pool::page::lane_ended`).
    pub lane_ended: fn(lane: &str),
    /// Flush frames preceding an in-process RPC answer, on the hub thread.
    pub flush_lane: fn(lane: &str),
    /// omp process `pid` started for the ledger `file` (`omp::record_spawn`).
    pub record_spawn: for<'a> fn(file: &'a str, pid: u32) -> Boxed<'a, Result<(), Fault>>,
    /// omp process `pid` ended (`omp::record_exit`).
    pub record_exit: for<'a> fn(file: &'a str, pid: u32) -> Boxed<'a, Result<(), Fault>>,
    /// The host tools' environment (`tools::ipc::spawn_env_map`).
    pub spawn_env_map: fn(with_proxy: bool) -> Boxed<'static, BTreeMap<String, String>>,
    /// Whether the page's tabs port is connected (`ipc::tabs::is_connected`).
    pub tabs_connected: fn() -> bool,
    /// Asks the page's tabs to take a selection (`ipc::tabs::forward_set_selection`).
    pub forward_set_selection: ForwardSelection,
    /// WSL registration `id` when its guest tools are ready (`setup::wsl::admissible`).
    pub wsl_admissible:
        for<'a> fn(id: &'a str, scope: &'a Scope) -> Boxed<'a, Result<Distribution, Fault>>,
    /// The WSL registration a project at `cwd` chose, when it is ready (`setup::wsl::project::target`).
    pub wsl_target: WslTarget,
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();

/// Installs the hooks and, with them, what the agents (`momo_agent::hooks`) ask of this crate (once; a later call
/// keeps the first).
pub fn install(hooks: Hooks) {
    let _ = HOOKS.set(hooks);
    crate::agent_hooks::install();
}

fn hooks() -> Option<&'static Hooks> {
    HOOKS.get()
}

/// [`Hooks::route`]; nothing without hooks.
pub fn route(lane: &str) {
    if let Some(hooks) = hooks() {
        (hooks.route)(lane);
    }
}

/// [`Hooks::routed`]; never without hooks.
pub fn routed(lane: &str) -> bool {
    hooks().is_some_and(|hooks| (hooks.routed)(lane))
}

/// [`Hooks::lane_event`]; nothing without hooks.
pub fn lane_event(
    lane: &str,
    name: &str,
    data: Value,
    bin: Option<Vec<u8>>,
    agent: bool,
    events: &Events,
) {
    if let Some(hooks) = hooks() {
        (hooks.lane_event)(lane, name, data, bin, agent, events);
    }
}

/// [`Hooks::lane_ended`]; nothing without hooks.
pub fn lane_ended(lane: &str) {
    if let Some(hooks) = hooks() {
        (hooks.lane_ended)(lane);
    }
}

pub fn flush_lane(lane: &str) {
    if let Some(hooks) = hooks() {
        (hooks.flush_lane)(lane);
    }
}

/// [`Hooks::record_spawn`]; nothing is recorded without hooks.
pub async fn record_spawn(file: &str, pid: u32) -> Result<(), Fault> {
    match hooks() {
        Some(hooks) => (hooks.record_spawn)(file, pid).await,
        None => Ok(()),
    }
}

/// [`Hooks::record_exit`]; nothing is recorded without hooks.
pub async fn record_exit(file: &str, pid: u32) -> Result<(), Fault> {
    match hooks() {
        Some(hooks) => (hooks.record_exit)(file, pid).await,
        None => Ok(()),
    }
}

/// [`Hooks::spawn_env_map`]; this process's own environment without hooks.
pub fn spawn_env_map(with_proxy: bool) -> Boxed<'static, BTreeMap<String, String>> {
    match hooks() {
        Some(hooks) => (hooks.spawn_env_map)(with_proxy),
        None => Box::pin(async { std::env::vars().collect() }),
    }
}

/// [`Hooks::tabs_connected`]; not without hooks.
pub fn tabs_connected() -> bool {
    hooks().is_some_and(|hooks| (hooks.tabs_connected)())
}

/// [`Hooks::forward_set_selection`]; no tab takes it without hooks.
pub fn forward_set_selection(
    ctx: IpcContext,
    payload: Value,
) -> Boxed<'static, Result<Option<Value>, Fault>> {
    match hooks() {
        Some(hooks) => (hooks.forward_set_selection)(ctx, payload),
        None => Box::pin(async { Ok(None) }),
    }
}

/// [`Hooks::wsl_admissible`]; without hooks no guest is ready.
pub async fn wsl_admissible(id: &str, scope: &Scope) -> Result<Distribution, Fault> {
    match hooks() {
        Some(hooks) => (hooks.wsl_admissible)(id, scope).await,
        None => Err(Fault::new("wsl_not_ready", "The guest tools are not ready")),
    }
}

/// [`Hooks::wsl_target`]; without hooks no project chose a registration.
pub async fn wsl_target(
    profile: &Path,
    cwd: &str,
    scope: &Scope,
) -> Result<Option<Distribution>, Fault> {
    match hooks() {
        Some(hooks) => (hooks.wsl_target)(profile, cwd, scope).await,
        None => Ok(None),
    }
}
