//! The open `worktree.onStart` / `worktree.onExit` questions of omp's worktree lifecycle (#368; was main's
//! `WorktreePrompts`, `src/main/worktree-lifecycle.ts`). The core holds every question until its window answers it,
//! the tab it is about goes away, or the window closes, and pushes a window its open questions
//! (`worktree-lifecycle:prompts`) on each change. The page's `worktree-lifecycle:prompts-get` and
//! `worktree-lifecycle:answer` are answered here from that list, without asking main.
//!
//! Main still decides when to ask and which live window asks (it alone knows the focused window): `worktree.promptAsk
//! {win, prompt, tab?}` is answered with the person's choice once the question settles, `false` when it settles
//! unanswered. A question whose ask ends (main cancelled it, or its connection closed) is withdrawn with it, so a
//! window never shows a question nobody waits for. `worktree.promptWithdraw {tab?, win?}` settles a closed tab's or a
//! closed window's questions as no.

use std::sync::{LazyLock, Mutex};

use momo_base::relock::Relock;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;

use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry, Reply};

/// What the page hears on a change of its window's questions (`IPC_EVENTS.WORKTREE_PROMPTS`).
const PROMPTS_EVENT: &str = "worktree-lifecycle:prompts";

struct Open {
    win: i64,
    /// `{id, kind, ...}`, as the page shows it.
    prompt: Value,
    /// The tab a start question is about; withdrawn when that tab goes away.
    tab: Option<String>,
    settle: oneshot::Sender<bool>,
}

impl Open {
    fn id(&self) -> &str {
        self.prompt["id"].as_str().unwrap_or("")
    }
}

#[derive(Default)]
struct Prompts {
    open: Vec<Open>,
    next: u64,
}

impl Prompts {
    /// Opens a question in `win`: its id, and what settles it.
    fn ask(
        &mut self,
        win: i64,
        body: Map<String, Value>,
        tab: Option<String>,
    ) -> (String, oneshot::Receiver<bool>) {
        self.next += 1;
        let id = format!("wt-{}", self.next);
        let mut prompt = Map::new();
        prompt.insert("id".into(), Value::from(id.clone()));
        for (key, value) in body {
            if key != "id" {
                prompt.insert(key, value);
            }
        }
        let (settle, settled) = oneshot::channel();
        self.open.push(Open {
            win,
            prompt: Value::Object(prompt),
            tab,
            settle,
        });
        (id, settled)
    }

    fn for_window(&self, win: i64) -> Value {
        Value::Array(
            self.open
                .iter()
                .filter(|open| open.win == win)
                .map(|open| open.prompt.clone())
                .collect(),
        )
    }

    /// Settles every question `matches` picks with `accept`: the windows whose list changed.
    fn settle(&mut self, accept: bool, matches: impl Fn(&Open) -> bool) -> Vec<i64> {
        let mut wins = Vec::new();
        let mut kept = Vec::with_capacity(self.open.len());
        for open in self.open.drain(..) {
            if matches(&open) {
                if !wins.contains(&open.win) {
                    wins.push(open.win);
                }
                let _ = open.settle.send(accept);
            } else {
                kept.push(open);
            }
        }
        self.open = kept;
        wins
    }

    /// Settles `id` when `win` owns it.
    fn answer(&mut self, win: i64, id: &str, accept: bool) -> bool {
        !self
            .settle(accept, |open| open.win == win && open.id() == id)
            .is_empty()
    }
}

static PROMPTS: LazyLock<Mutex<Prompts>> = LazyLock::new(Default::default);

/// Each of `wins` hears its open questions as they are now.
fn push(wins: &[i64]) {
    for &win in wins {
        let list = PROMPTS.relock().for_window(win);
        crate::pages::send(&[win], PROMPTS_EVENT, &list);
    }
}

