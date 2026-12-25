//! The settle diagnostic (was `src/main/settle-watch.ts`). Diagnostic only: a tab whose turn ended but that still reads
//! running (settling: stock reported background work and no `session_settled` has come) for `settleDiagnosticMs`
//! (main's `SETTLE_DIAGNOSTIC_MS`, 60 s) gets one runtime-log line (`settle-watch` / `still settling`) with stock's own
//! view (`get_state`, [`Ctx::settle_facts_of`]), the run flags and the last settle frame the pool applied. It changes
//! nothing: the tab keeps waiting for stock. Two runs of 95 after the 20 Oct 2026 speed work stayed settling for good
//! with the answer done, and 414 later attempts did not reproduce it; this line is what the next one leaves behind.
//!
//! The pool owns the timers on the core's clock; main only writes the line (`log` item).

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;

use super::state::Ctx;

/// `SETTLE_DIAGNOSTIC_MS`: how long a tab reads settling before the line is written.
pub(super) const SETTLE_DIAGNOSTIC_MS: u64 = 60_000;

/// What the pool remembers per tab for the line.
#[derive(Default)]
pub(super) struct SettleWatch {
    /// The open stretch of settling per tab: its serial (a new stretch is watched afresh) and when it began.
    pending: HashMap<String, (u64, Instant)>,
    /// The last `prompt_result` / `session_settled` the pool applied to the tab's run.
    frames: HashMap<String, Frame>,
    serial: u64,
}

struct Frame {
    frame: String,
    settled: bool,
    /// Main's clock of the call that carried the frame.
    at: i64,
    seen: Instant,
}

fn elapsed_ms(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

impl Ctx {
    /// The pool applied a settle frame to the tab's run.
    pub(super) fn settle_watch_frame(&self, tab: &str, frame: &str, settled: bool) {
        self.with(|pool| {
            let at = pool.clock();
            pool.settle_watch.frames.insert(
                tab.to_owned(),
                Frame {
                    frame: frame.to_owned(),
                    settled,
                    at,
                    seen: Instant::now(),
                },
            );
        });
    }

    /// The tab's settling state after any change; the line is written once per stretch of settling.
    pub(super) fn settle_watch_track(&self, tab: &str, settling: bool) {
        let armed = self.with(|pool| {
            let watch = &mut pool.settle_watch;
            if !settling {
                watch.pending.remove(tab);
                return None;
            }
            if watch.pending.contains_key(tab) {
                return None;
            }
            watch.serial += 1;
            let serial = watch.serial;
            watch
                .pending
                .insert(tab.to_owned(), (serial, Instant::now()));
            Some((serial, pool.settle_watch_ms))
        });
        let Some((serial, delay)) = armed else {
            return;
        };
        let ctx = self.clone();
        let tab = tab.to_owned();
        super::spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            ctx.settle_watch_write(&tab, serial).await;
        });
    }

    /// The tab went away.
    pub(super) fn settle_watch_forget(&self, tab: &str) {
        self.with(|pool| {
            pool.settle_watch.pending.remove(tab);
            pool.settle_watch.frames.remove(tab);
        });
    }

    /// The stretch `serial` of `tab` is still open: when it began.
    fn settle_watch_since(&self, tab: &str, serial: u64) -> Option<Instant> {
        self.with(|pool| {
            pool.settle_watch
                .pending
                .get(tab)
                .filter(|(open, _)| *open == serial)
                .map(|(_, since)| *since)
        })
    }

    async fn settle_watch_write(&self, tab: &str, serial: u64) {
        // Settled (or gone) before the delay: nothing was stuck, and stock is not asked.
        if self.settle_watch_since(tab, serial).is_none() {
            return;
        }
        let facts = match self.settle_facts_of(tab).await {
            Ok(facts) => facts,
            Err(error) => json!({"error": error.message}),
        };
        // Settled (or gone) while stock answered: nothing was stuck.
        let Some(since) = self.settle_watch_since(tab, serial) else {
            return;
        };
        let frame = self.with(|pool| {
            pool.settle_watch.frames.get(tab).map(|frame| {
                json!({"frame": frame.frame, "settled": frame.settled, "at": frame.at,
                       "ageMs": elapsed_ms(frame.seen)})
            })
        });
        let mut details = serde_json::Map::new();
        details.insert("tabId".into(), Value::from(tab));
        details.insert("settlingMs".into(), Value::from(elapsed_ms(since)));
        details.insert("lastSettleFrame".into(), frame.unwrap_or(Value::Null));
        if let Value::Object(facts) = facts {
            details.extend(facts);
        }
        self.push(
            &json!({"k": "log", "source": "settle-watch", "message": "still settling",
                          "details": details}),
        );
    }
}
