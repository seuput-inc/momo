//! The shell's outbound bus (H final, docs/rust-node-removal.md §3): every event a native service sends (`emit`,
//! `emit_bin`: `wc.event`, `win.state`, `ipc.send`, `net.chunk`, …) and every request it makes (`request`,
//! `request_blocking`, `cancel_request`: `app.quitHook`, `tray.update`, `ipc.invoke`, …) leaves through this module,
//! never through `node_host` or `crate::host`. They write to the installed `EventSink`/`RequestSink` (plain function
//! pointers in a once-only `OnceLock`, so a call costs what the direct `host::*` call did and keeps its wire, ids and
//! order), `EventSink::HOST`/`RequestSink::HOST` (Node's host socket, defined in `node_host`) unless `set_event_sink`/
//! `set_request_sink` installed another before the first event or request. Deleting `node_host` then deletes those two
//! `HOST` values and the fallback below, not a line in the callers.
//!
//! The installed sinks are the native router (`install`, at startup before the first event or request). A method or
//! event with a native handler in `ROUTES` is answered or consumed in Rust; every other one falls through to
//! `RequestSink::HOST`/`EventSink::HOST` unchanged, so Node keeps its wire, ids, order and cancel semantics. `ROUTES`
//! is empty: every outbound method (`app.quitHook`, `tray.update`, `ipc.invoke`, …) and event (`wc.event`,
//! `win.state`, …) still needs Node's state, so moving one here is a later unit's port with its own equivalence test,
//! not a wiring change.
//!
//! Natively answered requests get ids with `NATIVE_ID` set, which Node's host never hands out (its ids count up from
//! 1, 0 meaning `gone`): `cancel_request` drops those (the native handler already answered or owns its cancel) and
//! passes every other id, 0 included, to the host as before. The cancels Node sends of its own requests
//! (`node_host::on_cancel`/`forget_cancel`, through `requests()`) are not methods and always stay with the host.

use crate::log;
use serde_json::{Value, json};
use shell_core::wire::WireError;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

/// Where `emit`/`emit_bin` write. Plain function pointers, so an event keeps its order (one thread's events reach the
/// sink in the order they were emitted; the sink keeps that order on the wire).
#[derive(Clone, Copy)]
pub(crate) struct EventSink {
    /// What the sink is, for the log line and tests (`host` for Node's, `native` for the router).
    pub(crate) name: &'static str,
    pub(crate) event: fn(&str, Value),
    pub(crate) event_bin: fn(&str, Value, &[u8]),
}

static EVENT_SINK: OnceLock<EventSink> = OnceLock::new();

/// Installs the sink every later `emit`/`emit_bin` writes to. Once only, and only before the first event (which fixes
/// `EventSink::HOST`): otherwise it is handed back unchanged.
fn set_event_sink(sink: EventSink) -> Result<(), EventSink> {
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

/// Sends an event (no answer): the shell's one event exit, through the installed `EventSink`. Node's host sink drops
/// it before Node connected.
pub(crate) fn emit(name: &str, data: Value) {
    (event_sink().event)(name, data);
}

/// `emit` with a binary payload after the JSON (e.g. `net.chunk`).
pub(crate) fn emit_bin(name: &str, data: Value, bin: &[u8]) {
    (event_sink().event_bin)(name, data, bin);
}

/// A request's answer handler: runs once with the answer (or `gone`), the binary payload after it when there is one.
pub(crate) type Answer = Box<dyn FnOnce(Result<Value, WireError>, Option<Vec<u8>>) + Send>;

/// Where `request`/`request_blocking`/`cancel_request` go and where `node_host::on_cancel`/`forget_cancel` keep Node's
/// cancels: the `EventSink` pattern for requests. Plain function pointers (the closures boxed once, as `host` stores
/// them anyway), so a request keeps the wire, ids, order and cancel semantics the direct `host::*` calls had.
#[derive(Clone, Copy)]
pub(crate) struct RequestSink {
    /// What the sink is, for the log line and tests (`host` for Node's, `native` for the router).
    pub(crate) name: &'static str,
    pub(crate) request: fn(&str, Value, Option<&[u8]>, Answer) -> u64,
    pub(crate) request_blocking: fn(&str, Value, Duration) -> Result<Value, WireError>,
    pub(crate) cancel_request: fn(u64),
    pub(crate) on_cancel: fn(u64, Box<dyn FnOnce() + Send>),
    pub(crate) forget_cancel: fn(u64),
}

static REQUEST_SINK: OnceLock<RequestSink> = OnceLock::new();

/// Installs the sink every later request and cancel goes through. Once only, and only before the first of them (which
/// fixes `RequestSink::HOST`): otherwise it is handed back unchanged.
fn set_request_sink(sink: RequestSink) -> Result<(), RequestSink> {
    REQUEST_SINK.set(sink)?;
    log::log("node_host.requestSink", json!({"sink": sink.name}));
    Ok(())
}

/// The installed request sink, `RequestSink::HOST` when none was. `node_host::on_cancel`/`forget_cancel` go through it.
pub(crate) fn requests() -> &'static RequestSink {
    request_sink_in(&REQUEST_SINK)
}

