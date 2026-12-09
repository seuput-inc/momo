//! `momo-remote`: the core's (`momo-core`) remote devices and web edge, split out so that no one `rustc` holds the
//! whole core: the link to paired computers and what it carries (`remote`), the bytes a device keeps and carries for
//! its hosts (`remotebytes`), the phone page's server (`web`) and the one sender of pushes to pages (`pages`).
//! `momo-core` re-exports every module here under the same name (`crate::remote::…` reads the same in both crates),
//! registers their methods and installs what they ask of the layer above (`hooks`).

pub mod hooks;
pub mod pages;
pub mod remote;
pub mod remotebytes;
pub mod web;

// The lower layer (`crates/base`), under the names these modules used when they were part of `momo-core`.
#[cfg(test)]
use momo_base::wire;
use momo_base::{
    clock, control, disk, fs, git, hex, http, hub, ipc, keepawake, ports, run, server, sys,
    tailscale,
};
