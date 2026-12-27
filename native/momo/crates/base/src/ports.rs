//! Ordered requests and state snapshots between the core and a connected owner.
//! A `port` event with an ask id expects `ports.answer`. Notifications omit the id.
//! The sequence on each snapshot prevents delayed answers from replacing newer
//! state. Closing a port fails outstanding requests and resolves `ports.held`.

use crate::relock::Relock;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use tokio::sync::{mpsc, oneshot, watch};

use crate::server::{Call, Events, Fault, Registry, Reply, at_once};

/// Error returned by the port owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortError {
    pub message: String,
    /// The thrown error's `code`, when it had a string one.
    pub code: Option<String>,
}

impl PortError {
    fn closed() -> PortError {
        PortError {
            message: "the port to main closed".into(),
            code: Some("port_closed".into()),
        }
    }
}

impl std::fmt::Display for PortError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<PortError> for Fault {
    fn from(error: PortError) -> Fault {
        Fault::new(
            error.code.unwrap_or_else(|| "port_error".into()),
            error.message,
        )
    }
}

type PortAnswer = (Box<RawValue>, Option<Vec<u8>>);
type Pending = HashMap<u64, oneshot::Sender<Result<PortAnswer, PortError>>>;

/// What the registry holds of a port, whatever its state's type.
trait Sink: Send + Sync {
    fn answer(&self, ask: u64, result: Result<PortAnswer, PortError>);
    fn state(&self, seq: u64, state: &RawValue) -> Result<(), Fault>;
    fn close(&self);
    fn closed(&self) -> watch::Receiver<bool>;
    fn events(&self) -> &Events;
}

static PORTS: LazyLock<Mutex<HashMap<u64, Arc<dyn Sink>>>> = LazyLock::new(Default::default);

fn ports() -> MutexGuard<'static, HashMap<u64, Arc<dyn Sink>>> {
    PORTS.relock()
}

struct Inner<S> {
    pending: Pending,
    state: Arc<S>,
    seq: u64,
    closed: bool,
    /// Every waiter that reads each snapshot the owner pushes, in order (`changes`).
    watchers: Vec<mpsc::UnboundedSender<Arc<S>>>,
}

/// Requests, notifications and the owner's latest state `S`.
pub struct Port<S> {
    id: u64,
    events: Events,
    next_ask: AtomicU64,
    inner: Mutex<Inner<S>>,
    closed: watch::Sender<bool>,
}

#[derive(Serialize)]
struct AskEvent<'a, A: Serialize> {
    port: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    ask: Option<u64>,
    method: &'a str,
    args: &'a A,
}

