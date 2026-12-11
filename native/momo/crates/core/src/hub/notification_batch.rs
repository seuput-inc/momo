//! One notification sink's fixed windows. Desktop and Web Push each open an instance.
//! First banners are delivered in the notifying hub call. Expiry, retraction, and window
//! teardown are ordered on that same hub thread.
use super::{Kind, Out, Outcome, params, post};
use momo_base::clock;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::time::Duration;

const WINDOW: Duration = Duration::from_secs(4);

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

#[derive(Clone, Copy, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
enum NoticeKind {
    Completion,
    Error,
    Ask,
}

#[derive(Default)]
struct Sink {
    windows: HashMap<i64, Batch>,
    sequence: u64,
}

struct Batch {
    first: u64,
    timer: clock::Timer,
    followers: bool,
    entries: HashMap<String, Entry>,
}

impl Drop for Batch {
    fn drop(&mut self) {
        self.timer.cancel();
    }
}

struct Entry {
    kind: NoticeKind,
    title: String,
    sequence: u64,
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
                if let Some(window) = self.windows.get_mut(&window_id)
                    && window
                        .entries
                        .get(&tab_id)
                        .is_some_and(|entry| entry.kind == NoticeKind::Ask)
                {
                    window.entries.remove(&tab_id);
                }
            }
            Step::Forget { window_id, tab_id } => {
                if let Some(window) = self.windows.get_mut(&window_id) {
                    window.entries.remove(&tab_id);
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
            entries: HashMap::new(),
            followers: false,
        });
        let kind = window
            .entries
            .get(&tab)
            .map_or(kind, |old| old.kind.max(kind));
        window.entries.insert(
            tab,
            Entry {
                kind,
                title,
                sequence,
            },
        );
        if window.first == sequence {
            json!("first")
        } else {
            window.followers = true;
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
        let summary = batch.followers.then(|| summary(&batch.entries)).flatten();
        out.push(&json!({"k": "settled", "windowId": window, "summary": summary}));
    });
}

fn summary(entries: &HashMap<String, Entry>) -> Option<Value> {
    let mut ranked: Vec<_> = entries.iter().collect();
    ranked.sort_unstable_by_key(|(_, e)| Reverse((e.kind, e.sequence)));
    let (tab, strongest) = ranked.first()?;
    let (mut finished, mut failed, mut asks) = (0, 0, 0);
    for (_, entry) in &ranked {
        match entry.kind {
            NoticeKind::Completion => finished += 1,
            NoticeKind::Error => failed += 1,
            NoticeKind::Ask => asks += 1,
        }
    }
    Some(json!({
        "kind": strongest.kind, "tabId": tab,
        "counts": { "finished": finished, "failed": failed, "asks": asks },
        "titles": ranked.iter().map(|(_, entry)| &entry.title).collect::<Vec<_>>()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_body_orders_by_kind_and_latest_event_and_the_click_uses_the_first() {
        let entries = [
            ("done", NoticeKind::Completion, 5),
            ("old failure", NoticeKind::Error, 1),
            ("ask", NoticeKind::Ask, 2),
            ("new failure", NoticeKind::Error, 4),
        ]
        .map(|(name, kind, sequence)| {
            (
                name.to_owned(),
                Entry {
                    kind,
                    sequence,
                    title: name.to_owned(),
                },
            )
        })
        .into();
        assert_eq!(
            summary(&entries),
            Some(json!({
                "kind": "ask", "tabId": "ask",
                "counts": { "finished": 1, "failed": 2, "asks": 1 },
                "titles": ["ask", "new failure", "old failure", "done"]
            }))
        );
        assert_eq!(summary(&HashMap::new()), None);
    }
}