/// The asking window of a page call: none for a paired page (`connId`), which main never asks.
fn window_of(ctx: &IpcContext) -> Option<i64> {
    if ctx.caller.conn_id.is_some() {
        return None;
    }
    ctx.caller.window
}

/// `worktree-lifecycle:prompts-get`: the calling window's open questions.
pub fn ipc_prompts_get(ctx: IpcContext, _args: Vec<Value>) -> Handled {
    let list = window_of(&ctx).map_or_else(|| json!([]), |win| PROMPTS.relock().for_window(win));
    Box::pin(async move { Ok(Some(list)) })
}

/// `worktree-lifecycle:answer ({id, accept})`: true when the calling window owned the question and it is now settled.
pub fn ipc_answer(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let payload = args.into_iter().next().unwrap_or(Value::Null);
    let answered = match (window_of(&ctx), payload.get("id").and_then(Value::as_str)) {
        (Some(win), Some(id)) => {
            let accept = payload.get("accept") == Some(&Value::Bool(true));
            let answered = PROMPTS.relock().answer(win, id, accept);
            if answered {
                push(&[win]);
            }
            answered
        }
        _ => false,
    };
    Box::pin(async move { Ok(Some(Value::Bool(answered))) })
}

#[derive(Deserialize)]
struct Ask {
    win: i64,
    prompt: Map<String, Value>,
    #[serde(default)]
    tab: Option<String>,
}

#[derive(Deserialize)]
struct Withdraw {
    #[serde(default)]
    tab: Option<String>,
    #[serde(default)]
    win: Option<i64>,
}

/// Withdraws an ask whose call ended before its question settled.
struct Pending(String);

impl Drop for Pending {
    fn drop(&mut self) {
        let id = std::mem::take(&mut self.0);
        let wins = PROMPTS.relock().settle(false, |open| open.id() == id);
        push(&wins);
    }
}

pub(crate) fn withdraw_tab(tab: &str) {
    let wins = PROMPTS
        .relock()
        .settle(false, |open| open.tab.as_deref() == Some(tab));
    push(&wins);
}

