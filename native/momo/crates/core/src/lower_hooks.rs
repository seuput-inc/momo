//! What the crates below this one ask of it: the agent control and its lanes (`momo_agentctl::hooks`, which installs
//! the agents' own, `momo_agent::hooks`, with them) reach the pool, omp's ledger, the host tools, the page's tabs
//! and the WSL guests here. Installed once by `server::registry` and every hub connection (`hub::install`).

/// Installs the hooks (once; a later call keeps the first).
pub(crate) fn install() {
    momo_agentctl::hooks::install(momo_agentctl::hooks::Hooks {
        route: crate::pool::route,
        routed: crate::pool::routed,
        lane_event: crate::pool::lane_event,
        lane_ended: crate::pool::lane_ended,
        flush_lane: crate::pool::flush_lane,
        record_spawn: |file, pid| Box::pin(crate::omp::record_spawn(file, pid)),
        record_exit: |file, pid| Box::pin(crate::omp::record_exit(file, pid)),
        spawn_env_map: |with_proxy| Box::pin(crate::tools::ipc::spawn_env_map(with_proxy)),
        tabs_connected: crate::ipc::tabs::is_connected,
        forward_set_selection: |ctx, payload| {
            Box::pin(crate::ipc::tabs::forward_set_selection(ctx, payload))
        },
        wsl_admissible: |id, scope| Box::pin(crate::setup::wsl::admissible(id, scope)),
        wsl_target: |profile, cwd, scope| {
            Box::pin(crate::setup::wsl::project::target(profile, cwd, scope))
        },
    });
}
