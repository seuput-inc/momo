//! The Node host (`out/main/index.js` under the pinned Node), all of what the shell does for it in one place (H final,
//! docs/rust-node-removal.md §3): its launch inputs, the host socket and its token, main's core-owner socket
//! (`core_owner`, `facts.coreOwner`), Node's request and event handlers (`wire`), the spawn, the watch, the stop, the
//! loss and the signal's `app.quitAsked`. The cores themselves are `crate::cores`, apart from Node. The rest of the
//! shell reaches Node only through this module, never `crate::host` itself: every event the native services send Node
//! (`wc.event`, `win.state`, `ipc.send`, …) leaves through `emit`/`emit_bin`, and every request to Node (`request`,
//! `request_blocking`, `cancel_request`) and every cancel Node sends (`on_cancel`, `forget_cancel`) goes through the
//! entries below, with `Call` the one request type. `emit`/`emit_bin` write to an `EventSink`, `EventSink::HOST`
//! (`host::event`/`host::event_bin`) unless `set_event_sink` installed another before the first event; the requests
//! and cancels go through a `RequestSink`, `RequestSink::HOST` (`host::request`, …) unless `set_request_sink`
//! installed another before the first of them. So the last H-final unit swaps those two sinks for native ones and
//! deletes this module's Node side rather than lines spread through startup, the services and exit.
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

/// A request's answer handler: runs once with Node's answer (or `gone`), the binary payload after it when there is one.
pub(crate) type Answer = Box<dyn FnOnce(Result<Value, WireError>, Option<Vec<u8>>) + Send>;

/// Where `request`/`request_blocking`/`cancel_request` go and where `on_cancel`/`forget_cancel` keep Node's cancels:
/// Node's host socket (`HOST`) until the native responder replaces it, the `EventSink` pattern for requests. Plain
/// function pointers (the closures boxed once, as `host` stores them anyway), so a request keeps the wire, ids, order
/// and cancel semantics the direct `host::*` calls had.
#[derive(Clone, Copy)]
pub(crate) struct RequestSink {
    /// What the sink is, for the log line and tests (`host` for Node's).
    pub(crate) name: &'static str,
    pub(crate) request: fn(&str, Value, Option<&[u8]>, Answer) -> u64,
    pub(crate) request_blocking: fn(&str, Value, Duration) -> Result<Value, WireError>,
    pub(crate) cancel_request: fn(u64),
    pub(crate) on_cancel: fn(u64, Box<dyn FnOnce() + Send>),
    pub(crate) forget_cancel: fn(u64),
}

fn host_request(method: &str, params: Value, bin: Option<&[u8]>, answer: Answer) -> u64 {
    host::request(method, params, bin, answer)
}

fn host_on_cancel(id: u64, f: Box<dyn FnOnce() + Send>) {
    host::on_cancel(id, f);
}

impl RequestSink {
    /// Node's host socket: `host::request`/`request_blocking`/`cancel_request`/`on_cancel`/`forget_cancel`, which
    /// answer `gone` (id 0) before Node connected.
    pub(crate) const HOST: Self = Self {
        name: "host",
        request: host_request,
        request_blocking: host::request_blocking,
        cancel_request: host::cancel_request,
        on_cancel: host_on_cancel,
        forget_cancel: host::forget_cancel,
    };
}

static REQUEST_SINK: OnceLock<RequestSink> = OnceLock::new();

/// Installs the sink every later request and cancel goes through. Once only, and only before the first of them (which
/// fixes `RequestSink::HOST`): otherwise it is handed back unchanged.
#[allow(dead_code)] // The native responder's seam: the last H-final unit is its first caller.
pub(crate) fn set_request_sink(sink: RequestSink) -> Result<(), RequestSink> {
    REQUEST_SINK.set(sink)?;
    log::log("node_host.requestSink", json!({"sink": sink.name}));
    Ok(())
}

/// The installed request sink, `RequestSink::HOST` when none was.
fn request_sink() -> &'static RequestSink {
    request_sink_in(&REQUEST_SINK)
}

fn request_sink_in(cell: &OnceLock<RequestSink>) -> &RequestSink {
    cell.get_or_init(|| RequestSink::HOST)
}

/// A request to Node through the installed `RequestSink`; `callback` runs once with its answer, at once with `gone`
/// before Node connected (id 0 then). Returns the id `cancel_request` takes.
pub(crate) fn request(
    method: &str,
    params: Value,
    bin: Option<&[u8]>,
    callback: impl FnOnce(Result<Value, WireError>, Option<Vec<u8>>) + Send + 'static,
) -> u64 {
    (request_sink().request)(method, params, bin, Box::new(callback))
}

/// Stops waiting for request `id` and tells Node to cancel it.
pub(crate) fn cancel_request(id: u64) {
    (request_sink().cancel_request)(id);
}