fn request_sink_in(cell: &OnceLock<RequestSink>) -> &RequestSink {
    cell.get_or_init(|| RequestSink::HOST)
}

/// A request through the installed `RequestSink`; `callback` runs once with its answer, at once with `gone` before
/// Node connected (id 0 then). Returns the id `cancel_request` takes.
pub(crate) fn request(
    method: &str,
    params: Value,
    bin: Option<&[u8]>,
    callback: impl FnOnce(Result<Value, WireError>, Option<Vec<u8>>) + Send + 'static,
) -> u64 {
    (requests().request)(method, params, bin, Box::new(callback))
}

/// Stops waiting for request `id` and tells its answerer to cancel it.
pub(crate) fn cancel_request(id: u64) {
    (requests().cancel_request)(id);
}

/// A request answered on this thread within `timeout`, else `Err(timeout)` and cancelled. Never from the host reader
/// thread.
pub(crate) fn request_blocking(
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, WireError> {
    (requests().request_blocking)(method, params, timeout)
}

/// A native method: answers `answer` exactly once, the binary payload after the JSON when there is one.
pub(crate) type NativeRequest = fn(Value, Option<&[u8]>, Answer);
/// A native event handler: consumes the event in place of Node.
pub(crate) type NativeEvent = fn(Value, Option<&[u8]>);

/// The methods and events the shell handles itself, by name.
pub(crate) struct Routes {
    pub(crate) requests: &'static [(&'static str, NativeRequest)],
    pub(crate) events: &'static [(&'static str, NativeEvent)],
}

impl Routes {
    fn request(&self, method: &str) -> Option<NativeRequest> {
        self.requests
            .iter()
            .find(|(name, _)| *name == method)
            .map(|(_, f)| *f)
    }

    fn event(&self, name: &str) -> Option<NativeEvent> {
        self.events
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, f)| *f)
    }
}

/// Nothing is native yet: everything goes to Node's host.
const ROUTES: Routes = Routes {
    requests: &[],
    events: &[],
};

/// The bit every natively answered request's id carries; Node's host ids never reach it.
const NATIVE_ID: u64 = 1 << 63;
static NEXT_NATIVE_ID: AtomicU64 = AtomicU64::new(1);

fn native_id() -> u64 {
    NATIVE_ID | NEXT_NATIVE_ID.fetch_add(1, Ordering::Relaxed)
}

fn route_request_in(
    routes: &Routes,
    fallback: &RequestSink,
    method: &str,
    params: Value,
    bin: Option<&[u8]>,
    answer: Answer,
) -> u64 {
    match routes.request(method) {
        Some(handler) => {
            let id = native_id();
            handler(params, bin, answer);
            id
        }
        None => (fallback.request)(method, params, bin, answer),
    }
}