impl<S: DeserializeOwned + Send + Sync + 'static> Port<S> {
    /// Opens a port with the initial state supplied by its owner.
    ///
    /// Reopening an id on the same connection retires the previous port and
    /// fails its waiters. A retry after a lost answer can therefore recover
    /// without taking an id from a different live connection (#254).
    pub fn open(events: &Events, id: u64, state: S) -> Result<Arc<Port<S>>, Fault> {
        let port = Arc::new(Port {
            id,
            events: events.clone(),
            next_ask: AtomicU64::new(1),
            inner: Mutex::new(Inner {
                pending: HashMap::new(),
                state: Arc::new(state),
                seq: 0,
                closed: false,
                watchers: Vec::new(),
            }),
            closed: watch::channel(false).0,
        });
        let stale = {
            let mut all = ports();
            if all
                .get(&id)
                .is_some_and(|open| open.events().reaches_another(events))
            {
                return Err(Fault::new(
                    "port_taken",
                    format!("port {id} is already open on another connection"),
                ));
            }
            all.insert(id, port.clone())
        };
        // Closed outside the registry's lock: closing removes only its own entry, never the port that replaced it.
        if let Some(stale) = stale {
            stale.close();
        }
        Ok(port)
    }

    /// Whether a later open of the same id took this port's place: what a subsystem tied to this port's end must
    /// then leave alone, because the id now belongs to its successor.
    pub fn is_superseded(&self) -> bool {
        ports().get(&self.id).is_some_and(|open| !self.is(open))
    }

    /// Whether this port is open on the connection `events` sends to: a retry by the same owner.
    pub fn serves(&self, events: &Events) -> bool {
        !self.is_closed() && self.events.same_output(events)
    }

    fn is(&self, sink: &Arc<dyn Sink>) -> bool {
        std::ptr::addr_eq(Arc::as_ptr(sink), std::ptr::from_ref(self))
    }

    /// Opens a port from a request's raw state.
    pub fn open_raw(events: &Events, id: u64, state: &RawValue) -> Result<Arc<Port<S>>, Fault> {
        let state = serde_json::from_str(state.get()).map_err(Fault::invalid_params)?;
        Port::open(events, id, state)
    }

    /// The connection that supplies this service and receives its child-worker launch requests.
    pub fn connection(&self) -> &Events {
        &self.events
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    fn lock(&self) -> MutexGuard<'_, Inner<S>> {
        self.inner.relock()
    }

    /// Most recent snapshot.
    pub fn state(&self) -> Arc<S> {
        self.lock().state.clone()
    }

    /// A local owner already has the snapshot as JSON. Move its fields straight
    /// into the typed state and use the same ordering and observers as ports.push.
    pub fn push_value(&self, seq: u64, state: serde_json::Value) -> Result<(), Fault> {
        self.apply_snapshot(seq, || serde_json::from_value(state))
    }

    fn apply_snapshot(
        &self,
        seq: u64,
        decode: impl FnOnce() -> serde_json::Result<S>,
    ) -> Result<(), Fault> {
        {
            let inner = self.lock();
            if inner.closed || seq <= inner.seq {
                return Ok(());
            }
        }
        // Decoding can read preferences. Never hold the lock over it, and
        // check again in case another revision or a close won in the meantime.
        let state = decode().map_err(|error| {
            Fault::new("invalid_params", format!("port {} state: {error}", self.id))
        })?;
        let mut inner = self.lock();
        if !inner.closed && seq > inner.seq {
            let state = Arc::new(state);
            inner.seq = seq;
            inner.state = state.clone();
            inner
                .watchers
                .retain(|watcher| watcher.send(state.clone()).is_ok());
        }
        Ok(())
    }

    /// Observe even short-lived snapshots in order until the port closes.
    pub fn changes(&self) -> mpsc::UnboundedReceiver<Arc<S>> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut inner = self.lock();
        if !inner.closed {
            inner.watchers.push(tx);
        }
        rx
    }

    /// Main's state now: one ask, answered with the state.
    pub async fn fresh(&self) -> Result<Arc<S>, PortError> {
        self.ask_raw("state", &()).await?;
        Ok(self.state())
    }

    /// Calls `method` on the owner and reads its answer as `T`.
    pub async fn ask<T: DeserializeOwned, A: Serialize>(
        &self,
        method: &str,
        args: &A,
    ) -> Result<T, PortError> {
        let raw = self.ask_raw(method, args).await?;
        serde_json::from_str(raw.get()).map_err(|error| PortError {
            message: format!("{method}: main answered {error}"),
            code: Some("port_answer".into()),
        })
    }

    /// Calls `method` on the owner and hands its answer back unread.
    pub async fn ask_raw<A: Serialize>(
        &self,
        method: &str,
        args: &A,
    ) -> Result<Box<RawValue>, PortError> {
        let (raw, _) = self.ask_raw_bin(method, args, None).await?;
        Ok(raw)
    }

    /// Calls `method` on the owner with an optional `bin` tail and returns the raw JSON answer plus any `bin` tail.
    pub async fn ask_raw_bin<A: Serialize>(
        &self,
        method: &str,
        args: &A,
        bin: Option<Vec<u8>>,
    ) -> Result<PortAnswer, PortError> {
        let ask = self.next_ask.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut inner = self.lock();
            if inner.closed {
                return Err(PortError::closed());
            }
            inner.pending.insert(ask, tx);
        }
        let event = AskEvent {
            port: self.id,
            ask: Some(ask),
            method,
            args,
        };
        match bin {
            Some(bytes) => self.events.send_bin("port", &event, bytes),
            None => self.events.send("port", &event),
        }
        rx.await.unwrap_or_else(|_| Err(PortError::closed()))
    }

    /// Sends a notification without expecting a reply. Ordered with every other frame the core sends.
    pub fn tell<A: Serialize>(&self, method: &str, args: &A) {
        if self.lock().closed {
            return;
        }
        self.events.send(
            "port",
            &AskEvent {
                port: self.id,
                ask: None,
                method,
                args,
            },
        );
    }

    /// Closes the port: every ask still waiting fails, and later ones fail at once.
    pub fn close(&self) {
        Sink::close(self);
    }

    pub fn is_closed(&self) -> bool {
        *self.closed.borrow()
    }

    /// Resolves once the port is closed.
    pub async fn until_closed(&self) {
        let mut closed = self.closed.subscribe();
        let _ = closed.wait_for(|closed| *closed).await;
    }
}