/// A request to Node answered on this thread within `timeout`, else `Err(timeout)` and cancelled. Never from the host
/// reader thread.
pub(crate) fn request_blocking(
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, WireError> {
    (request_sink().request_blocking)(method, params, timeout)
}

/// Runs `f` when Node cancels its request `id`.
pub(crate) fn on_cancel(id: u64, f: impl FnOnce() + Send + 'static) {
    (request_sink().on_cancel)(id, Box::new(f));
}

/// Drops the cancel handler of Node's request `id` once it is answered.
pub(crate) fn forget_cancel(id: u64) {
    (request_sink().forget_cancel)(id);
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

    /// What a request sink was asked, in order.
    #[derive(Debug, PartialEq)]
    enum Asked {
        Request(String, Value, Option<Vec<u8>>),
        Blocking(String, Value, Duration),
        Cancel(u64),
        OnCancel(u64),
        Forget(u64),
    }

    thread_local! {
        static ASKED: RefCell<Vec<Asked>> = const { RefCell::new(Vec::new()) };
    }

    fn ask(asked: Asked) {
        ASKED.with(|a| a.borrow_mut().push(asked));
    }

    fn fake_request(method: &str, params: Value, bin: Option<&[u8]>, answer: Answer) -> u64 {
        ask(Asked::Request(
            method.into(),
            params,
            bin.map(<[u8]>::to_vec),
        ));
        answer(Ok(json!({"answered": method})), Some(vec![9]));
        7
    }

    fn fake_request_blocking(
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, WireError> {
        ask(Asked::Blocking(method.into(), params, timeout));
        Err(WireError::new("timeout", "not answered"))
    }

    fn fake_on_cancel(id: u64, f: Box<dyn FnOnce() + Send>) {
        ask(Asked::OnCancel(id));
        f();
    }

    const RESPONDER: RequestSink = RequestSink {
        name: "responder",
        request: fake_request,
        request_blocking: fake_request_blocking,
        cancel_request: |id| ask(Asked::Cancel(id)),
        on_cancel: fake_on_cancel,
        forget_cancel: |id| ask(Asked::Forget(id)),
    };

    #[test]
    fn without_an_installed_request_sink_requests_go_to_nodes_host() {
        let cell = OnceLock::new();
        let sink = request_sink_in(&cell);
        assert_eq!(sink.name, "host");
        assert!(std::ptr::fn_addr_eq(
            sink.request_blocking,
            host::request_blocking as fn(&str, Value, Duration) -> Result<Value, WireError>
        ));
        assert!(std::ptr::fn_addr_eq(
            sink.cancel_request,
            host::cancel_request as fn(u64)
        ));
        assert!(std::ptr::fn_addr_eq(
            sink.forget_cancel,
            host::forget_cancel as fn(u64)
        ));
        // The first request fixed the sink: a later one is refused and handed back.
        assert_eq!(cell.set(RESPONDER).unwrap_err().name, "responder");
        assert_eq!(request_sink_in(&cell).name, "host");
    }

    #[test]
    fn an_installed_request_sink_gets_every_request_and_cancel_unchanged_and_in_order() {
        let cell = OnceLock::new();
        assert!(cell.set(RESPONDER).is_ok());
        let sink = request_sink_in(&cell);
        assert_eq!(sink.name, "responder");

        let (tx, rx) = std::sync::mpsc::channel();
        let id = (sink.request)(
            "app.quitHook",
            json!({"phase": "before"}),
            Some(&[1, 2]),
            Box::new(move |result, bin| {
                let _ = tx.send((result.map_err(|e| e.code), bin));
            }),
        );
        assert_eq!(id, 7);
        assert_eq!(
            rx.try_recv().unwrap(),
            (Ok(json!({"answered": "app.quitHook"})), Some(vec![9]))
        );
        let blocking = (sink.request_blocking)("tray.update", json!({}), Duration::from_secs(3));
        assert_eq!(blocking.unwrap_err().code, "timeout");
        (sink.cancel_request)(id);
        let (cancelled, ran) = std::sync::mpsc::channel();
        (sink.on_cancel)(
            11,
            Box::new(move || {
                let _ = cancelled.send(());
            }),
        );
        assert!(ran.try_recv().is_ok());
        (sink.forget_cancel)(11);

        let asked = ASKED.with(|a| a.take());
        assert_eq!(
            asked,
            vec![
                Asked::Request(
                    "app.quitHook".into(),
                    json!({"phase": "before"}),
                    Some(vec![1, 2])
                ),
                Asked::Blocking("tray.update".into(), json!({}), Duration::from_secs(3)),
                Asked::Cancel(7),
                Asked::OnCancel(11),
                Asked::Forget(11),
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
