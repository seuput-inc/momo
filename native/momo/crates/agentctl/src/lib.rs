//! `momo-agentctl`: the core's (`momo-core`) agent control and the lanes it drives, split out so that no one `rustc`
//! holds the whole core: the agent-control service, its journals and apps (`agentctl`), the sidecar lanes a tab's
//! agent runs in (`sidecar`), the control socket the CLI speaks (`control`), the session catalog (`sessions`, `wsl_copy`),
//! the schedules and routines (`schedules`, `routines`) and a turn's edits (`turn_edits`). `momo-core` re-exports every
//! module here under the same name (`crate::agentctl::…` reads the same in both crates), registers their methods and
//! installs what they ask of the layer above (`hooks`).

pub mod agent_hooks;
pub mod agentctl;
pub mod close_turn;
pub mod control;
pub mod hooks;
pub mod routines;
pub mod schedules;
pub mod sessions;
pub mod sidecar;
pub mod turn_edits;
pub mod wsl_copy;

// The lower layers (`crates/base`, `crates/remote`, `crates/services`, `crates/autopilot`, `crates/agent`), under the
// names these modules used when they were part of `momo-core`.
#[cfg(test)]
use momo_agent::TEST_LOCK;
use momo_agent::{accounts, agent, prefs, procs, relock, usage};
use momo_autopilot::autopilot;
#[cfg(test)]
use momo_base::wire;
use momo_base::{
    clock, disk, fs, gh, git, hex, http, hub, ipc, json, paths, ports, profiles, redact, run,
    server, setup, sha256_hex, sys, trackers,
};
use momo_remote::{pages, remote, remotebytes};
use momo_services::{aimemory, browsers, care, stock};

/// This crate's methods and those of the agents below it, for its own tests: `momo-core`'s whole table
/// (`momo_core::registry`) is the layer above. Installs the agents' hooks (`agent_hooks`) this crate answers.
#[cfg(test)]
pub(crate) fn registry() -> server::Registry {
    agent_hooks::install();
    let mut registry = server::Registry::default();
    accounts::register(&mut registry);
    agent::ipc::register(&mut registry);
    agentctl::register(&mut registry);
    control::register(&mut registry);
    prefs::register(&mut registry);
    procs::register(&mut registry);
    routines::register(&mut registry);
    schedules::register(&mut registry);
    sessions::register(&mut registry);
    sidecar::register(&mut registry);
    usage::register(&mut registry);
    registry
}

/// Serves `registry` as `momo-core`'s `serve` does, closing what this crate's subsystems hold when the input ends.
#[cfg(test)]
pub(crate) async fn serve<R, W>(
    input: R,
    output: W,
    mut registry: server::Registry,
) -> std::io::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    async fn close(events: &server::Events) {
        control::close_all(events).await;
        schedules::close_all(events).await;
        sidecar::close_all(events).await;
    }
    async fn close_first(events: &server::Events) -> server::Closing<'_, ()> {
        close(events).await;
        Box::pin(async {})
    }
    registry.set_ending(server::Ending {
        first: |events| Box::pin(close_first(events)),
        again: |events| Box::pin(close(events)),
    });
    server::serve(input, output, registry).await
}
