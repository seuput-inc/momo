//! `momo-agent`: the core's (`momo-core`) agents, split out so that no one `rustc` holds the whole core: the backends,
//! their sessions and tools (`agent`), the accounts and their usage (`accounts`, `usage`), the processes and
//! workspaces they run (`procs`), the preferences (`prefs`), resuming after a restart (`resume`) and the memory a tab
//! holds (`memory`). `momo-core` re-exports every module here under the same name (`crate::agent::…` reads the same in
//! both crates), registers their methods and installs what they ask of the layer above (`hooks`).

pub mod accounts;
pub mod agent;
pub mod hooks;
pub mod memory;
pub mod prefs;
pub mod procs;
pub use momo_base::relock;
pub mod resume;
pub mod usage;

// The lower layers (`crates/base`, `crates/autopilot`, `crates/services`), under the names these modules used when
// they were part of `momo-core`.
use momo_autopilot::autopilot;
use momo_base::{
    clock, control, disk, fs, hex, http, hub, ipc, json, paths, ports, proxy, redact, run, server,
    sha256_hex, sys, tailscale, yaml,
};
use momo_services::stock;

/// Serializes the tests of this crate and of `momo-core` that start the page's IPC table or read its process-wide
/// state (`momo-core`'s `ipc::TEST_LOCK` is this one).
#[cfg(any(test, feature = "test-support"))]
pub static TEST_LOCK: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(Default::default);

#[cfg(test)]
fn test_ipc_context(window: Option<i64>, conn_id: Option<&str>) -> ipc::IpcContext {
    ipc::IpcContext {
        caller: ipc::Caller {
            key: match conn_id {
                Some(id) => format!("c{id}"),
                None => format!("w{}", window.unwrap_or(0)),
            },
            window,
            conn_id: conn_id.map(str::to_owned),
            device_id: None,
            schedule_reservation_id: None,
            native_window: None,
        },
        user_data: None,
    }
}
