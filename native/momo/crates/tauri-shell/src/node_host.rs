//! The Node host (`out/main/index.js` under the pinned Node), all of what the shell does for it in one place (H final,
//! docs/rust-node-removal.md §3): its launch inputs, the host socket and its token, main's core-owner socket
//! (`core_owner`, `facts.coreOwner`), Node's request and event handlers (`wire`), the spawn, the watch, the stop, the
//! loss and the signal's `app.quitAsked`. The cores themselves are `crate::cores`, apart from Node. The rest of the
//! shell reaches Node only through this module, never `crate::host` itself: every event the native services send Node
//! (`wc.event`, `win.state`, `ipc.send`, …) leaves through `emit`/`emit_bin`, and every request to Node (`request`,
//! `request_blocking`, `cancel_request`) and every cancel Node sends (`on_cancel`, `forget_cancel`) goes through the
//! entries below, with `Call` the one request type. `emit`/`emit_bin` write to an `EventSink`, `EventSink::HOST`
//! (`host::event`/`host::event_bin`) unless `set_event_sink` installed another before the first event, so the last
//! H-final unit swaps that one sink for the native one and deletes this module's Node side rather than lines spread
//! through startup, the services and exit.
//!
//! The order is the one the shell had: the entry is checked before Tauri builds (a missing main bundle is a startup
//! error, not a window), the host and core-owner sockets are bound before `setup` (so their names never change after
//! the facts are sent), and Node is spawned last in `setup`, after every native service it may ask for exists.

use crate::{host, lifecycle, log};
use serde_json::{Value, json};
use shell_core::conn;
use shell_core::wire::WireError;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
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

/// Where `emit`/`emit_bin` write: Node's host socket (`HOST`) until the native one replaces it. Plain function
/// pointers, so an event costs what the direct `host::event` call did and keeps its order (one thread's events reach
/// the sink in the order they were emitted; the sink keeps that order on the wire).
#[derive(Clone, Copy)]
pub(crate) struct EventSink {
    /// What the sink is, for the log line and tests (`host` for Node's).
    pub(crate) name: &'static str,
    pub(crate) event: fn(&str, Value),
    pub(crate) event_bin: fn(&str, Value, &[u8]),
}

impl EventSink {
    /// Node's host socket: `host::event`/`host::event_bin`, which drop the event before Node connected.
    pub(crate) const HOST: Self = Self {
        name: "host",
        event: host::event,
        event_bin: host::event_bin,
    };
}

static EVENT_SINK: OnceLock<EventSink> = OnceLock::new();

/// Installs the sink every later `emit`/`emit_bin` writes to. Once only, and only before the first event (which fixes
/// `EventSink::HOST`): otherwise it is handed back unchanged.
#[allow(dead_code)] // The native sink's seam: the last H-final unit is its first caller.
pub(crate) fn set_event_sink(sink: EventSink) -> Result<(), EventSink> {
    EVENT_SINK.set(sink)?;
    log::log("node_host.eventSink", json!({"sink": sink.name}));
    Ok(())
}

/// The installed sink, `EventSink::HOST` when none was.
fn event_sink() -> &'static EventSink {
    sink_in(&EVENT_SINK)
}

fn sink_in(cell: &OnceLock<EventSink>) -> &EventSink {
    cell.get_or_init(|| EventSink::HOST)
}

/// Sends Node an event (no answer): the shell's one event exit, through the installed `EventSink`. Node's host sink
/// drops it before Node connected.
pub(crate) fn emit(name: &str, data: Value) {
    (event_sink().event)(name, data);
}

/// `emit` with a binary payload after the JSON (e.g. `net.chunk`).
pub(crate) fn emit_bin(name: &str, data: Value, bin: &[u8]) {
    (event_sink().event_bin)(name, data, bin);
}

/// A request to Node (`host::request`); `callback` runs once with its answer, at once with `gone` before Node
/// connected (id 0 then). Returns the id `cancel_request` takes.
pub(crate) fn request(
    method: &str,
    params: Value,
    bin: Option<&[u8]>,
    callback: impl FnOnce(Result<Value, WireError>, Option<Vec<u8>>) + Send + 'static,
) -> u64 {
    host::request(method, params, bin, callback)
}

/// Stops waiting for request `id` and tells Node to cancel it (`host::cancel_request`).
pub(crate) fn cancel_request(id: u64) {
    host::cancel_request(id);
}

/// A request to Node answered on this thread within `timeout`, else `Err(timeout)` and cancelled
/// (`host::request_blocking`). Never from the host reader thread.
pub(crate) fn request_blocking(
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, WireError> {
    host::request_blocking(method, params, timeout)
}

/// Runs `f` when Node cancels its request `id` (`host::on_cancel`).
pub(crate) fn on_cancel(id: u64, f: impl FnOnce() + Send + 'static) {
    host::on_cancel(id, f);
}

/// Drops the cancel handler of Node's request `id` once it is answered (`host::forget_cancel`).
pub(crate) fn forget_cancel(id: u64) {
    host::forget_cancel(id);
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
    emit(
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
    use std::cell::RefCell;

    /// One event a sink got: its name, JSON and binary payload.
    type Seen = (String, Value, Option<Vec<u8>>);

    thread_local! {
        static SEEN: RefCell<Vec<Seen>> = const { RefCell::new(Vec::new()) };
    }

    fn record(name: &str, data: Value) {
        SEEN.with(|s| s.borrow_mut().push((name.into(), data, None)));
    }

    fn record_bin(name: &str, data: Value, bin: &[u8]) {
        SEEN.with(|s| s.borrow_mut().push((name.into(), data, Some(bin.to_vec()))));
    }

    const RECORDER: EventSink = EventSink {
        name: "recorder",
        event: record,
        event_bin: record_bin,
    };

    #[test]
    fn without_an_installed_sink_events_go_to_nodes_host() {
        let cell = OnceLock::new();
        assert_eq!(sink_in(&cell).name, "host");
        // The first event fixed the sink: a later one is refused and handed back.
        assert_eq!(cell.set(RECORDER).unwrap_err().name, "recorder");
        assert_eq!(sink_in(&cell).name, "host");
    }

    #[test]
    fn an_installed_sink_gets_every_event_unchanged_and_in_order() {
        let cell = OnceLock::new();
        assert!(cell.set(RECORDER).is_ok());
        let sink = sink_in(&cell);
        assert_eq!(sink.name, "recorder");
        (sink.event)("wc.event", json!({"wcId": 3, "name": "focus", "args": []}));
        (sink.event_bin)("net.chunk", json!({"reqId": "r1"}), &[0, 255, 7]);
        (sink.event)("win.state", json!({"winId": 1}));
        let seen = SEEN.with(|s| s.take());
        assert_eq!(
            seen,
            vec![
                (
                    "wc.event".to_string(),
                    json!({"wcId": 3, "name": "focus", "args": []}),
                    None
                ),
                (
                    "net.chunk".to_string(),
                    json!({"reqId": "r1"}),
                    Some(vec![0, 255, 7])
                ),
                ("win.state".to_string(), json!({"winId": 1}), None),
            ]
        );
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
