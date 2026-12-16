//! The C5 tab batcher, ready for the lane-to-pool cutover. The hub owns the clock and schedules
//! the next deadline on its own thread. A timer that wakes after a response, restart or earlier
//! flush checks the current deadlines. No timer owns a page sender.

use std::mem;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::remote::events::encoder::BATCH_INTERVAL;
use crate::remote::events::refs::output_text;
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
    /// The lane's tool updates each carry the call's whole output so far (stock omp's `partialResult`), never a piece
    /// of it (an agent lane's `outputDelta`, `agent_lane.rs`).
    whole_outputs: bool,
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
            whole_outputs: false,
        }
    }

    /// Whether the lane's tool updates each carry the call's whole output so far: the omp it spawned is stock's (a
    /// local or WSL omp), not an agent backend whose updates carry only what was added.
    pub fn whole_outputs(&mut self, whole: bool) {
        self.whole_outputs = whole;
    }

    /// Input is a classified agent event with bookkeeping removed and the run overlay applied.
    pub fn event(&mut self, event: Value, now: Instant) {
        if event["type"] == "tool_execution_update" {
            if let Some(index) = self
                .whole_outputs
                .then(|| superseded(&self.events.frames, &event))
                .flatten()
            {
                // The later update holds all of the earlier one's output and the renderer keeps only the latest.
                self.events.frames.remove(index);
            } else if self.events.frames.len() >= 1000 {
                return;
            }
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

/// The batch's update `update` replaces: the last frame of the same call, when it is an update whose output the new one
/// starts with. Anything else of the call between them (its start, its end) keeps both.
fn superseded(frames: &[Value], update: &Value) -> Option<usize> {
    let call = update.get("toolCallId")?.as_str()?;
    let text = output_text(update)?;
    let index = frames
        .iter()
        .rposition(|frame| frame.get("toolCallId").and_then(Value::as_str) == Some(call))?;
    let earlier = &frames[index];
    (earlier["type"] == "tool_execution_update" && text.starts_with(output_text(earlier)?))
        .then_some(index)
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

    fn update(call: &str, text: &str) -> Value {
        json!({"type": "tool_execution_update", "toolCallId": call, "toolName": "bash",
            "args": {"command": "cargo build --workspace"},
            "partialResult": {"content": [{"type": "text", "text": text}], "details": {}}})
    }

    fn texts(events: &[Value]) -> Vec<(&str, &str)> {
        events
            .iter()
            .map(|event| {
                let text = event["partialResult"]["content"][0]["text"]
                    .as_str()
                    .unwrap_or("");
                (event["type"].as_str().unwrap(), text)
            })
            .collect()
    }

    fn drained(drain: &mut EventDrain) -> Vec<Value> {
        let mut out = Vec::new();
        drain.flush(&mut |batch| {
            if let Batch::Events(events) = batch {
                out.extend(events);
            }
        });
        out
    }

    #[test]
    fn a_stock_lane_keeps_only_a_calls_latest_output_of_a_batch() {
        let mut drain = EventDrain::new(Duration::from_millis(32));
        drain.whole_outputs(true);
        let now = Instant::now();
        let start = json!({"type": "tool_execution_start", "toolCallId": "c1"});
        for event in [
            start.clone(),
            update("c1", "a"),
            json!({"type": "message_update"}),
            update("c1", "ab"),
            update("c2", "x"),
            update("c1", "ab"),
            update("c1", "abc"),
        ] {
            drain.event(event, now);
        }
        assert_eq!(
            texts(&drained(&mut drain)),
            [
                ("tool_execution_start", ""),
                ("message_update", ""),
                ("tool_execution_update", "x"),
                ("tool_execution_update", "abc"),
            ]
        );
        // A full batch replaces a call's update instead of dropping the newest.
        for lines in 0..1200 {
            drain.event(update("c1", &"line\n".repeat(lines)), now);
        }
        assert_eq!(
            texts(&drained(&mut drain)),
            [("tool_execution_update", "line\n".repeat(1199).as_str())]
        );
    }

    /// Only an update that holds the whole output of the one before replaces it: never across the call's own start or
    /// end, never an output that changed, and never on an agent lane, whose updates are pieces of the output.
    #[test]
    fn an_update_that_does_not_hold_the_last_ones_output_keeps_it() {
        let now = Instant::now();
        let end = json!({"type": "tool_execution_end", "toolCallId": "c1"});
        let mut stock = EventDrain::new(Duration::from_millis(32));
        stock.whole_outputs(true);
        for event in [
            update("c1", "abc"),
            update("c1", "xyz"),
            update("c1", "xy"),
            end.clone(),
            update("c1", "xyz!"),
            json!({"type": "tool_execution_update", "toolCallId": "c1", "partialResult": {"content": [], "details": {}}}),
            update("c1", "xyz!?"),
        ] {
            stock.event(event, now);
        }
        assert_eq!(drained(&mut stock).len(), 7);
        let mut agent = EventDrain::new(Duration::from_millis(32));
        for piece in [".", "..", "...", "...."] {
            agent.event(update("c1", piece), now);
        }
        assert_eq!(
            texts(&drained(&mut agent)),
            [".", "..", "...", "...."].map(|piece| ("tool_execution_update", piece))
        );
    }

    /// A minute of a build that writes a line every 33 ms (116 KB of output): every update carries the whole output so
    /// far, about 105 MB in all. What reaches a window is the output once and a whole copy now and then, and the window
    /// rebuilds every update the batches carry exactly.
    #[test]
    fn a_minute_of_build_output_reaches_a_window_in_linear_bytes_and_whole() {
        use crate::remote::events::slim::{PageOutputs, PageOutputsReader};
        let line = |index: usize| {
            format!("[{index:>4}/1818] Compiling momo-crate-{index:<5} v0.1.0 (native/crates/x)\n")
        };
        let mut drain = EventDrain::new(Duration::from_millis(32));
        drain.whole_outputs(true);
        let (mut outputs, mut page) = (PageOutputs::default(), PageOutputsReader::default());
        let started = Instant::now();
        let mut output = String::new();
        let (mut stock_bytes, mut sent_bytes, mut batches) = (0, 0, 0);
        let mut latest = String::new();
        let mut send = |events: Vec<Value>, latest: &str| {
            let mut events = events;
            outputs.encode(&mut events, 0);
            sent_bytes += serde_json::to_vec(&events).unwrap().len();
            batches += 1;
            let rebuilt = page.read(&events);
            assert_eq!(rebuilt.len(), events.len());
            assert_eq!(
                rebuilt.last().unwrap()["partialResult"]["content"][0]["text"],
                latest
            );
        };
        for index in 0..1818 {
            let now = started + Duration::from_millis(33 * index as u64);
            while let Some(due) = drain.deadline().filter(|&due| due <= now) {
                let mut out = Vec::new();
                drain.tick(due, &mut |batch| out.push(batch));
                for batch in out {
                    if let Batch::Events(events) = batch {
                        send(events, &latest);
                    }
                }
            }
            output.push_str(&line(index));
            let event = update("c1", &output);
            stock_bytes += serde_json::to_vec(&event).unwrap().len();
            latest.clone_from(&output);
            drain.event(event, now);
        }
        let mut last = Vec::new();
        drain.flush(&mut |batch| last.push(batch));
        for batch in last {
            if let Batch::Events(events) = batch {
                send(events, &latest);
            }
        }
        assert!(
            (116_000..120_000).contains(&output.len()),
            "{}",
            output.len()
        );
        assert!(stock_bytes > 100_000_000, "{stock_bytes}");
        assert!(
            sent_bytes < 1_000_000,
            "{sent_bytes} of {stock_bytes} in {batches} batches"
        );
        assert!(sent_bytes * 20 < stock_bytes);
        eprintln!(
            "a minute of build output: {stock_bytes} bytes as omp sent it, {sent_bytes} to the window in {batches} batches"
        );
    }
}