impl<S: DeserializeOwned + Send + Sync + 'static> Sink for Port<S> {
    fn answer(&self, ask: u64, result: Result<PortAnswer, PortError>) {
        let waiter = self.lock().pending.remove(&ask);
        if let Some(waiter) = waiter {
            let _ = waiter.send(result);
        }
    }

    fn state(&self, seq: u64, state: &RawValue) -> Result<(), Fault> {
        self.apply_snapshot(seq, || serde_json::from_str(state.get()))
    }

    fn close(&self) {
        let pending = {
            let mut inner = self.lock();
            inner.closed = true;
            inner.watchers.clear();
            std::mem::take(&mut inner.pending)
        };
        for (_, waiter) in pending {
            let _ = waiter.send(Err(PortError::closed()));
        }
        {
            let mut all = ports();
            if all.get(&self.id).is_some_and(|open| self.is(open)) {
                all.remove(&self.id);
            }
        }
        self.closed.send_replace(true);
    }

    fn closed(&self) -> watch::Receiver<bool> {
        self.closed.subscribe()
    }

    fn events(&self) -> &Events {
        &self.events
    }
}

impl<S> Drop for Port<S> {
    fn drop(&mut self) {
        self.closed.send_replace(true);
    }
}

/// Applies a snapshot as `ports.push` would: what a test of a subsystem uses to simulate the owner.
#[cfg(any(test, feature = "test-support"))]
pub fn apply_state<S: DeserializeOwned + Send + Sync + 'static>(
    port: &Port<S>,
    seq: u64,
    state: &str,
) -> Result<(), Fault> {
    let state = RawValue::from_string(state.to_owned()).map_err(Fault::invalid_params)?;
    Sink::state(port, seq, &state)
}

/// Answers ask `ask` as `ports.answer` would: `Ok(json)` or `Err((message, code))`.
#[cfg(any(test, feature = "test-support"))]
pub fn apply_answer<S: DeserializeOwned + Send + Sync + 'static>(
    port: &Port<S>,
    ask: u64,
    result: Result<&str, (&str, Option<&str>)>,
) {
    apply_answer_bin(port, ask, result.map(|json| (json, None)));
}

/// Test answer payload for [`apply_answer_bin`]: `Ok((json, bin))` or `Err((message, code))`.
#[cfg(any(test, feature = "test-support"))]
pub type TestBinAnswer<'a> = Result<(&'a str, Option<Vec<u8>>), (&'a str, Option<&'a str>)>;

/// Answers ask `ask` with an optional raw `bin` tail as `ports.answer` would.
#[cfg(any(test, feature = "test-support"))]
pub fn apply_answer_bin<S: DeserializeOwned + Send + Sync + 'static>(
    port: &Port<S>,
    ask: u64,
    result: TestBinAnswer<'_>,
) {
    let result = match result {
        Ok((json, bin)) => Ok((
            RawValue::from_string(json.to_owned()).expect("an answer is JSON"),
            bin,
        )),
        Err((message, code)) => Err(PortError {
            message: message.to_owned(),
            code: code.map(str::to_owned),
        }),
    };
    Sink::answer(port, ask, result);
}

