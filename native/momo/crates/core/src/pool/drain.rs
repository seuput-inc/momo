//! The C5 tab batcher, ready for the lane-to-pool cutover. The hub owns the clock and schedules
//! the next deadline on its own thread. A timer that wakes after a response, restart or earlier
//! flush checks the current deadlines. No timer owns a page sender.

use std::mem;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::remote::events::encoder::BATCH_INTERVAL;
use crate::remote::events::slim::slim_subagent_frame;

pub enum Batch {
    Subagents(Vec<Value>),
    Events(Vec<Value>),
}

#[derive(Default)]
struct Pending {
    frames: Vec<Value>,
    deadline: Option<Instant>,
}

impl Pending {
    fn push(&mut self, frame: Value, now: Instant, interval: Duration) {
        self.deadline.get_or_insert_with(|| now + interval);
        self.frames.push(frame);
    }

    fn take(&mut self) -> Vec<Value> {
        self.deadline = None;
        mem::take(&mut self.frames)
    }

    fn due(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|deadline| deadline <= now)
    }
}

pub struct EventDrain {
    interval: Duration,
    events: Pending,
    subagents: Pending,
}

impl Default for EventDrain {
    fn default() -> Self {
        let configured = std::env::var("MOMO_TEST_BATCH_INTERVAL_MS")
            .or_else(|_| std::env::var("MOMO_TEST_EVENT_BATCH_MS"))
            .ok();
        Self::new(batch_interval(configured.as_deref()))
    }
}

fn batch_interval(configured: Option<&str>) -> Duration {
    // Node's setTimeout truncates fractional delays and clamps out-of-range delays to 1 ms.
    match configured.and_then(|value| value.trim().parse::<f64>().ok()) {
        Some(ms) if ms != 0.0 && !ms.is_nan() => {
            Duration::from_millis(if (1.0..=f64::from(i32::MAX)).contains(&ms) {
                ms as u64
            } else {
                1
            })
        }
        _ => BATCH_INTERVAL,
    }
}

impl EventDrain {
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            events: Pending::default(),
            subagents: Pending::default(),
        }
    }

    /// Input is a classified agent event with bookkeeping removed and the run overlay applied.
    pub fn event(&mut self, event: Value, now: Instant) {
        if self.events.frames.len() >= 1000 && event["type"] == "tool_execution_update" {
            return;
        }
        self.events.push(event, now, self.interval);
    }

    pub fn subagent(&mut self, frame: Value, now: Instant) {
        let frame = slim_subagent_frame(&frame).unwrap_or(frame);
        self.subagents.push(frame, now, self.interval);
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.events
            .deadline
            .into_iter()
            .chain(self.subagents.deadline)
            .min()
    }

    /// A hub timer woke. An events batch pulls forward any subagent frames buffered by that job.
    pub fn tick(&mut self, now: Instant, send: &mut impl FnMut(Batch)) {
        if self.events.due(now) {
            self.flush(send);
        } else if self.subagents.due(now) {
            self.flush_subagents(send);
        }
    }

    /// Before prompt_result, session_settled and an ask/form, main flushes pending agent events.
    /// Subagents alone keep their own deadline on those boundaries.
    pub fn flush_events(&mut self, send: &mut impl FnMut(Batch)) {
        if !self.events.frames.is_empty() {
            self.flush(send);
        }
    }

    /// An attachment leaving still receives the subagent frames buffered while it was shown.
    pub fn flush_subagents(&mut self, send: &mut impl FnMut(Batch)) {
        let frames = self.subagents.take();
        if !frames.is_empty() {
            send(Batch::Subagents(frames));
        }
    }

    /// Before a response, restart or exit. The pool sends these batches in callback order.
    pub fn flush(&mut self, send: &mut impl FnMut(Batch)) {
        self.flush_subagents(send);
        let events = self.events.take();
        if !events.is_empty() {
            send(Batch::Events(events));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn page_replay_interval_and_default() {
        assert_eq!(batch_interval(Some("400")), Duration::from_millis(400));
        for invalid in [None, Some(""), Some("0"), Some("NaN")] {
            assert_eq!(batch_interval(invalid), Duration::from_millis(32));
        }
        assert_eq!(batch_interval(Some("-4")), Duration::from_millis(1));
    }

    #[test]
    fn replay_matches_the_node_batchers_at_every_boundary() {
        let replay: Value = serde_json::from_str(include_str!("drain-cases.json")).unwrap();
        let frames = &replay["frames"];
        let mut drain = EventDrain::new(Duration::from_millis(32));
        let mut now = Instant::now();
        let mut sent = Vec::new();
        for step in replay["steps"].as_array().unwrap() {
            let mut send = |batch| {
                let (kind, frames) = match batch {
                    Batch::Subagents(frames) => ("subagents", frames),
                    Batch::Events(frames) => ("events", frames),
                };
                let row = std::iter::once(json!(kind)).chain(frames).collect();
                sent.push(crate::remote::events::js::stringify(&Value::Array(row)));
            };
            match step[0].as_str().unwrap() {
                "event" => drain.event(frames[step[1].as_str().unwrap()].clone(), now),
                "subagent" => drain.subagent(frames[step[1].as_str().unwrap()].clone(), now),
                "advance" => {
                    now += Duration::from_millis(step[1].as_u64().unwrap());
                    while let Some(deadline) = drain.deadline().filter(|&due| due <= now) {
                        drain.tick(deadline, &mut send);
                    }
                }
                "settle" => drain.flush_events(&mut send),
                "detach" => drain.flush_subagents(&mut send),
                "restart" | "response" => drain.flush(&mut send),
                "expect" => {
                    let expected: Vec<_> = step.as_array().unwrap()[1..]
                        .iter()
                        .map(|row| {
                            let names = row.as_array().unwrap();
                            let row = std::iter::once(names[0].clone())
                                .chain(
                                    names[1..]
                                        .iter()
                                        .map(|name| frames[name.as_str().unwrap()].clone()),
                                )
                                .collect();
                            crate::remote::events::js::stringify(&Value::Array(row))
                        })
                        .collect();
                    assert_eq!(mem::take(&mut sent), expected);
                }
                op => panic!("unknown replay step {op}"),
            }
        }
    }

    #[test]
    fn backpressure_only_discards_intermediate_tool_updates_from_a_full_batch() {
        let mut drain = EventDrain::default();
        let now = Instant::now();
        for _ in 0..1000 {
            drain.event(json!({"type":"tool_execution_update"}), now);
        }
        for ty in ["tool_execution_update", "message_update", "agent_end"] {
            drain.event(json!({"type":ty}), now);
        }
        let mut batches = 0;
        drain.flush(&mut |batch| {
            batches += 1;
            let Batch::Events(events) = batch else {
                panic!("expected agent events")
            };
            assert_eq!(events.len(), 1002);
            assert_eq!(events[1000]["type"], "message_update");
            assert_eq!(events[1001]["type"], "agent_end");
        });
        assert_eq!(batches, 1);
        assert_eq!(drain.deadline(), None);
    }
}
