//! In-process shell service calls. A dropped call releases its waiter with an error.
use crate::wire::WireError;
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::oneshot;
/// A service request. Taking the reply consumes its only answer, including on a dropped call.
pub struct Call {
    pub method: String,
    pub params: Value,
    pub bin: Option<Vec<u8>>,
    id: u64,
    reply: Option<Reply>,
}

pub type CallResult = Result<(Value, Option<Vec<u8>>), WireError>;

struct Reply {
    send: Box<dyn FnOnce(CallResult) + Send + Sync>,
    cancel: Option<oneshot::Sender<()>>,
}
const LOCAL_ID: u64 = 1 << 62;
static NEXT_LOCAL_ID: AtomicU64 = AtomicU64::new(1);

impl Call {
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
            reply: Some(Reply {
                send: Box::new(reply),
                cancel: None,
            }),
        }
    }

    /// Register once before queueing. A locally submitted call has no remote canceller, so keep its
    /// sender alive until the reply. A closed channel would wake the same wait as a cancellation.
    pub fn cancellation(&mut self) -> oneshot::Receiver<()> {
        let (sender, receiver) = oneshot::channel();
        self.reply.as_mut().expect("unanswered service call").cancel = Some(sender);
        receiver
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    fn answer(&mut self, result: CallResult) {
        let reply = self.reply.take().expect("unanswered service call");
        (reply.send)(result);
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::mpsc::{self, Receiver};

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