/// Apply replies, snapshots and closes synchronously so the next call sees the latest state.
pub fn register(registry: &mut Registry) {
    registry.add("ports.answer", |call| at_once(answer(call)));
    registry.add("ports.push", |call| at_once(push(&call)));
    registry.add("ports.close", |call| at_once(close(&call)));
    registry.add("ports.held", |call| Box::pin(held(call)));
}

/// A disconnected owner cannot send explicit closes. Release all its waiters before teardown.
pub fn close_all(events: &Events) {
    let open: Vec<Arc<dyn Sink>> = ports()
        .values()
        .filter(|port| !port.events().reaches_another(events))
        .cloned()
        .collect();
    for port in open {
        port.close();
    }
}

fn sink(port: u64) -> Option<Arc<dyn Sink>> {
    ports().get(&port).cloned()
}

#[derive(Deserialize)]
struct AnswerParams {
    port: u64,
    ask: u64,
    ok: bool,
    #[serde(default)]
    value: Option<Box<RawValue>>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    seq: Option<u64>,
    #[serde(default)]
    state: Option<Box<RawValue>>,
}

fn answer(call: Call) -> Result<Reply, Fault> {
    let params: AnswerParams = call.params()?;
    let Some(port) = sink(params.port) else {
        return Reply::json(&());
    };
    // The state first: the step the answer wakes reads it.
    if let (Some(seq), Some(state)) = (params.seq, params.state.as_deref()) {
        port.state(seq, state)?;
    }
    let result = if params.ok {
        Ok((
            params
                .value
                .unwrap_or_else(|| RawValue::from_string("null".into()).expect("null is JSON")),
            call.bin,
        ))
    } else {
        Err(PortError {
            message: params.message.unwrap_or_default(),
            code: params.code,
        })
    };
    port.answer(params.ask, result);
    Reply::json(&())
}

#[derive(Deserialize)]
struct PushParams {
    port: u64,
    seq: u64,
    state: Box<RawValue>,
}

fn push(call: &Call) -> Result<Reply, Fault> {
    let params: PushParams = call.params()?;
    if let Some(port) = sink(params.port) {
        port.state(params.seq, &params.state)?;
    }
    Reply::json(&())
}

#[derive(Deserialize)]
struct PortParams {
    port: u64,
}

fn close(call: &Call) -> Result<Reply, Fault> {
    let params: PortParams = call.params()?;
    if let Some(port) = sink(params.port) {
        port.close();
    }
    Reply::json(&())
}