pub fn register(registry: &mut Registry) {
    // Both open or settle in the call's synchronous part, which the server runs in the order main sent them: a
    // withdrawal sent right after an ask always finds its question.
    registry.add("worktree.promptAsk", |call| {
        let ask = match call.params::<Ask>() {
            Ok(ask) => ask,
            Err(fault) => return Box::pin(async move { Err(fault) }),
        };
        if !matches!(
            ask.prompt.get("kind").and_then(Value::as_str),
            Some("start" | "exit")
        ) {
            return Box::pin(async move {
                Err(Fault::new(
                    "invalid_params",
                    "A worktree question is a start or an exit",
                ))
            });
        }
        let (id, settled) = PROMPTS.relock().ask(ask.win, ask.prompt, ask.tab);
        let pending = Pending(id);
        push(&[ask.win]);
        Box::pin(async move {
            let accept = tokio::select! {
                accept = settled => accept.unwrap_or(false),
                () = call.scope.on_cancel() => false,
            };
            // Settled already, or cancelled and withdrawn now.
            drop(pending);
            Reply::json(&accept)
        })
    });
    registry.add("worktree.promptWithdraw", |call| {
        let withdraw = match call.params::<Withdraw>() {
            Ok(withdraw) => withdraw,
            Err(fault) => return Box::pin(async move { Err(fault) }),
        };
        let wins = PROMPTS.relock().settle(false, |open| {
            withdraw
                .tab
                .as_deref()
                .is_some_and(|tab| open.tab.as_deref() == Some(tab))
                || withdraw.win.is_some_and(|win| open.win == win)
        });
        push(&wins);
        Box::pin(async move { Reply::json(&()) })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::Caller;

    fn body(kind: &str) -> Map<String, Value> {
        json!({"kind": kind, "cwd": "/repo"})
            .as_object()
            .cloned()
            .unwrap()
    }

    fn ctx(window: Option<i64>, conn_id: Option<&str>) -> IpcContext {
        IpcContext {
            caller: Caller {
                key: "w".into(),
                window,
                conn_id: conn_id.map(str::to_owned),
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[tokio::test]
    async fn settles_by_answer_tab_withdrawal_or_window_close() {
        let mut prompts = Prompts::default();
        let (first, start) = prompts.ask(1, body("start"), Some("tab-1".into()));
        let (_, other) = prompts.ask(2, body("start"), Some("tab-2".into()));
        let (_, closing) = prompts.ask(1, body("start"), Some("tab-3".into()));
        let listed = prompts.for_window(1);
        assert_eq!(listed.as_array().unwrap().len(), 2);
        assert_eq!(
            listed[0],
            json!({"id": first, "kind": "start", "cwd": "/repo"})
        );

        // Another window cannot answer it.
        assert!(!prompts.answer(2, &first, true));
        assert!(prompts.answer(1, &first, true));
        assert!(start.await.unwrap());

        assert_eq!(
            prompts.settle(false, |open| open.tab.as_deref() == Some("tab-3")),
            vec![1]
        );
        assert!(!closing.await.unwrap());
        assert_eq!(prompts.settle(false, |open| open.win == 2), vec![2]);
        assert!(!other.await.unwrap());
        assert_eq!(prompts.for_window(1), json!([]));
        assert!(prompts.open.is_empty());
    }

    #[tokio::test]
    async fn ids_are_never_reused_and_a_body_cannot_pick_its_id() {
        let mut prompts = Prompts::default();
        let mut exit = body("exit");
        exit.insert("id".into(), json!("mine"));
        let (a, _ra) = prompts.ask(1, exit, None);
        let (b, _rb) = prompts.ask(1, body("start"), None);
        assert_eq!((a.as_str(), b.as_str()), ("wt-1", "wt-2"));
        assert_eq!(prompts.for_window(1)[0]["id"], "wt-1");
    }

    #[tokio::test]
    async fn pages_read_and_answer_only_their_own_desktop_window() {
        let (id, settled) = PROMPTS.relock().ask(91_007, body("start"), None);

        let got = ipc_prompts_get(ctx(Some(91_007), None), vec![])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got[0]["id"], id.as_str());
        // A paired page never sees or answers a desktop window's question, nor does a caller with no window.
        assert_eq!(
            ipc_prompts_get(ctx(Some(91_007), Some("conn")), vec![])
                .await
                .unwrap(),
            Some(json!([]))
        );
        assert_eq!(
            ipc_prompts_get(ctx(None, None), vec![]).await.unwrap(),
            Some(json!([]))
        );
        let answer = |c| ipc_answer(c, vec![json!({"id": id, "accept": true})]);
        assert_eq!(
            answer(ctx(Some(91_007), Some("conn"))).await.unwrap(),
            Some(json!(false))
        );
        assert_eq!(
            answer(ctx(Some(91_008), None)).await.unwrap(),
            Some(json!(false))
        );
        assert_eq!(
            ipc_answer(ctx(Some(91_007), None), vec![json!({"accept": true})])
                .await
                .unwrap(),
            Some(json!(false))
        );
        assert_eq!(
            answer(ctx(Some(91_007), None)).await.unwrap(),
            Some(json!(true))
        );
        assert!(settled.await.unwrap());
        assert_eq!(
            ipc_prompts_get(ctx(Some(91_007), None), vec![])
                .await
                .unwrap(),
            Some(json!([]))
        );
    }

    #[tokio::test]
    async fn an_ask_that_ends_unsettled_withdraws_its_question() {
        let (id, settled) = PROMPTS.relock().ask(91_009, body("exit"), None);
        drop(Pending(id));
        assert!(!settled.await.unwrap());
        assert_eq!(PROMPTS.relock().for_window(91_009), json!([]));
    }
}
