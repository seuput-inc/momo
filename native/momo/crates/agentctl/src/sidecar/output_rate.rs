//! Work-board meter shared by native assistant frames and stock omp stdout.
//! Keep counts only. No prompt, tool result or streamed text is retained.

use serde_json::Value;

const IDLE_MS: u64 = 2_000;

#[derive(Default)]
pub(super) struct OutputRate {
    // A turn may span many model calls. Only intervals between successive
    // output chunks of the same generation count towards its time.
    active_ms: u64,
    last_delta: Option<u64>,
    interrupted: bool,
    committed: u64,
    pending_bytes: u64,
    partial_output: u64,
    reported: Option<(u64, f64)>,
}

impl OutputRate {
    pub(super) fn boundary(&mut self, ty: &str) {
        match ty {
            "agent_start" | "agent_end" => *self = Self::default(),
            "tool_execution_start" | "auto_compaction_start" => self.pause(),
            _ => {}
        }
    }

    fn pause(&mut self) {
        self.interrupted = true;
        self.reported = None;
    }

    /// The session counter already includes this usage. Replace the provisional
    /// output for the rate and stop adding it to the board's live total.
    pub(super) fn commit(&mut self, output: u64) {
        self.committed = self.committed.saturating_add(output);
        self.pending_bytes = 0;
        self.partial_output = 0;
        self.pause();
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
                self.partial_output = self.partial_output.max(output);
                if !matches!(
                    event["type"].as_str(),
                    Some("text_delta" | "thinking_delta" | "toolcall_delta")
                ) {
                    return;
                }
                let Some(delta) = event["delta"].as_str().filter(|s| !s.is_empty()) else {
                    return;
                };
                if !self.interrupted
                    && let Some(last) = self.last_delta
                {
                    match now.checked_sub(last) {
                        Some(ms) if ms <= IDLE_MS => {
                            self.active_ms = self.active_ms.saturating_add(ms)
                        }
                        _ => self.reported = None,
                    }
                }
                self.interrupted = false;
                self.last_delta = Some(now);
                self.pending_bytes = self.pending_bytes.saturating_add(delta.len() as u64);
            }
            "message_end" if frame["message"]["role"] == "assistant" => self.pause(),
            "token_rate" if !self.interrupted => {
                self.reported = frame["rate"]
                    .as_f64()
                    .filter(|rate| *rate > 0.0)
                    .map(|rate| (now, rate))
            }
            _ => self.boundary(ty),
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

    pub(super) fn read(&self, now: u64) -> Option<(f64, bool)> {
        // Stock can report a rate even when no text is visible (e.g. hidden thinking).
        // Its bridge only emits changes, so continued output also refreshes the sample.
        if let Some((at, rate)) = self.reported
            && now.checked_sub(self.last_delta.unwrap_or(at).max(at))? <= IDLE_MS
        {
            return Some((rate, false));
        }
        if now.checked_sub(self.last_delta?)? > IDLE_MS {
            return None;
        }
        let output = self.committed.saturating_add(self.pending_tokens());
        let estimated = self.pending_bytes > 0 && self.partial_output == 0;
        if output == 0 || self.active_ms == 0 || (estimated && self.active_ms < 100) {
            return None;
        }
        Some((output as f64 * 1000.0 / self.active_ms as f64, estimated))
    }
}
