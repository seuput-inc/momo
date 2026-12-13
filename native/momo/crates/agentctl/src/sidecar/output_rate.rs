//! Work-board meter shared by native assistant frames and stock omp stdout.
//! Keep counts only. No prompt, tool result or streamed text is retained.

use serde_json::Value;

const MIN_SAMPLE_MS: u64 = 100;

#[derive(Default)]
pub(super) struct OutputRate {
    // A receipt covers the whole request, including silent reasoning before
    // or between deltas. Freeze its clock across tools even if usage comes later.
    started: Option<u64>,
    last_delta: Option<u64>,
    pending_ms: u64,
    committed_ms: u64,
    committed: u64,
    estimated_time: bool,
    streamed_arguments: bool,
    settled: bool,
    pending_bytes: u64,
    partial_output: u64,
    reported: Option<f64>,
    held: Option<(f64, bool)>,
}

impl OutputRate {
    pub(super) fn boundary(&mut self, ty: &str, now: u64) {
        match ty {
            "agent_start" => {
                *self = Self {
                    started: Some(now),
                    ..Self::default()
                }
            }
            "agent_end" => *self = Self::default(),
            "tool_execution_end" | "auto_compaction_end" => {
                self.started = Some(now);
                self.reported = None;
                self.settled = false;
                self.streamed_arguments = false;
            }
            "tool_execution_start" | "auto_compaction_start" => self.pause(now),
            _ => {}
        }
    }

    fn elapsed(&self, end: Option<u64>) -> u64 {
        let current = match (self.started, end) {
            (Some(start), Some(end)) => end.saturating_sub(start),
            _ => 0,
        };
        self.pending_ms.saturating_add(current)
    }

    fn pause(&mut self, now: u64) {
        self.pending_ms = self.elapsed(Some(now));
        self.started = None;
        self.last_delta = None;
        self.held = self.read();
    }

    /// Replace the provisional count and its time together. A receipt without
    /// a measurable interval must never borrow time from an earlier request.
    pub(super) fn commit(&mut self, output: u64, now: u64) {
        self.held = self.read();
        // Repeated stock usage adds no time. New output can be the first
        // evidence of a hidden tail, up to (but never beyond) a tool boundary.
        let end = if output > self.partial_output {
            Some(now)
        } else {
            self.last_delta
        };
        let ms = self.elapsed(end);
        if output > 0 && ms >= MIN_SAMPLE_MS {
            self.committed = self.committed.saturating_add(output);
            self.committed_ms = self.committed_ms.saturating_add(ms);
            self.estimated_time |= self.pending_bytes == 0 || self.last_delta.is_none();
        }
        // A fast tool may already have returned before the preceding usage
        // arrives. Keep timing the next call from where this receipt stops.
        let resumed = self.pending_ms > 0 && self.started.is_some() && self.last_delta.is_none();
        self.started = resumed.then_some(now);
        self.last_delta = None;
        self.pending_ms = 0;
        self.settled = !resumed;
        self.pending_bytes = 0;
        self.partial_output = 0;
    }

    pub(super) fn observe(&mut self, ty: &str, frame: &Value, now: u64) {
        match ty {
            "message_update" => {
                let event = &frame["assistantMessageEvent"];
                // Stock may repeat the current message's cumulative usage in
                // every frame. Native delta envelopes omit it.
                let output = frame["message"]["usage"]["output"]
                    .as_u64()
                    .or_else(|| event["partial"]["usage"]["output"].as_u64())
                    .unwrap_or_default();
                let delta = match event["type"].as_str() {
                    Some("text_delta" | "thinking_delta" | "toolcall_delta") => {
                        event["delta"].as_str().unwrap_or_default()
                    }
                    _ => "",
                };
                if delta.is_empty() && output <= self.partial_output {
                    return;
                }
                self.partial_output = self.partial_output.max(output);
                self.started.get_or_insert(now);
                self.streamed_arguments |= !delta.is_empty() && event["type"] == "toolcall_delta";
                self.settled = false;
                self.last_delta = Some(now);
                self.pending_bytes = self.pending_bytes.saturating_add(delta.len() as u64);
            }
            "message_end" if frame["message"]["role"] == "assistant" => {
                // Codex app-server and Antigravity ACP supply complete input.
                // Claude and Direct can repeat previously streamed arguments here.
                if !self.streamed_arguments && !self.settled {
                    for block in frame["message"]["content"].as_array().into_iter().flatten() {
                        if block["type"] == "toolCall"
                            && block["arguments"]
                                .as_object()
                                .is_some_and(|args| !args.is_empty())
                        {
                            let bytes = block["arguments"].to_string().len() as u64;
                            self.pending_bytes = self.pending_bytes.saturating_add(bytes);
                            self.last_delta = Some(now);
                        }
                    }
                }
                self.pause(now);
            }
            "token_rate" if self.started.is_some() => {
                self.reported = frame["rate"]
                    .as_f64()
                    .filter(|rate| *rate > 0.0)
                    .or(self.reported);
            }
            _ => self.boundary(ty, now),
        }
    }

