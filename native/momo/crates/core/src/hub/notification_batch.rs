//! One notification sink's fixed windows. Desktop banners share the phone notifier's entry and summary rules.
//! First banners are delivered in the notifying hub call. Expiry, retraction, and window
//! teardown are ordered on that same hub thread.
use super::{Kind, Out, Outcome, params, post};
use crate::web::batch::{BatchEntries, NoticeKind, WINDOW};
use momo_base::clock;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashMap;

pub(super) const KIND: Kind = Kind {
    name: "notificationBatch",
    open: |id, _, out| {
        SINKS.with_borrow_mut(|sinks| sinks.insert(id, (Sink::default(), out)));
        Ok(())
    },
    call,
    close: |id| SINKS.with_borrow_mut(|sinks| drop(sinks.remove(&id))),
};

thread_local! {
    static SINKS: RefCell<HashMap<u64, (Sink, Out)>> = RefCell::default();
}

#[derive(Default)]
struct Sink {
    windows: HashMap<i64, Batch>,
    sequence: u64,
}

struct Batch {
    first: u64,
    timer: clock::Timer,
    entries: BatchEntries,
}

impl Drop for Batch {
    fn drop(&mut self) {
        self.timer.cancel();
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Step {
    Notify {
        window_id: i64,
        tab_id: Option<String>,
        title: String,
        kind: Option<NoticeKind>,
    },
    Retract {
        window_id: i64,
        tab_id: String,
    },
    Forget {
        window_id: i64,
        tab_id: String,
    },
    DropWindow {
        window_id: i64,
    },
}

fn call(id: u64, method: &str, raw: &RawValue) -> Outcome {
    if method != "step" {
        return Outcome::fault("no_method", method);
    }
    Outcome::Now(params::<Step>(raw).map(|step| {
        SINKS.with_borrow_mut(|sinks| {
            let (sink, out) = sinks.get_mut(&id).expect("open notification sink");
            sink.step(step, *out)
        })
    }))
}

impl Sink {
    fn step(&mut self, step: Step, out: Out) -> Value {
        match step {
            Step::Notify {
                window_id,
                tab_id,
                title,
                kind,
            } => {
                if let (Some(kind), Some(tab)) = (kind, tab_id.filter(|tab| !tab.is_empty())) {
                    return self.notify(out, window_id, tab, title, kind);
                }
                return json!("single");
            }
            Step::Retract { window_id, tab_id } => {
                if let Some(window) = self.windows.get_mut(&window_id) {
                    window.entries.retract(&tab_id);
                }
            }
            Step::Forget { window_id, tab_id } => {
                if let Some(window) = self.windows.get_mut(&window_id) {
                    window.entries.forget(&tab_id);
                }
            }
            Step::DropWindow { window_id } => {
                self.windows.remove(&window_id);
            }
        }
        Value::Null
    }

    fn notify(
        &mut self,
        out: Out,
        window_id: i64,
        tab: String,
        title: String,
        kind: NoticeKind,
    ) -> Value {
        self.sequence += 1;
        let sequence = self.sequence;
        let window = self.windows.entry(window_id).or_insert_with(|| Batch {
            first: sequence,
            timer: clock::after(WINDOW, move || {
                post(move || settle(out, window_id, sequence))
            }),
            entries: BatchEntries::default(),
        });
        if window.entries.record(tab, title, kind) {
            json!("first")
        } else {
            Value::Null
        }
    }
}

fn settle(out: Out, window: i64, first: u64) {
    SINKS.with_borrow_mut(|sinks| {
        let Some((sink, _)) = sinks.get_mut(&out.id()) else {
            return;
        };
        // A timer already posted when its window closed may reach the hub after a new window opened.
        if sink
            .windows
            .get(&window)
            .is_none_or(|batch| batch.first != first)
        {
            return;
        }
        let batch = sink.windows.remove(&window).expect("matched batch");
        let summary = batch.entries.summary();
        out.push(&json!({"k": "settled", "windowId": window, "summary": summary}));
    });
}
