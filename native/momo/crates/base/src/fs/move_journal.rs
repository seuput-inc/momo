//! A move's receipt belongs to the workspace, across the local page and paired host entry points.
//! A missing receipt read before the request arrives prevents that request from ever starting.
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use crate::relock::Relock;
use serde_json::{Value, json};
use tokio::time::Instant;

const KEEP: Duration = Duration::from_secs(600);
const ANSWER: Duration = Duration::from_secs(20);
const MAX: usize = 256;

type Key = (String, String);

enum State {
    Running,
    Done(Value),
    Abandoned,
}

impl State {
    fn answer(&self) -> Value {
        match self {
            Self::Done(value) => value.clone(),
            Self::Running => {
                json!({"ok":false,"code":"operation_pending","error":"The move is still running"})
            }
            Self::Abandoned => {
                json!({"ok":false,"code":"operation_unknown","error":"The move never arrived"})
            }
        }
    }
}

static MOVES: Mutex<VecDeque<(Key, Instant, State)>> = Mutex::new(VecDeque::new());

fn keep(entries: &mut VecDeque<(Key, Instant, State)>, key: Key, state: State) {
    entries.retain(|(id, _, _)| id != &key);
    entries.push_back((key, Instant::now(), state));
    while entries.len() > MAX {
        let Some(index) = entries
            .iter()
            .position(|(_, _, state)| !matches!(state, State::Running))
        else {
            break;
        };
        entries.remove(index);
    }
}

pub(super) async fn run<F: Future<Output = Value> + Send + 'static>(
    root: String,
    request: Value,
    work: impl FnOnce(String, Value) -> F + Send + 'static,
) -> Value {
    let query = request["op"] == "moveResult";
    if !query && (request["op"] != "move" || request.get("opId").is_none()) {
        return work(root, request).await;
    }
    let Some(id) = request["opId"].as_str().filter(|id| {
        (8..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }) else {
        return json!({"ok":false,"error":"Invalid file operation","code":"invalid_path"});
    };
    let key = (root.to_owned(), id.to_owned());
    {
        let mut entries = MOVES.relock();
        entries.retain(|(_, at, state)| matches!(state, State::Running) || at.elapsed() <= KEEP);
        if let Some((_, _, state)) = entries.iter().find(|(k, _, _)| k == &key) {
            return state.answer();
        }
        if query {
            keep(&mut entries, key, State::Abandoned);
            return State::Abandoned.answer();
        }
        keep(&mut entries, key.clone(), State::Running);
    }
    // Dropping the caller's wait must not cancel the move or lose its undo identities.
    let moving = tokio::spawn(async move {
        let result = work(root, request).await;
        keep(&mut MOVES.relock(), key, State::Done(result.clone()));
        result
    });
    match tokio::time::timeout(ANSWER, moving).await {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => json!({"ok":false,"error":error.to_string()}),
        Err(_) => {
            let mut value = State::Running.answer();
            value["uncertain"] = true.into();
            value
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn timeout_detaches_the_wait_and_never_repeats_the_move() {
        let start = json!({"op":"move","opId":"slow-move"});
        let query = json!({"op":"moveResult","opId":"slow-move"});
        let (tx, rx) = tokio::sync::oneshot::channel();
        let result = run("/slow".into(), start.clone(), |_, _| async {
            rx.await.unwrap()
        })
        .await;
        assert_eq!(result["uncertain"], true);
        tokio::time::advance(KEEP + ANSWER).await;
        for operation in [query.clone(), start.clone()] {
            assert_eq!(
                run("/slow".into(), operation, |_, _| async { panic!() }).await,
                State::Running.answer()
            );
        }
        let answer = json!({"ok":true,"moves":[{"id":"undo","parentId":"original"}]});
        tx.send(answer.clone()).unwrap();
        tokio::task::yield_now().await;
        assert_eq!(
            run("/slow".into(), query.clone(), |_, _| async { panic!() }).await,
            answer
        );
        tokio::time::advance(KEEP + ANSWER).await;
        assert_eq!(
            run("/slow".into(), query.clone(), |_, _| async { panic!() }).await,
            State::Abandoned.answer()
        );
        assert_eq!(
            run("/slow".into(), start.clone(), |_, _| async { panic!() }).await,
            State::Abandoned.answer()
        );
    }
}
