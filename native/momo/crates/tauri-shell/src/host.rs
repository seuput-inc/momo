//! A service gets a `Call` and answers it once. Local callers receive the answer directly. The host protocol
//! (PROTOCOL.md) adapts the same calls to a socket with a `hello` handshake and one writer for all frames.

use std::collections::HashMap;
use std::io::{BufReader, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::conn::{Conn, Listener};
use crate::wire::{self, Incoming, WireError};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::log::log;

/// Node's answers to the shell's requests are JSON only (no `bin` tail; PROTOCOL.md).
type Callback = Box<dyn FnOnce(Result<Value, WireError>) + Send>;

/// The host connection and its writer queue.
pub struct Host {
    tx: Mutex<Sender<Vec<u8>>>,
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, Callback>>,
    cancels: Mutex<HashMap<u64, Box<dyn FnOnce() + Send>>>,
}

static HOST: OnceLock<Arc<Host>> = OnceLock::new();

fn host() -> Option<&'static Arc<Host>> {
    HOST.get()
}

#[cfg(target_os = "macos")]
pub fn connected() -> bool {
    HOST.get().is_some()
}

fn send_bytes(bytes: Vec<u8>) {
    if let Some(h) = host() {
        let _ = h.tx.lock().unwrap().send(bytes);
    }
}

/// An event to Node (no answer). Dropped before Node connected.
pub fn event(name: &str, data: Value) {
    send_bytes(wire::event(name, data));
}

/// A request to Node; `callback` runs on the reader thread when the answer arrives.
pub fn request(
    method: &str,
    params: Value,
    bin: Option<&[u8]>,
    callback: impl FnOnce(Result<Value, WireError>) + Send + 'static,
) -> u64 {
    let Some(h) = host() else {
        callback(Err(WireError::new("gone", "Node is not connected")));
        return 0;
    };
    let id = h.next_id.fetch_add(1, Ordering::Relaxed);
    h.pending.lock().unwrap().insert(id, Box::new(callback));
    send_bytes(wire::request(id, method, params, bin));
    id
}

/// Stops waiting for a request and tells Node to cancel its work, including a late answer.
pub fn cancel_request(id: u64) {
    if let Some(h) = host() {
        h.pending.lock().unwrap().remove(&id);
    }
    send_bytes(wire::cancel(id));
}

/// A request that waits for its answer on this thread, at most `timeout`; `Err(timeout)` then. Never call it from the
/// reader thread (it would wait for itself).
pub fn request_blocking(
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, WireError> {
    let (tx, rx) = mpsc::channel();
    let id = request(method, params, None, move |result| {
        let _ = tx.send(result);
    });
    match rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(_) => {
            cancel_request(id);
            Err(WireError::new(
                "timeout",
                format!("{method} was not answered in {} ms", timeout.as_millis()),
            ))
        }
    }
}

/// Runs `f` when Node cancels its request `id`.
pub fn on_cancel(id: u64, f: impl FnOnce() + Send + 'static) {
    if id & LOCAL_ID == 0
        && let Some(h) = host()
    {
        h.cancels.lock().unwrap().insert(id, Box::new(f));
    }
}

pub fn forget_cancel(id: u64) {
    if id & LOCAL_ID == 0
        && let Some(h) = host()
    {
        h.cancels.lock().unwrap().remove(&id);
    }
}

/// A service request. Taking the reply consumes its only answer, including on a dropped call.
pub struct Call {
    pub method: String,
    pub params: Value,
    pub bin: Option<Vec<u8>>,
    id: u64,
    reply: Option<Reply>,
}

pub type CallResult = Result<(Value, Option<Vec<u8>>), WireError>;

enum Reply {
    Wire {
        cancellable: bool,
    },
    Local {
        send: Box<dyn FnOnce(CallResult) + Send + Sync>,
        cancel: Option<oneshot::Sender<()>>,
    },
}

/// The bit every local call's id carries: Node's ids count up from 1 and never reach it, nor do the native router's
/// (`native_sink::NATIVE_ID`, bit 63).
const LOCAL_ID: u64 = 1 << 62;
static NEXT_LOCAL_ID: AtomicU64 = AtomicU64::new(1);

