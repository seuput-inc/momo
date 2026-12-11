//! A page's launch timing mark (`runtime:startup-mark`, B3-37; was main's `runtime.ipcPort` `startupMark`,
//! `src/main/startup-timing.ts`). The core admits the mark and asks here twice on the shell's port (`core_ipc.rs`
//! `port_ask`, `crates/core/src/ipc/runtime.rs`):
//!
//! - `runtime.startupMark {mark}` claims the mark for this launch of main and answers main's clock, `{elapsed}` in
//!   milliseconds since the shell started Node (main's `performance.now()` counted from about then), or null when this
//!   launch already wrote it. The shell outlives a core restart, so a reloaded page after one writes nothing again, as
//!   main's checkpoint kept it. A new Node starts a new launch (`node_started`), as a new main started a new checkpoint.
//! - `runtime.startupStep {phase, step, report}` moves the hang watchdog's step (`super::mark`, main's `markMainStep`)
//!   and writes the core's report with main's context (`native_sink::write_runtime_line`), in that order, as main did.

use std::sync::Mutex;
use std::time::Instant;

use serde_json::{Value, json};

use crate::wire::WireError;

/// The marks one launch of main has written, and when it started.
struct Launch {
    started: Instant,
    written: Vec<String>,
}

impl Launch {
    fn new(started: Instant) -> Self {
        Self {
            started,
            written: Vec::new(),
        }
    }

    /// Main's clock at `now` for a mark not yet written in this launch, which is written from here on.
    fn claim(&mut self, mark: &str, now: Instant) -> Option<f64> {
        if self.written.iter().any(|written| written == mark) {
            return None;
        }
        self.written.push(mark.to_owned());
        Some(now.saturating_duration_since(self.started).as_secs_f64() * 1000.0)
    }
}

static LAUNCH: Mutex<Option<Launch>> = Mutex::new(None);

/// The shell started Node: main's clock and its written marks start again.
pub(crate) fn node_started() {
    *LAUNCH.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(Launch::new(Instant::now()));
}

pub(crate) fn asks(method: &str) -> bool {
    matches!(method, "runtime.startupMark" | "runtime.startupStep")
}

/// Answers the core's `method` ask. A blocking worker: the log line is only handed to the core.
pub(crate) fn run(method: &str, params: &Value) -> Result<Value, WireError> {
    let text = |key: &str| {
        params[key]
            .as_str()
            .ok_or_else(|| WireError::new("invalid", format!("{method}: no {key}")))
    };
    match method {
        "runtime.startupMark" => {
            let mark = text("mark")?;
            let now = Instant::now();
            let mut launch = LAUNCH.lock().unwrap_or_else(|poison| poison.into_inner());
            // No Node yet: main's clock starts with the first mark.
            let launch = launch.get_or_insert_with(|| Launch::new(now));
            Ok(launch
                .claim(mark, now)
                .map_or(Value::Null, |elapsed| json!({ "elapsed": elapsed })))
        }
        "runtime.startupStep" => {
            super::mark(text("phase")?, text("step")?);
            crate::native_sink::write_runtime_line(params["report"].clone());
            Ok(Value::Null)
        }
        _ => Err(WireError::new("unknown_method", method)),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_launch_claims_each_mark_once_on_its_own_clock() {
        let started = Instant::now();
        let mut launch = Launch::new(started);
        let later = started + Duration::from_millis(1_250);
        assert_eq!(launch.claim("renderer-mounted", later), Some(1_250.0));
        assert_eq!(launch.claim("renderer-mounted", later), None);
        assert_eq!(launch.claim("first-run-check", started), Some(0.0));
        // A new launch of main writes its marks again.
        let mut next = Launch::new(later);
        assert_eq!(next.claim("renderer-mounted", later), Some(0.0));
    }

    #[test]
    fn asks_need_their_fields() {
        assert!(asks("runtime.startupMark") && asks("runtime.startupStep"));
        assert!(!asks("runtime.ipcPort"));
        for (method, params) in [
            ("runtime.startupMark", json!({})),
            ("runtime.startupStep", json!({"phase": "startup"})),
        ] {
            assert_eq!(run(method, &params).unwrap_err().code, "invalid");
        }
    }
}