fn route_request_blocking_in(
    routes: &Routes,
    fallback: &RequestSink,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, WireError> {
    let Some(handler) = routes.request(method) else {
        return (fallback.request_blocking)(method, params, timeout);
    };
    let (tx, rx) = mpsc::channel();
    handler(
        params,
        None,
        Box::new(move |result, _| {
            let _ = tx.send(result);
        }),
    );
    rx.recv_timeout(timeout).unwrap_or_else(|_| {
        Err(WireError::new(
            "timeout",
            format!("{method} was not answered"),
        ))
    })
}

fn route_cancel_in(fallback: &RequestSink, id: u64) {
    if id & NATIVE_ID == 0 {
        (fallback.cancel_request)(id);
    }
}

fn route_event_in(
    routes: &Routes,
    fallback: &EventSink,
    name: &str,
    data: Value,
    bin: Option<&[u8]>,
) {
    match (routes.event(name), bin) {
        (Some(handler), bin) => handler(data, bin),
        (None, None) => (fallback.event)(name, data),
        (None, Some(bin)) => (fallback.event_bin)(name, data, bin),
    }
}

fn routed_request(method: &str, params: Value, bin: Option<&[u8]>, answer: Answer) -> u64 {
    route_request_in(&ROUTES, &RequestSink::HOST, method, params, bin, answer)
}

fn routed_request_blocking(
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, WireError> {
    route_request_blocking_in(&ROUTES, &RequestSink::HOST, method, params, timeout)
}

fn routed_cancel_request(id: u64) {
    route_cancel_in(&RequestSink::HOST, id);
}

fn routed_event(name: &str, data: Value) {
    route_event_in(&ROUTES, &EventSink::HOST, name, data, None);
}

fn routed_event_bin(name: &str, data: Value, bin: &[u8]) {
    route_event_in(&ROUTES, &EventSink::HOST, name, data, Some(bin));
}

/// The router as a request sink: `ROUTES`' methods in Rust, the rest (and Node's own cancels) through the host.
const REQUESTS: RequestSink = RequestSink {
    name: "native",
    request: routed_request,
    request_blocking: routed_request_blocking,
    cancel_request: routed_cancel_request,
    on_cancel: RequestSink::HOST.on_cancel,
    forget_cancel: RequestSink::HOST.forget_cancel,
};

/// The router as an event sink: `ROUTES`' events in Rust, the rest to the host.
const EVENTS: EventSink = EventSink {
    name: "native",
    event: routed_event,
    event_bin: routed_event_bin,
};

/// Installs the router as the request and event sink. Called once at startup, before any event or request; a sink
/// already fixed (`HOST` after an early event) is kept and logged, which only means nothing is routed natively.
pub(crate) fn install() {
    if let Err(kept) = set_request_sink(REQUESTS) {
        log::log(
            "native_sink.kept",
            json!({"kind": "request", "sink": kept.name}),
        );
    }
    if let Err(kept) = set_event_sink(EVENTS) {
        log::log(
            "native_sink.kept",
            json!({"kind": "event", "sink": kept.name}),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// What reached the fallback (`HOST` stand-in) or a native handler, in order.
    #[derive(Debug, PartialEq)]
    enum Seen {
        HostRequest(String, Value, Option<Vec<u8>>),
        HostBlocking(String, Value),
        HostCancel(u64),
        HostEvent(String, Value, Option<Vec<u8>>),
        NativeRequest(Value, Option<Vec<u8>>),
        NativeEvent(Value, Option<Vec<u8>>),
    }

    thread_local! {
        static SEEN: RefCell<Vec<Seen>> = const { RefCell::new(Vec::new()) };
    }

    fn see(seen: Seen) {
        SEEN.with(|s| s.borrow_mut().push(seen));
    }

    fn host_request(method: &str, params: Value, bin: Option<&[u8]>, answer: Answer) -> u64 {
        see(Seen::HostRequest(
            method.into(),
            params,
            bin.map(<[u8]>::to_vec),
        ));
        answer(Ok(json!({"from": "host"})), None);
        5
    }

    fn host_blocking(method: &str, params: Value, _: Duration) -> Result<Value, WireError> {
        see(Seen::HostBlocking(method.into(), params));
        Ok(json!({"from": "host"}))
    }

    fn host_event(name: &str, data: Value) {
        see(Seen::HostEvent(name.into(), data, None));
    }

    fn host_event_bin(name: &str, data: Value, bin: &[u8]) {
        see(Seen::HostEvent(name.into(), data, Some(bin.to_vec())));
    }

    const HOST_REQUESTS: RequestSink = RequestSink {
        name: "host",
        request: host_request,
        request_blocking: host_blocking,
        cancel_request: |id| see(Seen::HostCancel(id)),
        on_cancel: |_, _| {},
        forget_cancel: |_| {},
    };

    const HOST_EVENTS: EventSink = EventSink {
        name: "host",
        event: host_event,
        event_bin: host_event_bin,
    };

    fn native_ping(params: Value, bin: Option<&[u8]>, answer: Answer) {
        see(Seen::NativeRequest(params.clone(), bin.map(<[u8]>::to_vec)));
        answer(Ok(json!({"pong": params})), Some(vec![4]));
    }

    fn native_never_answers(_: Value, _: Option<&[u8]>, answer: Answer) {
        drop(answer);
    }

    fn native_tick(data: Value, bin: Option<&[u8]>) {
        see(Seen::NativeEvent(data, bin.map(<[u8]>::to_vec)));
    }

    const TEST_ROUTES: Routes = Routes {
        requests: &[
            ("native.ping", native_ping),
            ("native.silent", native_never_answers),
        ],
        events: &[("native.tick", native_tick)],
    };

    fn take() -> Vec<Seen> {
        SEEN.with(|s| s.take())
    }

    #[test]
    fn a_native_method_is_answered_in_rust_and_never_reaches_the_host() {
        let (tx, rx) = mpsc::channel();
        let id = route_request_in(
            &TEST_ROUTES,
            &HOST_REQUESTS,
            "native.ping",
            json!(1),
            Some(&[2]),
            Box::new(move |result, bin| {
                let _ = tx.send((result.map_err(|e| e.code), bin));
            }),
        );
        assert_ne!(id & NATIVE_ID, 0);
        assert_eq!(
            rx.try_recv().unwrap(),
            (Ok(json!({"pong": 1})), Some(vec![4]))
        );
        // Its cancel stays native too: the host never sees an id it did not hand out.
        route_cancel_in(&HOST_REQUESTS, id);
        let blocking = route_request_blocking_in(
            &TEST_ROUTES,
            &HOST_REQUESTS,
            "native.ping",
            json!(2),
            Duration::from_secs(1),
        );
        assert_eq!(blocking.unwrap(), json!({"pong": 2}));
        assert_eq!(
            take(),
            vec![
                Seen::NativeRequest(json!(1), Some(vec![2])),
                Seen::NativeRequest(json!(2), None),
            ]
        );
    }

    #[test]
    fn an_unanswered_native_blocking_request_times_out() {
        let result = route_request_blocking_in(
            &TEST_ROUTES,
            &HOST_REQUESTS,
            "native.silent",
            json!({}),
            Duration::from_millis(10),
        );
        assert_eq!(result.unwrap_err().code, "timeout");
        assert!(take().is_empty());
    }

    #[test]
    fn an_unrouted_method_falls_through_to_the_host_unchanged() {
        let (tx, rx) = mpsc::channel();
        let id = route_request_in(
            &TEST_ROUTES,
            &HOST_REQUESTS,
            "app.quitHook",
            json!({"phase": "before"}),
            Some(&[1, 2]),
            Box::new(move |result, _| {
                let _ = tx.send(result.map_err(|e| e.code));
            }),
        );
        assert_eq!(id, 5);
        assert_eq!(rx.try_recv().unwrap(), Ok(json!({"from": "host"})));
        let blocking = route_request_blocking_in(
            &TEST_ROUTES,
            &HOST_REQUESTS,
            "tray.update",
            json!({"n": 1}),
            Duration::from_secs(1),
        );
        assert_eq!(blocking.unwrap(), json!({"from": "host"}));
        route_cancel_in(&HOST_REQUESTS, id);
        // The host's `gone` id 0 still reaches it, as the direct call did.
        route_cancel_in(&HOST_REQUESTS, 0);
        assert_eq!(
            take(),
            vec![
                Seen::HostRequest(
                    "app.quitHook".into(),
                    json!({"phase": "before"}),
                    Some(vec![1, 2])
                ),
                Seen::HostBlocking("tray.update".into(), json!({"n": 1})),
                Seen::HostCancel(5),
                Seen::HostCancel(0),
            ]
        );
    }

    #[test]
    fn native_events_stay_in_rust_and_the_rest_reach_the_host_in_order() {
        route_event_in(
            &TEST_ROUTES,
            &HOST_EVENTS,
            "wc.event",
            json!({"wcId": 3}),
            None,
        );
        route_event_in(&TEST_ROUTES, &HOST_EVENTS, "native.tick", json!(1), None);
        route_event_in(
            &TEST_ROUTES,
            &HOST_EVENTS,
            "net.chunk",
            json!({"reqId": "r"}),
            Some(&[0, 255]),
        );
        route_event_in(
            &TEST_ROUTES,
            &HOST_EVENTS,
            "native.tick",
            json!(2),
            Some(&[9]),
        );
        route_event_in(
            &TEST_ROUTES,
            &HOST_EVENTS,
            "win.state",
            json!({"winId": 1}),
            None,
        );
        assert_eq!(
            take(),
            vec![
                Seen::HostEvent("wc.event".into(), json!({"wcId": 3}), None),
                Seen::NativeEvent(json!(1), None),
                Seen::HostEvent(
                    "net.chunk".into(),
                    json!({"reqId": "r"}),
                    Some(vec![0, 255])
                ),
                Seen::NativeEvent(json!(2), Some(vec![9])),
                Seen::HostEvent("win.state".into(), json!({"winId": 1}), None),
            ]
        );
    }

    #[test]
    fn the_installed_router_routes_nothing_natively_yet() {
        assert!(ROUTES.requests.is_empty());
        assert!(ROUTES.events.is_empty());
        assert_eq!(REQUESTS.name, "native");
        assert_eq!(EVENTS.name, "native");
        // Node's own cancels are not methods: they stay the host's exactly.
        assert!(std::ptr::fn_addr_eq(
            REQUESTS.on_cancel,
            RequestSink::HOST.on_cancel
        ));
        assert!(std::ptr::fn_addr_eq(
            REQUESTS.forget_cancel,
            RequestSink::HOST.forget_cancel
        ));
    }

    #[test]
    fn native_ids_never_collide_with_the_hosts() {
        let a = native_id();
        let b = native_id();
        assert_ne!(a, b);
        assert_ne!(a & NATIVE_ID, 0);
        assert_ne!(b & NATIVE_ID, 0);
    }
}

/// The sinks themselves: the default, the once-only install and the unchanged pass-through (moved from `node_host`).
#[cfg(test)]
mod sink_tests {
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
            RequestSink::HOST.request_blocking
        ));
        assert!(std::ptr::fn_addr_eq(
            sink.cancel_request,
            RequestSink::HOST.cancel_request
        ));
        assert!(std::ptr::fn_addr_eq(
            sink.forget_cancel,
            RequestSink::HOST.forget_cancel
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
}