impl Call {
    fn wire(method: String, params: Value, bin: Option<Vec<u8>>, id: u64) -> Self {
        Self {
            method,
            params,
            bin,
            id,
            reply: Some(Reply::Wire { cancellable: false }),
        }
    }

    /// A shell service calling another locally. No host connection is needed even for a binary reply.
    pub fn local(
        method: impl Into<String>,
        params: Value,
        reply: impl FnOnce(CallResult) + Send + Sync + 'static,
    ) -> Self {
        Self {
            method: method.into(),
            params,
            bin: None,
            id: LOCAL_ID | NEXT_LOCAL_ID.fetch_add(1, Ordering::Relaxed),
            reply: Some(Reply::Local {
                send: Box::new(reply),
                cancel: None,
            }),
        }
    }

    /// Register once before queueing. A locally submitted call has no remote canceller, so keep its
    /// sender alive until the reply. A closed channel would wake the same wait as a cancellation.
    pub fn cancellation(&mut self) -> oneshot::Receiver<()> {
        let (sender, receiver) = oneshot::channel();
        match self.reply.as_mut().expect("unanswered service call") {
            Reply::Local { cancel, .. } => *cancel = Some(sender),
            Reply::Wire { cancellable } => {
                on_cancel(self.id, move || {
                    let _ = sender.send(());
                });
                *cancellable = true;
            }
        }
        receiver
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    fn answer(&mut self, result: CallResult) {
        match self.reply.take().expect("unanswered service call") {
            Reply::Local { send, cancel } => {
                drop(cancel);
                send(result);
            }
            Reply::Wire { cancellable } => {
                if cancellable {
                    forget_cancel(self.id);
                }
                send_bytes(match result {
                    Ok((value, bin)) => wire::answer_ok(self.id, value, bin.as_deref()),
                    Err(error) => wire::answer_err(self.id, &error),
                });
            }
        }
    }

    pub fn ok(mut self, result: Value) {
        self.answer(Ok((result, None)));
    }

    pub fn ok_bin(mut self, result: Value, bin: &[u8]) {
        self.answer(Ok((result, Some(bin.to_vec()))));
    }

    pub fn err(mut self, code: &str, message: impl Into<String>) {
        self.answer(Err(WireError::new(code, message)));
    }

    pub fn unsupported(self) {
        let message = format!("{} is not implemented by this shell", self.method);
        self.err("unsupported", message);
    }

    /// A string parameter, or an `invalid` answer.
    pub fn str(&self, key: &str) -> Option<String> {
        self.params
            .get(key)
            .and_then(Value::as_str)
            .map(String::from)
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        if self.reply.is_some() {
            let error = WireError::new(
                "failed",
                format!("{} was dropped without an answer", self.method),
            );
            self.answer(Err(error));
        }
    }
}

/// What the connection's reader hands the rest of the shell.
pub struct Handlers {
    pub request: fn(Call),
    pub event: fn(&str, Value, Option<Vec<u8>>),
    /// Node's connection ended (it exited or crashed).
    pub closed: fn(),
}

/// Waits for Node on `listener`, checks `hello`'s token and answers it with `facts`; then reads frames until the
/// connection ends. A connection that does not open with the right token is closed and the wait goes on.
pub fn serve(mut listener: Listener, token: String, facts: Value, handlers: Handlers) {
    std::thread::Builder::new()
        .name("host-accept".into())
        .spawn(move || {
            loop {
                let conn = match listener.accept() {
                    Ok(conn) => conn,
                    Err(error) => {
                        log("host.accept_failed", json!({ "error": error.to_string() }));
                        return;
                    }
                };
                if let Some(reader) = handshake(conn, &token, &facts) {
                    read_loop(reader, handlers);
                    return;
                }
            }
        })
        .expect("host accept thread");
}

fn handshake(conn: Conn, token: &str, facts: &Value) -> Option<BufReader<Conn>> {
    let writer = conn.try_clone().ok()?;
    let mut reader = BufReader::new(conn);
    let Ok(Some(Incoming::Request {
        id, method, params, ..
    })) = wire::read_frame(&mut reader)
    else {
        log("host.hello_missing", json!({}));
        return None;
    };
    if method != "hello" || params["token"].as_str() != Some(token) {
        log("host.hello_refused", json!({ "method": method }));
        return None;
    }
    let (tx, rx) = mpsc::channel();
    let host = Arc::new(Host {
        tx: Mutex::new(tx),
        next_id: AtomicU64::new(1),
        pending: Mutex::new(HashMap::new()),
        cancels: Mutex::new(HashMap::new()),
    });
    if HOST.set(host.clone()).is_err() {
        return None;
    }
    spawn_writer(writer, rx);
    send_bytes(wire::answer_ok(
        id,
        json!({ "protocol": 1, "facts": facts }),
        None,
    ));
    log("host.hello", json!({ "pid": params["pid"] }));
    Some(reader)
}

fn spawn_writer(mut writer: Conn, rx: Receiver<Vec<u8>>) {
    std::thread::Builder::new()
        .name("host-writer".into())
        .spawn(move || {
            while let Ok(bytes) = rx.recv() {
                if writer
                    .write_all(&bytes)
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    return;
                }
            }
        })
        .expect("host writer thread");
}