async fn held(call: Call) -> Result<Reply, Fault> {
    let params: PortParams = call.params()?;
    let Some(port) = sink(params.port) else {
        return Reply::json(&());
    };
    let mut closed = port.closed();
    drop(port);
    let _ = closed.wait_for(|closed| *closed).await;
    Reply::json(&())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize, Default)]
    struct State {
        n: u64,
    }

    fn raw(text: &str) -> Box<RawValue> {
        RawValue::from_string(text.into()).unwrap()
    }

    #[test]
    fn an_older_snapshot_never_replaces_a_newer_one() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = crate::server::test_events(&tx);
        let port: Arc<Port<State>> = Port::open(&events, 9_001, State::default()).unwrap();
        Sink::state(&*port, 2, &raw(r#"{"n":2}"#)).unwrap();
        Sink::state(&*port, 1, &raw(r#"{"n":1}"#)).unwrap();
        assert_eq!(port.state().n, 2);
        port.close();
    }

    #[test]
    fn local_snapshots_move_strings_and_share_wire_order_and_lifetime() {
        #[derive(Default, Deserialize)]
        struct Text {
            text: String,
        }
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = crate::server::test_events(&tx);
        let port = Port::open(&events, 9_016, Text::default()).unwrap();
        let mut changes = port.changes();
        let first = serde_json::json!({"text":"first"});
        let ptr = first["text"].as_str().unwrap().as_ptr();
        port.push_value(1, first).unwrap();
        let err = port.push_value(2, serde_json::Value::Null).unwrap_err();
        assert_eq!(err.code, "invalid_params");
        // A stale snapshot need not even decode. A newer wire update during
        // decoding also takes precedence, without dropping a transient state.
        port.push_value(1, serde_json::Value::Null).unwrap();
        port.apply_snapshot(2, || {
            Sink::state(&*port, 3, &raw(r#"{"text":"third"}"#)).unwrap();
            Ok(Text::default())
        })
        .unwrap();
        port.push_value(4, serde_json::json!({"text":"fourth"}))
            .unwrap();
        let first = changes.try_recv().unwrap();
        assert_eq!(first.text.as_ptr(), ptr);
        assert_eq!(first.text, "first");
        assert_eq!(changes.try_recv().unwrap().text, "third");
        assert_eq!(changes.try_recv().unwrap().text, "fourth");
        port.apply_snapshot(5, || {
            port.close();
            Ok(Text::default())
        })
        .unwrap();
        port.push_value(6, serde_json::Value::Null).unwrap();
        assert_eq!(port.state().text, "fourth");
        assert!(changes.try_recv().is_err());
    }

    #[tokio::test]
    async fn the_end_of_main_s_input_closes_its_ports_and_ends_what_holds_them() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = crate::server::test_events(&tx);
        let (other_tx, _other_rx) = tokio::sync::mpsc::unbounded_channel();
        let other = crate::server::test_events(&other_tx);
        let port: Arc<Port<State>> = Port::open(&events, 9_004, State::default()).unwrap();
        let kept: Arc<Port<State>> = Port::open(&other, 9_005, State::default()).unwrap();
        let held = {
            let port = port.clone();
            tokio::spawn(async move { port.until_closed().await })
        };
        let asked = {
            let port = port.clone();
            tokio::spawn(async move { port.ask_raw("x", &()).await })
        };
        tokio::task::yield_now().await;
        close_all(&events);
        held.await.unwrap();
        assert!(asked.await.unwrap().is_err());
        assert!(sink(9_004).is_none());
        // Another connection's port is none of this input's.
        assert!(sink(9_005).is_some());
        kept.close();
    }

    #[tokio::test]
    async fn a_watcher_sees_every_snapshot_in_order_also_one_replaced_at_once() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = crate::server::test_events(&tx);
        let port: Arc<Port<State>> = Port::open(&events, 9_003, State::default()).unwrap();
        let mut changes = port.changes();
        Sink::state(&*port, 1, &raw(r#"{"n":1}"#)).unwrap();
        Sink::state(&*port, 2, &raw(r#"{"n":2}"#)).unwrap();
        Sink::state(&*port, 2, &raw(r#"{"n":9}"#)).unwrap();
        assert_eq!(changes.recv().await.unwrap().n, 1);
        assert_eq!(changes.recv().await.unwrap().n, 2);
        port.close();
        assert!(changes.recv().await.is_none());
    }

    #[tokio::test]
    async fn a_closed_port_fails_what_waits_and_what_comes() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = crate::server::test_events(&tx);
        let port: Arc<Port<State>> = Port::open(&events, 9_002, State::default()).unwrap();
        let waiting = {
            let port = port.clone();
            tokio::spawn(async move { port.ask_raw("x", &()).await })
        };
        tokio::task::yield_now().await;
        port.close();
        assert_eq!(
            waiting.await.unwrap().unwrap_err().code.as_deref(),
            Some("port_closed")
        );
        assert!(port.ask_raw("y", &()).await.is_err());
        assert!(sink(9_002).is_none());
    }

    /// #254: main opens the same port again on its connection (an open whose answer it never read, a step after the
    /// open that failed, a retry after `no_instance`). The open never fails with "port N is already open": the stale
    /// port closes (what waited on it fails), the new one answers, and closing the stale one leaves the new one alone.
    #[tokio::test]
    async fn opening_an_open_port_again_on_its_connection_replaces_the_stale_one() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = crate::server::test_events(&tx);
        let stale: Arc<Port<State>> = Port::open(&events, 9_014, State::default()).unwrap();
        let waiting = {
            let stale = stale.clone();
            tokio::spawn(async move { stale.ask_raw("x", &()).await })
        };
        tokio::task::yield_now().await;

        let fresh: Arc<Port<State>> = Port::open(&events, 9_014, State::default())
            .expect("the same connection opens its port again");
        assert!(stale.is_closed());
        assert!(stale.is_superseded());
        assert!(!fresh.is_superseded());
        assert_eq!(
            waiting.await.unwrap().unwrap_err().code.as_deref(),
            Some("port_closed")
        );
        // The stale port closing again must not unregister its successor.
        stale.close();
        let held = sink(9_014).expect("the new port is registered");
        assert!(fresh.is(&held));
        Sink::state(&*held, 1, &raw(r#"{"n":5}"#)).unwrap();
        assert_eq!(fresh.state().n, 5);

        // A third open is as good: the id never stays refused.
        let third: Arc<Port<State>> = Port::open(&events, 9_014, State::default()).unwrap();
        assert!(fresh.is_closed());
        third.close();
        assert!(sink(9_014).is_none());
    }

    #[test]
    fn a_port_open_on_another_live_connection_is_refused_and_a_dead_one_s_is_replaced() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = crate::server::test_events(&tx);
        let (other_tx, _other_rx) = tokio::sync::mpsc::unbounded_channel();
        let other = crate::server::test_events(&other_tx);
        let mine: Arc<Port<State>> = Port::open(&events, 9_015, State::default()).unwrap();
        assert!(mine.serves(&events));
        assert!(!mine.serves(&other));
        let refused = Port::<State>::open(&other, 9_015, State::default())
            .err()
            .unwrap();
        assert_eq!(refused.code, "port_taken");
        assert!(!mine.is_closed());

        // Its connection ended without closing it: a later main's port of that number takes its place.
        drop(tx);
        let next: Arc<Port<State>> = Port::open(&other, 9_015, State::default()).unwrap();
        assert!(mine.is_closed());
        next.close();
    }

    #[tokio::test]
    async fn binary_ask_and_answer_round_trip() {
        let (events, _tx, mut frames) = Events::capture();
        let port: Arc<Port<State>> = Port::open(&events, 9_006, State::default()).unwrap();

        let asked = {
            let port = port.clone();
            tokio::spawn(async move {
                port.ask_raw_bin(
                    "upload",
                    &serde_json::json!({"n": 1}),
                    Some(vec![0, 1, 255]),
                )
                .await
            })
        };
        let frame = frames.recv().await.unwrap();
        let (head, bin) = frame.parts();
        let parsed: serde_json::Value = serde_json::from_slice(head).unwrap();
        assert_eq!(parsed["data"]["method"], "upload");
        assert_eq!(bin, Some(&[0u8, 1, 255][..]));
        apply_answer_bin(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok((r#"{"ok":true}"#, Some(vec![9, 8, 7]))),
        );
        let (raw, reply_bin) = asked.await.unwrap().unwrap();
        assert_eq!(raw.get(), r#"{"ok":true}"#);
        assert_eq!(reply_bin, Some(vec![9, 8, 7]));

        // Empty `bin` (`Some(vec![])`) stays `Some(vec![])` both ways.
        let empty = {
            let port = port.clone();
            tokio::spawn(async move { port.ask_raw_bin("empty", &(), Some(Vec::new())).await })
        };
        let frame = frames.recv().await.unwrap();
        let (head, bin) = frame.parts();
        let parsed: serde_json::Value = serde_json::from_slice(head).unwrap();
        assert_eq!(bin, Some(&[][..]));
        apply_answer_bin(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok((r#"{"ok":false}"#, Some(Vec::new()))),
        );
        let (_, empty_bin) = empty.await.unwrap().unwrap();
        assert_eq!(empty_bin, Some(Vec::new()));

        port.close();
    }
}
