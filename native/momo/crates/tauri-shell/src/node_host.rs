//! The Node host (`out/main/index.js` under the pinned Node), all of what the shell does for it in one place (H final,
//! docs/rust-node-removal.md §3): its launch inputs, the host socket and its token, main's core-owner socket
//! (`core_owner`, `facts.coreOwner`), Node's request and event handlers (`wire`), the spawn, the watch, the stop, the
//! loss, and the `HOST` sinks the native router falls back to. The cores themselves
//! are `crate::cores`, apart from Node. The rest of the shell reaches Node only through `crate::native_sink`, never
//! `crate::host` itself: every event the native services send (`wc.event`, `win.state`, `ipc.send`, …) leaves through
//! `native_sink::emit` and every request (`native_sink::request`, `request_blocking`, `cancel_request`)
//! through its installed `RequestSink`, whose fallback is `EventSink::HOST`/`RequestSink::HOST` here (`host::event`,
//! `host::request`, …). What stays here is Node's side only: the cancels Node sends of its own requests (`on_cancel`,
//! `forget_cancel`, straight to `host`: they are inbound, so `native_sink` has no part in them), `Call` (the one request
//! type) and the launch. So the last H-final unit deletes this module and the
//! router's fallback, not a line in the callers.
//!
//! The order is the one the shell had: the entry is checked before Tauri builds (a missing main bundle is a startup
//! error, not a window), the host and core-owner sockets are bound before `setup` (so their names never change after
//! the facts are sent), and Node is spawned last in `setup`, after every native service it may ask for exists.

use crate::conn;
use crate::native_sink::{Answer, EventSink, RequestSink};
use crate::{host, lifecycle, log};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

mod core_owner;
mod wire;
// The Node child: its stdin pipe, its exit watch and its stop (formal/shell-exit-receipt).
mod process;

/// A request from Node, answered exactly once (`host::Call`).
pub(crate) use crate::host::Call;

/// What the shell needs to start Node, read and bound before Tauri builds. `start` consumes it.
pub(crate) struct Launch {
    program: PathBuf,
    entry: PathBuf,
    socket: String,
    token: String,
    listener: conn::Listener,
    core_owner: String,
}

/// The host socket's name for this process: a named pipe on Windows, a socket file on macOS.
fn host_socket(user_data: &Path, instance_name: &str, pid: u32) -> String {
    if cfg!(windows) {
        let _ = user_data;
        format!("{instance_name}-host-{pid}")
    } else {
        let _ = instance_name;
        shell_core::startup::host_socket_path(user_data, pid)
            .display()
            .to_string()
    }
}

/// 32 random bytes as hex: the token Node's `hello` and main's core-owner connection must open with.
fn new_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("OS entropy: {e}"))?;
    Ok(crate::hex(&bytes))
}

fn node_facts(mut facts: Value, core_owner: String) -> Value {
    facts["coreOwner"] = Value::String(core_owner);
    facts["ompAgentDir"] = serde_json::json!(crate::node_path::omp_agent_dir().to_string_lossy());
    facts["momoPaths"] = momo_paths(&crate::momo_paths::momo_home());
    facts
}

/// Momo's own roots under `home` (the core's `paths.rs`), as main's `momoPaths` fact.
fn momo_paths(home: &Path) -> Value {
    let roots = crate::momo_paths::momo_roots(home);
    serde_json::json!({
        "home": roots.home.to_string_lossy(),
        "botsRoot": roots.bots.to_string_lossy(),
        "workspacesRoot": roots.workspaces.to_string_lossy(),
        "legacyWorktreesRoot": roots.legacy_worktrees.to_string_lossy(),
    })
}

impl Launch {
    /// Node's entry (`MOMO_APP_ENTRY`, else `<app>/out/main/index.js`) and program, a fresh token, the bound host
    /// socket and the served core-owner socket. Fails when the entry is missing or a socket cannot be bound.
    pub(crate) fn prepare(
        app_dir: &Path,
        packaged: bool,
        resources: &Path,
        user_data: &Path,
        instance_name: &str,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let entry = process::entry_script(app_dir);
        if !entry.is_file() {
            return Err("Node main is missing".into());
        }
        let program = process::node_program(packaged, resources);
        let token = new_token()?;
        let socket = host_socket(user_data, instance_name, std::process::id());
        let listener = conn::Listener::bind(&socket)?;
        let core_owner = core_owner::bind(user_data, instance_name, token.clone())?;
        Ok(Self {
            program,
            entry,
            socket,
            token,
            listener,
            core_owner,
        })
    }

    /// Serves the host socket with `facts` (including the core owner and external omp profile) and Node's handlers (`wire`), then starts Node with `args`
    /// and watches it: its end is `gone("exited")`, its connection's end `gone("closed")`.
    pub(crate) fn start(self, args: &[String], facts: Value) -> std::io::Result<()> {
        let Self {
            program,
            entry,
            socket,
            token,
            listener,
            core_owner,
        } = self;
        host::serve(
            listener,
            token.clone(),
            node_facts(facts, core_owner),
            host::Handlers {
                request: wire::request,
                event: wire::event,
                closed: || gone("closed", None),
            },
        );
        // Main's clock for a page's launch marks starts with its process (`watchdog/startup.rs`).
        crate::native_services::watchdog::startup::node_started();
        process::spawn(&program, &entry, args, &socket, &token)?;
        process::watch(|code| gone("exited", code));
        Ok(())
    }
}

