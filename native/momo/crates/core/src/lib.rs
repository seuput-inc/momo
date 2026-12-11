//! `momo-core`: the Rust process Momo's main process moves into piece by piece. Main spawns it with open
//! stdio and speaks JSON lines to it (`wire`); each subsystem registers its methods (`server`). It is a library over
//! any `AsyncRead`/`AsyncWrite`, so tests drive it in process; the binary serves stdio.

pub mod clients;
mod diagnostic_bundle;
mod diagnostics;
pub mod draft_pictures;
pub mod emulator;
pub mod ext;
pub mod hub;
pub mod ipc;
mod low_space;
mod lower_hooks;
pub mod mcp_hub;
pub mod models;
pub mod notify_focus;
pub mod omp;
pub mod owner;
pub mod pool;
mod restart;
pub mod server;
pub mod setup;
mod stats;
// shortcut: the contract the units T2.2-T2.5 fill is unused until they land; drop this allow with the last of them.
mod app_update;
#[allow(dead_code)]
mod tools;
mod update_feed;
mod worktree_prompts;

pub use server::{registry, serve, serve_as};

// The lower layer (`crates/base`), under the names these modules had when they were part of this crate.
pub use momo_base::{
    clock, disk, forge, fs, gh, git, glab, hex, http, json, keepawake, notebook, paths, ports,
    profiles, proxy, redact, repo_images, run, sha256_hex, sys, tailscale, termhistory, trackers,
    visuals, web_peek, wire, yaml,
};
#[cfg(windows)]
pub use momo_base::{user_app, windows_executable};

// The remote devices and the web edge (`crates/remote`), Autopilot (`crates/autopilot`) and the subsystems that stand
// on those alone (`crates/services`), under the same names.
// The agents, their accounts, processes, preferences and memory (`crates/agent`), under the same names; the hooks
// they ask for are set in `server::registry`.
pub use momo_agent::{accounts, agent, memory, prefs, procs, resume, usage};
// Agent control, the sidecar lanes, the control socket, the session catalog, schedules and routines
// (`crates/agentctl`), under the same names; the hooks they ask for are set in `server::registry` and `hub::install`.
pub use momo_agentctl::{agentctl, control, routines, schedules, sessions, sidecar, wsl_copy};
pub use momo_autopilot::autopilot;
pub use momo_remote::{pages, remote, remotebytes, web};
pub use momo_services::{
    aimemory, archive, browsers, browsing, care, logs, memsync, ssh, stock, supervise,
    transcription, upkeep, vms,
};

#[cfg(test)]
mod web_store_wire_tests;

#[cfg(windows)]
pub use sys::{
    close_inherited_handles, end_children_with_this_process, ensure_console, stdio_not_inherited,
};
