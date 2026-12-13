//! Work-board meter shared by native assistant frames and stock omp stdout.
//! Keep counts only. No prompt, tool result or streamed text is retained.

use serde_json::Value;

const IDLE_MS: u64 = 2_000;
const MIN_SAMPLE_MS: u64 = 100;

#[derive(Default)]
pub(super) struct OutputRate {
    // Prefer intervals between chunks. A CLI can send a whole model call in
    // one batch, in which case only time from request to output is observable.
    active_ms: u64,
    started: Option<u64>,
    streamed_ms: u64,
    estimated_time: bool,
    streamed_arguments: bool,
    settled: bool,
    last_delta: Option<u64>,
    interrupted: bool,
    committed: u64,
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
                self.settled = false;
                self.streamed_arguments = false;
            }
            "tool_execution_start" | "auto_compaction_start" => self.pause(),
            _ => {}
        }
    }

    // Never use poll time or a tool's running time as a generation interval.
    fn interval(&self) -> (u64, bool) {
        if self.streamed_ms < MIN_SAMPLE_MS
            && let (Some(start), Some(last)) = (self.started, self.last_delta)
            && last.saturating_sub(start) >= MIN_SAMPLE_MS
        {
            return (last - start, true);
        }
        (self.streamed_ms, false)
    }

    fn pause(&mut self) {
        self.held = self.read();
        let (ms, estimated) = self.interval();
        self.active_ms = self.active_ms.saturating_add(ms);
        self.estimated_time |= estimated;
        self.started = None;
        self.streamed_ms = 0;
        self.interrupted = true;
        self.reported = None;
    }

    /// The session counter already includes this usage. Replace the provisional
    /// output for the rate and stop adding it to the board's live total.
    pub(super) fn commit(&mut self, output: u64, now: u64) {
        // A usage-only update can be the first evidence of hidden output.
        if output > 0 && self.pending_tokens() == 0 {
            self.last_delta = Some(now);
        }
        // Capture the provisional reading before clearing it, even when a
        // backend supplies no final usage.
        self.pause();
        self.settled = true;
        self.committed = self.committed.saturating_add(output);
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
                if !self.interrupted
                    && let Some(last) = self.last_delta
                {
                    match now.checked_sub(last) {
                        Some(ms) if ms <= IDLE_MS => {
                            self.streamed_ms = self.streamed_ms.saturating_add(ms)
                        }
                        _ => self.reported = None,
                    }
                }
                self.streamed_arguments |= !delta.is_empty() && event["type"] == "toolcall_delta";
                self.settled = false;
                self.interrupted = false;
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
                self.pause();
            }
            "token_rate" if !self.interrupted || self.started.is_some() => {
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
        let output = self.committed.saturating_add(self.pending_tokens());
        let (ms, batch) = self.interval();
        let elapsed = self.active_ms.saturating_add(ms);
        let estimated =
            batch || self.estimated_time || (self.pending_bytes > 0 && self.partial_output == 0);
        if output == 0 || elapsed == 0 || (estimated && elapsed < MIN_SAMPLE_MS) {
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
    fn tool_wait_preserves_provisional_output_until_the_turn_ends() {
        let mut rate = OutputRate::default();
        rate.boundary("agent_start", 0);
        let delta = json!({"assistantMessageEvent":{"type":"text_delta","delta":"abcd"}});
        rate.observe("message_update", &delta, 500);
        rate.observe("message_update", &delta, 1000);
        assert_eq!(rate.read(), Some((4.0, true)));
        rate.commit(0, 1100);
        rate.boundary("tool_execution_start", 1200);
        assert_eq!(rate.pending_tokens(), 0);
        assert_eq!(rate.read(), Some((4.0, true)));
        rate.boundary("tool_execution_end", 31000);
        assert_eq!(rate.read(), Some((4.0, true)));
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