impl EventSink {
    /// Node's host socket: `host::event`, which drops the event before Node connected. The router's
    /// fallback for every event it has no native handler for.
    pub(crate) const HOST: Self = Self {
        name: "host",
        event: host::event,
    };
}

fn host_request(method: &str, params: Value, bin: Option<&[u8]>, answer: Answer) -> u64 {
    host::request(method, params, bin, answer)
}

impl RequestSink {
    /// Node's host socket: `host::request`/`request_blocking`/`cancel_request`, which answer `gone` (id 0) before Node
    /// connected. The router's fallback for every method it does not answer.
    pub(crate) const HOST: Self = Self {
        name: "host",
        request: host_request,
        request_blocking: host::request_blocking,
        cancel_request: host::cancel_request,
    };
}

/// Runs `f` when Node cancels its request `id`. Node's own cancel is inbound: it never goes through `native_sink`.
pub(crate) fn on_cancel(id: u64, f: impl FnOnce() + Send + 'static) {
    host::on_cancel(id, f);
}

/// Drops the cancel handler of Node's request `id` once it is answered.
pub(crate) fn forget_cancel(id: u64) {
    host::forget_cancel(id);
}

/// Ends Node: waits `grace` for an accepted exit (stdin kept open while the exit receipt is pending), else closes its
/// stdin and kills it at the deadline.
pub(crate) fn stop(grace: Duration) {
    process::stop(grace);
}

/// Node is gone: `via` says how the shell learned it (`exited`: its process ended, `closed`: its connection did). The
/// app's own quit ignores it; otherwise the shell ends with Node's failure code (1 when it had none).
pub(crate) fn gone(via: &str, code: Option<i32>) {
    crate::runtime()
        .quit
        .lock()
        .expect("quit chain")
        .terminate();
    let quitting = lifecycle::EXITING.swap(true, Ordering::SeqCst);
    log::log(
        "node.gone",
        json!({"via":via,"code":code,"quitting":quitting}),
    );
    if !quitting {
        crate::exit_after_preview(failure_code(code), None);
    }
}

/// The shell's exit code when Node ended on its own: Node's nonzero code, else 1 (a clean exit or a signal is still a
/// failure the shell did not ask for).
fn failure_code(code: Option<i32>) -> i32 {
    code.filter(|c| *c != 0).unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nodes_host_sinks_are_the_host_wire() {
        assert_eq!(EventSink::HOST.name, "host");
        let sink = RequestSink::HOST;
        assert_eq!(sink.name, "host");
        assert!(std::ptr::fn_addr_eq(
            sink.request_blocking,
            host::request_blocking
                as fn(&str, Value, Duration) -> Result<Value, crate::wire::WireError>
        ));
        assert!(std::ptr::fn_addr_eq(
            sink.cancel_request,
            host::cancel_request as fn(u64)
        ));
    }

    #[test]
    fn an_unasked_end_of_node_is_a_failure() {
        assert_eq!(failure_code(Some(3)), 3);
        assert_eq!(failure_code(Some(0)), 1);
        assert_eq!(failure_code(None), 1);
    }

    #[test]
    fn node_receives_momos_roots_from_the_cores_paths() {
        let facts = node_facts(serde_json::json!({}), "test-owner".into());
        let home = crate::momo_paths::momo_home();
        assert_eq!(facts["momoPaths"]["home"], home.to_string_lossy().as_ref());
        let roots = momo_paths(Path::new("test-home"));
        assert_eq!(
            roots["botsRoot"],
            Path::new("test-home")
                .join(".momo")
                .join("bots")
                .to_string_lossy()
                .as_ref()
        );
        assert_eq!(
            roots["workspacesRoot"],
            Path::new("test-home")
                .join("momo")
                .join("workspaces")
                .to_string_lossy()
                .as_ref()
        );
        assert_eq!(
            roots["legacyWorktreesRoot"],
            Path::new("test-home")
                .join(".omp")
                .join("wt")
                .to_string_lossy()
                .as_ref()
        );
    }

    #[test]
    fn node_receives_the_same_external_profile_as_the_shell() {
        let facts = node_facts(serde_json::json!({}), "test-owner".into());
        assert_eq!(
            facts["ompAgentDir"].as_str().unwrap(),
            crate::node_path::omp_agent_dir().to_string_lossy()
        );
    }

    #[test]
    fn the_host_socket_is_named_per_process() {
        let user_data = Path::new("/tmp/momo-node-host-test");
        let a = host_socket(user_data, "momo-instance", 41);
        let b = host_socket(user_data, "momo-instance", 42);
        assert_ne!(a, b);
        if cfg!(windows) {
            assert_eq!(a, "momo-instance-host-41");
        } else {
            assert_eq!(
                a,
                shell_core::startup::host_socket_path(user_data, 41)
                    .display()
                    .to_string()
            );
        }
    }

    #[test]
    fn a_token_is_32_random_bytes_in_hex() {
        let token = new_token().unwrap();
        assert_eq!(token.len(), 64);
        assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(token, new_token().unwrap());
    }
}
