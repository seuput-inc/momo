//! `momo-base`: the lower layer of the core process (`momo-core`), split out so that no one `rustc` holds the whole
//! core: the wire, the server's types and its serve loop, the hub's frame, processes, files and folders, git, disk
//! care, gh and the other forges, trackers, profiles, notebooks, Tailscale, the system proxy. `momo-core` re-exports
//! every module here under the same name (`crate::git::…` reads the same in both crates), registers their methods and
//! installs what they ask of the layer above (`run::set_spawn_env`, `disk::history_usage::set_default_journals`,
//! `hub::set_kinds`; its `server::serve_as` sets `server::Registry::set_ending` and `set_owner`).

pub mod ambient_auth;
pub mod clock;
pub mod control;
pub mod disk;
pub mod forge;
pub mod fs;
pub mod gh;
pub mod git;
pub mod glab;
pub mod http;
pub mod hub;
pub mod ipc;
pub mod js_space;
pub mod json;
pub mod keepawake;
pub mod launch;
pub mod notebook;
pub mod paths;
pub mod ports;
pub mod private_profile;
pub mod procs;
pub mod profiles;
pub mod proxy;
pub mod redact;
pub mod relock;
pub mod repo_images;
pub mod routines;
pub mod run;
pub mod server;
pub mod sessions;
pub mod setup;
pub mod snowflake;
pub mod stderr_event;
mod surrogates;
pub mod sys;
pub mod tailscale;
pub mod termhistory;
#[cfg(all(unix, any(test, feature = "test-support")))]
pub mod test_script;
pub mod trackers;
#[cfg(windows)]
pub mod user_app;
pub mod visuals;
pub mod vt;
pub mod web_peek;
#[cfg(windows)]
pub mod windows_executable;
pub mod wire;
pub mod yaml;

/// The SHA-256 of `bytes` as lowercase hex: a file's content version (`fs.readText`, `fs.mutate` `write`) and a
/// worktree hook's approval id (`git/seed.rs`).
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    hex(&sha2::Sha256::digest(bytes))
}

/// Lowercase hex of a digest, as node's `digest('hex')` writes it (RustCrypto's 0.11 digests have no `LowerHex`).
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}
