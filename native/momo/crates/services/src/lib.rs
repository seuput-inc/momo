//! `momo-services`: subsystems of the core process (`momo-core`) that stand on the lower layers alone, split out so
//! that no one `rustc` holds the whole core: ai-memory and memory care (`aimemory`, `care`, `upkeep`, `memsync`), the
//! stock helper (`stock`), SSH, VMs and the supervisor (`ssh`, `vms`, `supervise`), the Terminal panel's terminals (`terminal`), the browsers (`browsers`,
//! `browsing`), live logs (`logs`), transcription and archives. `momo-core` re-exports every module here under the
//! same name (`crate::aimemory::…` reads the same in both crates), registers their methods and closes them when a
//! connection ends (`server::registry`).

pub mod aimemory;
pub mod archive;
pub mod browsers;
pub mod browsing;
pub mod care;
pub mod logs;
pub mod memsync;
pub mod ssh;
pub mod stock;
pub mod supervise;
pub mod terminal;
pub mod transcription;
pub mod upkeep;
pub mod vms;

// The lower layers (`crates/base`, `crates/remote`), under the names these modules used when they were part of
// `momo-core`.
#[cfg(windows)]
use momo_base::user_app;
use momo_base::{disk, fs, git, hex, http, ipc, json, run, server, sys, termhistory, trackers, vt};
#[cfg(test)]
use momo_base::{ports, wire};
use momo_remote::remote;
