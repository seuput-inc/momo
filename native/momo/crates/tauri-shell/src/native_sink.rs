//! The native router (H final, docs/rust-node-removal.md §3): the `RequestSink` and `EventSink` the shell installs at
//! startup (`install`, before the first event or request). A method or event with a native handler in `ROUTES` is
//! answered or consumed in Rust; every other one falls through to `RequestSink::HOST`/`EventSink::HOST` unchanged, so
//! Node keeps its wire, ids, order and cancel semantics. `ROUTES` is empty: every outbound method (`app.quitHook`,
//! `tray.update`, `ipc.invoke`, …) and event (`wc.event`, `win.state`, …) still needs Node's state, so moving one here
//! is a later unit's port with its own equivalence test, not a wiring change.
//!
//! Natively answered requests get ids with `NATIVE_ID` set, which Node's host never hands out (its ids count up from
//! 1, 0 meaning `gone`): `cancel_request` drops those (the native handler already answered or owns its cancel) and
//! passes every other id, 0 included, to the host as before. The cancels Node sends of its own requests
//! (`on_cancel`/`forget_cancel`) are not methods and always stay with the host.

use crate::log;
use crate::node_host::{self, Answer, EventSink, RequestSink};
use serde_json::{Value, json};
use shell_core::wire::WireError;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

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

fn request(method: &str, params: Value, bin: Option<&[u8]>, answer: Answer) -> u64 {
    route_request_in(&ROUTES, &RequestSink::HOST, method, params, bin, answer)
}

fn request_blocking(method: &str, params: Value, timeout: Duration) -> Result<Value, WireError> {
    route_request_blocking_in(&ROUTES, &RequestSink::HOST, method, params, timeout)
}

fn cancel_request(id: u64) {
    route_cancel_in(&RequestSink::HOST, id);
}

fn event(name: &str, data: Value) {
    route_event_in(&ROUTES, &EventSink::HOST, name, data, None);
}

fn event_bin(name: &str, data: Value, bin: &[u8]) {
    route_event_in(&ROUTES, &EventSink::HOST, name, data, Some(bin));
}

/// The router as a request sink: `ROUTES`' methods in Rust, the rest (and Node's own cancels) through the host.
const REQUESTS: RequestSink = RequestSink {
    name: "native",
    request,
    request_blocking,
    cancel_request,
    on_cancel: RequestSink::HOST.on_cancel,
    forget_cancel: RequestSink::HOST.forget_cancel,
};

/// The router as an event sink: `ROUTES`' events in Rust, the rest to the host.
const EVENTS: EventSink = EventSink {
    name: "native",
    event,
    event_bin,
};

/// Installs the router as the request and event sink. Called once at startup, before any event or request; a sink
/// already fixed (`HOST` after an early event) is kept and logged, which only means nothing is routed natively.
pub(crate) fn install() {
    if let Err(kept) = node_host::set_request_sink(REQUESTS) {
        log::log(
            "native_sink.kept",
            json!({"kind": "request", "sink": kept.name}),
        );
    }
    if let Err(kept) = node_host::set_event_sink(EVENTS) {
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