fn read_loop<R: Read + std::io::BufRead>(mut reader: R, handlers: Handlers) {
    loop {
        match wire::read_frame(&mut reader) {
            Ok(Some(Incoming::Request {
                id,
                method,
                params,
                bin,
            })) => {
                (handlers.request)(Call::wire(method, params, bin, id));
            }
            Ok(Some(Incoming::Answer { id, result, .. })) => {
                let callback = host().and_then(|h| h.pending.lock().unwrap().remove(&id));
                if let Some(callback) = callback {
                    callback(result);
                }
            }
            Ok(Some(Incoming::Event { event, data, bin })) => (handlers.event)(&event, data, bin),
            Ok(Some(Incoming::Cancel(id))) => {
                let cancel = host().and_then(|h| h.cancels.lock().unwrap().remove(&id));
                if let Some(cancel) = cancel {
                    cancel();
                }
            }
            Ok(Some(Incoming::Skipped(why))) => log("host.skipped", json!({ "why": why })),
            Ok(None) => break,
            Err(error) => {
                log("host.read_failed", json!({ "error": error.to_string() }));
                break;
            }
        }
    }
    (handlers.closed)();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local() -> (Call, Receiver<CallResult>) {
        let (send, replies) = mpsc::channel();
        let call = Call::local("wc.op", json!({"wcId":7}), move |result| {
            let _ = send.send(result);
        });
        (call, replies)
    }

    #[test]
    fn local_calls_answer_their_own_waiters_once_in_any_order() {
        let (mut first, first_reply) = local();
        let (second, second_reply) = local();
        assert_ne!(first.id(), second.id());
        assert_eq!(first.id() >> 62, 1);
        assert_eq!(first.params["wcId"], 7);
        let mut cancellation = first.cancellation();
        second.ok_bin(json!("frame"), &[0, 255]);
        assert_eq!(
            second_reply.try_recv().unwrap(),
            Ok((json!("frame"), Some(vec![0, 255])))
        );
        assert_eq!(
            cancellation.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        );
        first.ok(json!(true));
        assert_eq!(
            cancellation.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        );
        assert_eq!(first_reply.try_recv().unwrap(), Ok((json!(true), None)));
        for replies in [first_reply, second_reply] {
            assert_eq!(replies.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        }
    }

    #[test]
    fn local_refusal_and_unanswered_drop_both_release_the_waiter() {
        let (refused, reply) = local();
        refused.err("gone", "page closed");
        assert_eq!(
            reply.try_recv().unwrap(),
            Err(WireError::new("gone", "page closed"))
        );
        let (abandoned, reply) = local();
        drop(abandoned);
        assert_eq!(
            reply.try_recv().unwrap(),
            Err(WireError::new(
                "failed",
                "wc.op was dropped without an answer"
            ))
        );
    }
}