    pub(super) fn pending_tokens(&self) -> u64 {
        if self.partial_output > 0 {
            self.partial_output
        } else {
            // Round once per request, never once per tiny UTF-8 fragment.
            self.pending_bytes.div_ceil(4)
        }
    }

    // Polling and tool waits never age a turn's sample. Only output changes
    // the average, and agent_start / agent_end clear even the fallback.
    pub(super) fn read(&self) -> Option<(f64, bool)> {
        self.reported
            .map(|rate| (rate, false))
            .or_else(|| self.average())
            .or(self.held)
    }

    fn average(&self) -> Option<(f64, bool)> {
        let mut output = self.committed;
        let mut elapsed = self.committed_ms;
        let mut estimated = self.estimated_time;
        let ms = self.elapsed(self.last_delta);
        if ms >= MIN_SAMPLE_MS && self.pending_tokens() > 0 {
            output = output.saturating_add(self.pending_tokens());
            elapsed = elapsed.saturating_add(ms);
            estimated |= self.partial_output == 0 || self.pending_bytes == 0;
        }
        if output == 0 {
            return None;
        }
        Some((output as f64 * 1000.0 / elapsed as f64, estimated))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_short_visible_tail_does_not_set_the_clock_for_hidden_output() {
        let mut rate = OutputRate::default();
        rate.boundary("agent_start", 0);
        let delta = json!({"assistantMessageEvent":{"type":"text_delta","delta":"abcd"}});
        rate.observe("message_update", &delta, 32_000);
        rate.observe("message_update", &delta, 33_000);
        rate.observe(
            "message_end",
            &json!({"message":{"role":"assistant"}}),
            33_000,
        );
        rate.boundary("tool_execution_start", 33_000);
        rate.commit(1320, 45_000);
        assert_eq!(rate.read().unwrap().0, 40.0);
        rate.boundary("tool_execution_end", 63_000);
        assert_eq!(rate.read().unwrap().0, 40.0);
        rate.commit(80, 65_000);
        assert_eq!(rate.read().unwrap().0, 40.0);
    }

    #[test]
    fn a_receipt_after_tool_return_keeps_the_next_calls_reasoning_time() {
        let mut rate = OutputRate::default();
        rate.boundary("agent_start", 0);
        rate.boundary("tool_execution_start", 1000);
        rate.boundary("tool_execution_end", 11_000);
        rate.commit(40, 11_010);
        let delta = json!({"assistantMessageEvent":{"type":"text_delta","delta":"abcd"}});
        rate.observe("message_update", &delta, 43_000);
        rate.observe("message_update", &delta, 44_000);
        rate.commit(1320, 44_000);
        assert_eq!(rate.read().unwrap().0, 40.0);
    }

    #[test]
    fn usage_after_a_silent_gap_and_an_instant_batch_never_borrow_previous_time() {
        let mut rate = OutputRate::default();
        rate.boundary("agent_start", 0);
        let delta = json!({"assistantMessageEvent":{"type":"thinking_delta","delta":"abcd"}});
        rate.observe("message_update", &delta, 500);
        rate.observe("message_update", &delta, 1000);
        let usage = json!({"assistantMessageEvent":{"partial":{"usage":{"output":1320}}}});
        rate.observe("message_update", &usage, 33_000);
        assert_eq!(rate.read().unwrap().0, 40.0);
        rate.commit(1320, 35_000);
        rate.boundary("tool_execution_start", 35_000);
        rate.boundary("tool_execution_end", 40_000);
        rate.observe("message_update", &usage, 40_001);
        assert_eq!(rate.pending_tokens(), 1320);
        assert_eq!(rate.read().unwrap().0, 40.0);
        rate.commit(1320, 40_001);
        assert_eq!(rate.read().unwrap().0, 40.0);
    }

    #[test]
    fn tool_wait_preserves_provisional_output_until_the_turn_ends() {
        let mut rate = OutputRate::default();
        rate.boundary("agent_start", 0);
        let delta = json!({"assistantMessageEvent":{"type":"text_delta","delta":"abcd"}});
        rate.observe("message_update", &delta, 500);
        rate.observe("message_update", &delta, 1000);
        assert_eq!(rate.read(), Some((2.0, true)));
        rate.commit(0, 1100);
        rate.boundary("tool_execution_start", 1200);
        assert_eq!(rate.pending_tokens(), 0);
        assert_eq!(rate.read(), Some((2.0, true)));
        rate.boundary("tool_execution_end", 31000);
        assert_eq!(rate.read(), Some((2.0, true)));
        rate.boundary("agent_end", 32000);
        assert_eq!(rate.read(), None);
    }

    #[test]
    fn repeated_partials_and_delayed_usage_do_not_dilute_the_turn_average() {
        let mut rate = OutputRate::default();
        rate.boundary("agent_start", 1000);
        let usage = json!({"assistantMessageEvent":{"partial":{"usage":{"output":20}}}});
        rate.observe("message_update", &usage, 2000);
        assert_eq!(rate.read(), Some((20.0, true)));
        rate.observe("message_update", &usage, 4000);
        assert_eq!(rate.read(), Some((20.0, true)));
        rate.commit(20, 4500);
        assert_eq!(rate.read(), Some((20.0, true)));
    }
}
