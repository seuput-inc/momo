//! A desktop sink on the same hub as the push notification sinks. Only the shell
//! owns actual banner handles. Its click and close events never round-trip through main.
use super::shell_request;
use crate::hub::{self, Kind, Local, Outcome};
use crate::server::{Fault, Registry};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashSet;

// Outside the range of socket owners' JS safe integer ids.
const DESKTOP: u64 = u64::MAX;
thread_local! {
    static WINDOWS: RefCell<HashSet<i64>> = RefCell::default();
}

fn banner(data: Value) {
    hub::spawn(async move {
        let _ = shell_request::<()>("desktop.banner", &data).await;
    });
}

fn sink() -> Result<&'static Kind, Fault> {
    thread_local! {
        static SINK: std::cell::OnceCell<Result<&'static Kind,Fault>> = const {std::cell::OnceCell::new()};
    }
    SINK.with(|sink| {
        sink.get_or_init(|| {
            let kind = hub::kinds()
                .iter()
                .find(|k| k.name == "notificationBatch")
                .expect("notification batch kind");
            hub::open_local(
                kind,
                DESKTOP,
                &Value::Null,
                Local {
                    ask: |_, _, _| {
                        Box::pin(async { Err(Fault::internal("Unexpected notification request")) })
                    },
                    push: |_, data| {
                        if data["summary"].is_object() {
                            banner(data);
                        }
                    },
                },
            )?;
            Ok(kind)
        })
        .clone()
    })
}

fn step(data: &Value) -> Result<Value, Fault> {
    let raw = serde_json::value::to_raw_value(data).map_err(Fault::internal)?;
    match (sink()?.call)(DESKTOP, "step", &raw) {
        Outcome::Now(answer) => answer,
        Outcome::Later(_) => Err(Fault::internal("Expected synchronous notification receipt")),
    }
}

pub(super) fn deliver(window: i64, mut notice: Value) {
    hub::post(move || {
        WINDOWS.with_borrow_mut(|windows| windows.insert(window));
        notice["windowId"] = json!(window);
        notice["op"] = json!("notify");
        if let Ok(action) = step(&notice)
            && !action.is_null()
        {
            notice["first"] = json!(action == "first");
            banner(notice);
        }
    });
}

pub(in crate::ipc) fn register(registry: &mut Registry) {
    // Autopilot shares the window and deadline with page notifications.
    registry.add_push("procs.tabNotice", |call| {
        if let Ok(data) = serde_json::from_str::<Value>(call.params.get())
            && let Some(window) = data["windowId"].as_i64()
        {
            deliver(window, data);
        }
    });
    registry.add_push("procs.tabSeen", |call| {
        let Ok(tab) = serde_json::from_str::<String>(call.params.get()) else {
            return;
        };
        hub::post(move || {
            WINDOWS.with_borrow(|windows| {
                for window in windows {
                    let _ = step(&json!({"op":"forget","tabId":tab,"windowId":window}));
                }
            });
            banner(json!({"seen":tab}));
        });
    });
    registry.add_push("procs.windowClosed", |call| {
        let Ok(window) = serde_json::from_str::<i64>(call.params.get()) else {
            return;
        };
        hub::post(move || {
            if WINDOWS.with_borrow_mut(|windows| windows.remove(&window)) {
                let _ = step(&json!({"op":"dropWindow","windowId":window}));
                banner(json!({"closed":true,"windowId":window}));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn batches_pages_and_autopilot_on_one_desktop_sink() {
        let (done, answer) = tokio::sync::oneshot::channel();
        hub::post(move || {
            let step_for = |win: i64, op: &str, tab: &str| {
                step(
                    &json!({"windowId":win,"op":op,"tabId":tab,"title":"finished","kind":"completion"}),
                )
            };
            let _ = done.send([
                step_for(18890, "notify", "a"),
                step_for(18890, "notify", "b"),
                step_for(18890, "forget", "a"),
                step_for(18890, "dropWindow", "a"),
                step_for(18890, "notify", "b"),
                step_for(18890, "dropWindow", "b"),
            ]);
        });
        assert_eq!(
            answer.await.unwrap().map(Result::unwrap),
            [
                json!("first"),
                Value::Null,
                Value::Null,
                Value::Null,
                json!("first"),
                Value::Null
            ]
        );
    }
}
