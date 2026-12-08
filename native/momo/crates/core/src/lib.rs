//! `momo-core`: the Rust process Momo's main process moves into piece by piece. Main spawns it with open
//! stdio and speaks JSON lines to it (`wire`); each subsystem registers its methods (`server`). It is a library over
//! any `AsyncRead`/`AsyncWrite`, so tests drive it in process; the binary serves stdio.

pub mod accounts;
pub mod agent;
pub mod agentctl;
pub mod clients;
pub mod control;
mod diagnostic_bundle;
pub mod draft_pictures;
pub mod emulator;
pub mod ext;
pub mod hub;
pub mod ipc;
mod low_space;
pub mod mcp_hub;
pub mod memory;
pub mod models;
pub mod notify_focus;
pub mod omp;
pub mod owner;
pub mod pool;
pub mod prefs;
pub mod procs;
mod restart;
pub mod resume;
pub mod routines;
pub mod schedules;
pub mod server;
pub mod sessions;
pub mod setup;
pub mod sidecar;
mod stats;
// shortcut: the contract the units T2.2-T2.5 fill is unused until they land; drop this allow with the last of them.
mod app_update;
#[allow(dead_code)]
mod tools;
mod turn_edits;
mod update_feed;
pub mod usage;
pub mod wsl_copy;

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
