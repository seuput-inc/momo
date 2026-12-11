//! One receiving host's attachment answers. Main has already taken the open card in the caller's tick.
//! Only main can send on that dispatcher's behalf or route the original, privately tagged response.
use crate::server::Fault;
use momo_base::hub::{Kind, Out, Outcome, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::Rc,
};
use tokio::sync::oneshot;

type Key = (String, String);
type Settlement = Result<Value, Fault>;

fn remember(done: &mut VecDeque<Key>, key: Key) {
    if done.contains(&key) {
        return;
    }
    done.push_back(key);
    if done.len() > 200 {
        done.pop_front();
    }
}

struct Receiver {
    out: Out,
    done: VecDeque<Key>,
    running: HashMap<Key, Vec<oneshot::Sender<Settlement>>>,
}

thread_local! {
    static RECEIVERS: RefCell<HashMap<u64, Rc<RefCell<Receiver>>>> = RefCell::default();
}

pub const KIND: Kind = Kind {
    name: "targetAnswer",
    open: |id, raw, out| {
        let done = params(raw)?;
        let receiver = Receiver {
            out,
            done,
            running: HashMap::new(),
        };
        RECEIVERS.with_borrow_mut(|all| all.insert(id, Rc::new(RefCell::new(receiver))));
        Ok(())
    },
    call,
    close: |id| RECEIVERS.with_borrow_mut(|all| drop(all.remove(&id))),
};

#[derive(Deserialize)]
struct Attempt {
    key: Key,
    token: u64,
    claimed: bool,
    confirmed: Vec<(u64, Key)>,
}

fn failed(message: impl Into<String>) -> Fault {
    Fault::new("answer_failed", message)
}

fn call(id: u64, method: &str, raw: &RawValue) -> Outcome {
    let Some(owner) = RECEIVERS.with_borrow(|all| all.get(&id).cloned()) else {
        return Outcome::fault("no_instance", "No target answer receiver");
    };
    if method != "run" {
        return Outcome::fault("no_method", method);
    }
    let attempt: Attempt = match params(raw) {
        Ok(attempt) => attempt,
        Err(error) => return Outcome::Now(Err(error)),
    };
    let mut state = owner.borrow_mut();
    // Main can observe a successful route just before the core that requested it dies. Import
    // those positive receipts before admitting this call, even when another call reopened first.
    if !attempt.confirmed.is_empty() {
        let mut tokens = Vec::with_capacity(attempt.confirmed.len());
        for (token, key) in attempt.confirmed {
            remember(&mut state.done, key);
            tokens.push(token);
        }
        state
            .out
            .push(&json!({"k":"receipts", "done":state.done, "confirmed":tokens}));
    }
    if state.done.contains(&attempt.key) {
        return Outcome::done();
    }
    if let Some(joiners) = state.running.get_mut(&attempt.key) {
        let (tx, rx) = oneshot::channel();
        joiners.push(tx);
        return Outcome::Later(Box::pin(async move {
            rx.await.map_err(|_| failed("The answer receiver closed"))?
        }));
    }
    if !attempt.claimed {
        return Outcome::Now(Err(failed(
            "That question is not open any more, or another answer holds it: nothing was added to the session and nothing answered.",
        )));
    }
    state.running.insert(attempt.key.clone(), Vec::new());
    let out = state.out;
    drop(state);
    Outcome::Later(Box::pin(async move {
        let answer = deliver(out, attempt.token).await;
        let mut state = owner.borrow_mut();
        let joiners = state.running.remove(&attempt.key).unwrap_or_default();
        if answer.is_ok() {
            remember(&mut state.done, attempt.key);
            out.push(&json!({"k":"receipts", "done":state.done, "confirmed":[attempt.token]}));
        }
        for joiner in joiners {
            let _ = joiner.send(answer.clone());
        }
        answer
    }))
}

#[derive(Serialize)]
struct Callback {
    token: u64,
}

async fn deliver(out: Out, token: u64) -> Settlement {
    let callback = Callback { token };
    let note = out.ask_later("append", &callback).await.map_err(|e| failed(format!(
        "no word came back about what goes with the answer ({}): the attachments may have reached that session; the answer was not sent. Sending the same answer again is safe.", e.message
    )))?;
    if note["success"] != true {
        return Err(failed(format!(
            "what goes with the answer could not be delivered ({}). Neither the attachments nor the answer were sent.",
            note["error"].as_str().unwrap_or("no reason given")
        )));
    }
    // The host checks openness and routes in the same turn. The original response object never crosses the hub.
    match out.ask_later("route", &callback).await {
        Ok(Value::Bool(true)) => Ok(Value::Null),
        Ok(_) => Err(failed(
            "The session cancelled the question while the attachments were going in (its turn was aborted): the attachments reached that session, the answer did not.",
        )),
        Err(e) => Err(failed(format!(
            "The answer was not delivered ({}); the attachments reached that session. Sending the same answer again is safe.",
            e.message
        ))),
    }
}
