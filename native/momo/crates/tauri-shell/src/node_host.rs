//! The Node host (`out/main/index.js` under the pinned Node), all of what the shell does for it in one place (H final,
//! docs/rust-node-removal.md §3): its launch inputs, the host socket and its token, main's core-owner socket
//! (`core_owner`, `facts.coreOwner`), Node's request and event handlers (`wire`), the spawn, the watch, the stop, the
//! loss and the signal's `app.quitAsked`, and the `HOST` sinks the native router falls back to. The cores themselves
//! are `crate::cores`, apart from Node. The rest of the shell reaches Node only through `crate::native_sink`, never
//! `crate::host` itself: every event the native services send (`wc.event`, `win.state`, `ipc.send`, …) leaves through
//! `native_sink::emit`/`emit_bin` and every request (`native_sink::request`, `request_blocking`, `cancel_request`)
//! through its installed `RequestSink`, whose fallback is `EventSink::HOST`/`RequestSink::HOST` here (`host::event`,
//! `host::request`, …). What stays here is Node's side only: the cancels Node sends of its own requests (`on_cancel`,
//! `forget_cancel`), `Call` (the one request type) and the launch. So the last H-final unit deletes this module and the
//! router's fallback, not a line in the callers.
//!
//! The order is the one the shell had: the entry is checked before Tauri builds (a missing main bundle is a startup
//! error, not a window), the host and core-owner sockets are bound before `setup` (so their names never change after
//! the facts are sent), and Node is spawned last in `setup`, after every native service it may ask for exists.

use crate::native_sink::{self, Answer, EventSink, RequestSink};
use crate::{host, lifecycle, log};
use serde_json::{Value, json};
use shell_core::conn;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

mod core_owner;
mod wire;
// The Node child: its stdin pipe, its exit watch and its stop. Kept at its path for formal/shell-exit-receipt.
#[path = "../../shell/src/node.rs"]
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
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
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

    /// Serves the host socket with `facts` (plus `coreOwner`) and Node's handlers (`wire`), then starts Node with `args`
    /// and watches it: its end is `gone("exited")`, its connection's end `gone("closed")`.
    pub(crate) fn start(self, args: &[String], mut facts: Value) -> std::io::Result<()> {
        let Self {
            program,
            entry,
            socket,
            token,
            listener,
            core_owner,
        } = self;
        facts["coreOwner"] = Value::String(core_owner);
        host::serve(
            listener,
            token.clone(),
            facts,
            host::Handlers {
                request: wire::request,
                event: wire::event,
                closed: || gone("closed", None),
            },
        );
        process::spawn(&program, &entry, args, &socket, &token)?;
        process::watch(|code| gone("exited", code));
        Ok(())
    }
}

impl EventSink {
    /// Node's host socket: `host::event`/`host::event_bin`, which drop the event before Node connected. The router's
    /// fallback for every event it has no native handler for.
    pub(crate) const HOST: Self = Self {
        name: "host",
        event: host::event,
        event_bin: host::event_bin,
    };
}

fn host_request(method: &str, params: Value, bin: Option<&[u8]>, answer: Answer) -> u64 {
    host::request(method, params, bin, answer)
}

fn host_on_cancel(id: u64, f: Box<dyn FnOnce() + Send>) {
    host::on_cancel(id, f);
}

impl RequestSink {
    /// Node's host socket: `host::request`/`request_blocking`/`cancel_request`/`on_cancel`/`forget_cancel`, which
    /// answer `gone` (id 0) before Node connected. The router's fallback for every method it does not answer.
    pub(crate) const HOST: Self = Self {
        name: "host",
        request: host_request,
        request_blocking: host::request_blocking,
        cancel_request: host::cancel_request,
        on_cancel: host_on_cancel,
        forget_cancel: host::forget_cancel,
    };
}

/// Runs `f` when Node cancels its request `id` (through the installed `RequestSink`, whose `on_cancel` is the host's).
pub(crate) fn on_cancel(id: u64, f: impl FnOnce() + Send + 'static) {
    (native_sink::requests().on_cancel)(id, Box::new(f));
}

/// Drops the cancel handler of Node's request `id` once it is answered.
pub(crate) fn forget_cancel(id: u64) {
    (native_sink::requests().forget_cancel)(id);
}

/// Ends Node: waits `grace` for an accepted exit (stdin kept open while the exit receipt is pending), else closes its
/// stdin and kills it at the deadline.
pub(crate) fn stop(grace: Duration) {
    process::stop(grace);
}

/// Tells Node a termination signal asked for the quit (`app.quitAsked`, approved, `signal` as its asker), so it logs
/// the asker before the quit chain runs.
#[cfg(unix)]
pub(crate) fn signal_quit_asked(signal: &'static str) {
    native_sink::emit(
        "app.quitAsked",
        json!({"asker": "signal", "ask": {"detail": signal}, "approved": true}),
    );
}

/// Node is gone: `via` says how the shell learned it (`exited`: its process ended, `closed`: its connection did). The
/// app's own quit ignores it; otherwise the shell ends with Node's failure code (1 when it had none).
pub(crate) fn gone(via: &str, code: Option<i32>) {
    crate::sessions::protocol::disconnected();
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
                as fn(&str, Value, Duration) -> Result<Value, shell_core::wire::WireError>
        ));
        assert!(std::ptr::fn_addr_eq(
            sink.cancel_request,
            host::cancel_request as fn(u64)
        ));
        assert!(std::ptr::fn_addr_eq(
            sink.forget_cancel,
            host::forget_cancel as fn(u64)
        ));
    }

    #[test]
    fn an_unasked_end_of_node_is_a_failure() {
        assert_eq!(failure_code(Some(3)), 3);
        assert_eq!(failure_code(Some(0)), 1);
        assert_eq!(failure_code(None), 1);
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
