//! What a core writes on its stderr (`owner.rs`'s `core.stderr {generation, line}`), kept in the shell's log
//! (`tauri-shell.jsonl`, `log.rs`): a structured line (`stderr_event.rs`: a panic, a slow hub job) as `core.<event>`
//! with the core's generation and its fields, any other line as `core.stderr {generation, line}`. Before, the shell
//! logged only a core's start and end, so its diagnostics and its panics were lost.
//!
//! Bounded, so a core that floods its stderr cannot flood the log or push the shell's own lines out of its queue: a plain
//! line is cut to `MAX_LINE_BYTES` (`cut`: the bytes left out), a structured one longer than `MAX_EVENT_BYTES` is kept
//! as a cut plain line, and each generation writes at most `LINES_PER_WINDOW` plain and `EVENTS_PER_WINDOW` structured
//! lines a minute. What it skipped is counted and written as `core.stderrSuppressed {generation, lines, events}` before
//! its first line of a later minute, and once the core is gone (`core.gone`). The log file rotates by size (`log.rs`).

use crate::log;
use crate::relock::Relock;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[allow(dead_code)]
#[path = "../../base/src/stderr_event.rs"]
mod stderr_event;

const MAX_LINE_BYTES: usize = 4 * 1024;
const MAX_EVENT_BYTES: usize = 64 * 1024;
const LINES_PER_WINDOW: u32 = 200;
const EVENTS_PER_WINDOW: u32 = 50;
const WINDOW: Duration = Duration::from_secs(60);
/// Generations followed at once: the live cores, and a straggler whose last lines came after it was gone.
const MAX_TRACKED: usize = 8;

/// One generation's window and what it skipped.
#[derive(Debug, Default)]
struct Tally {
    window: Option<Instant>,
    lines: u32,
    events: u32,
    skipped_lines: u64,
    skipped_events: u64,
    private_block: bool,
}

impl Tally {
    fn suppressed(&mut self, generation: u64) -> Option<(String, Value)> {
        if self.skipped_lines == 0 && self.skipped_events == 0 {
            return None;
        }
        let fields = json!({
            "generation": generation,
            "lines": std::mem::take(&mut self.skipped_lines),
            "events": std::mem::take(&mut self.skipped_events),
        });
        Some(("core.stderrSuppressed".to_owned(), fields))
    }
}

/// The lines each core may still write; pure, so its rules are tested without a log.
#[derive(Debug, Default)]
struct Gate {
    tallies: BTreeMap<u64, Tally>,
}

impl Gate {
    /// What to log, in order, for `line` that core `generation` wrote at `now`.
    fn heard(&mut self, generation: u64, line: &str, now: Instant) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        let structured = if line.len() <= MAX_EVENT_BYTES {
            stderr_event::parse(line)
        } else {
            None
        };
        if !self.tallies.contains_key(&generation) && self.tallies.len() >= MAX_TRACKED {
            // The oldest generation is the one longest gone.
            if let Some((oldest, mut tally)) = self.tallies.pop_first() {
                out.extend(tally.suppressed(oldest));
            }
        }
        let tally = self.tallies.entry(generation).or_default();
        if tally
            .window
            .is_none_or(|start| now.saturating_duration_since(start) >= WINDOW)
        {
            out.extend(tally.suppressed(generation));
            *tally = Tally {
                window: Some(now),
                private_block: tally.private_block,
                ..Tally::default()
            };
        }
        // Track a multi-line key even across the rate limit and window resets.
        let hidden = tally.private_block || line.contains("-----BEGIN ");
        tally.private_block = hidden && !line.contains("-----END ");
        let structured = structured
            .filter(|(event, _)| !hidden && matches!(event.as_str(), "panic" | "hub.slow"));
        match structured {
            Some(_) if tally.events >= EVENTS_PER_WINDOW => tally.skipped_events += 1,
            Some((event, fields)) => {
                tally.events += 1;
                let mut line = Map::new();
                line.insert("generation".into(), generation.into());
                for (key, value) in fields {
                    if key == "generation" || key == "t" {
                        continue;
                    }
                    match value {
                        Value::String(text) => {
                            line.insert(key, Value::String(stderr_event::scrub(&text)));
                        }
                        Value::Number(_) | Value::Null => {
                            line.insert(key, value);
                        }
                        _ => {}
                    }
                }
                out.push((format!("core.{event}"), Value::Object(line)));
            }
            None if tally.lines >= LINES_PER_WINDOW => tally.skipped_lines += 1,
            None => {
                tally.lines += 1;
                let kept = stderr_event::cut(line, MAX_LINE_BYTES);
                let text = if hidden {
                    crate::redact::REDACTED_SECRET.to_owned()
                } else {
                    stderr_event::scrub(kept)
                };
                let mut fields = json!({"generation": generation, "line": text});
                if kept.len() < line.len() {
                    fields["cut"] = json!(line.len() - kept.len());
                }
                out.push(("core.stderr".to_owned(), fields));
            }
        }
        out
    }

    /// Core `generation` is gone: what it skipped and was not written yet. Forgets it.
    fn gone(&mut self, generation: u64) -> Option<(String, Value)> {
        self.tallies.remove(&generation)?.suppressed(generation)
    }
}

static GATE: Mutex<Gate> = Mutex::new(Gate {
    tallies: BTreeMap::new(),
});

/// Core `generation` wrote `line` on its stderr (the owner's stderr thread of that core).
pub(crate) fn heard(generation: u64, line: &str) {
    let lines = GATE.relock().heard(generation, line, Instant::now());
    for (event, fields) in lines {
        log::log(&event, fields);
    }
}

/// Core `generation` and what it ran are gone (`core.gone`).
pub(crate) fn gone(generation: u64) {
    let suppressed = GATE.relock().gone(generation);
    if let Some((event, fields)) = suppressed {
        log::log(&event, fields);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(out: &[(String, Value)]) -> Vec<&str> {
        out.iter().map(|(event, _)| event.as_str()).collect()
    }

    #[test]
    fn plain_lines_are_logged_with_their_generation_and_cut_when_long() {
        let mut gate = Gate::default();
        let now = Instant::now();
        let out = gate.heard(4, "momo-core: the hub skipped a line: eof", now);
        assert_eq!(
            out,
            [(
                "core.stderr".to_owned(),
                json!({"generation": 4, "line": "momo-core: the hub skipped a line: eof"})
            )]
        );
        let long = format!("{}é", "x".repeat(MAX_LINE_BYTES - 1));
        let (_, fields) = gate.heard(4, &long, now).remove(0);
        assert_eq!(fields["line"].as_str().unwrap().len(), MAX_LINE_BYTES - 1);
        assert_eq!(fields["cut"], 2);
    }

    #[test]
    fn the_shell_never_records_credential_lines_or_split_keys() {
        let mut gate = Gate::default();
        let now = Instant::now();
        for line in [
            "MOMO_SESSION_LEASE=private-fixture",
            "Authorization: Bearer private-fixture",
            "token=private-fixture",
            r#"momo-event {"event":"panic","message":"password=private-fixture"}"#,
            "-----BEGIN PRIVATE KEY-----",
            "private-fixture",
            "-----END PRIVATE KEY-----",
        ] {
            let output = gate.heard(1, line, now);
            assert_eq!(output.len(), 1);
            assert!(!output[0].1.to_string().contains("private-fixture"));
        }
        assert_eq!(gate.heard(1, "resumed", now)[0].1["line"], "resumed");
    }

    #[test]
    fn a_panic_and_a_slow_hub_job_become_their_own_events() {
        let mut gate = Gate::default();
        let now = Instant::now();
        let panic = stderr_event::line(
            "panic",
            stderr_event::panic_fields(
                Some("momo-hub"),
                "ThreadId(3)",
                Some("crates/core/src/pool/mod.rs:10:5".into()),
                "index out of bounds",
                "0: momo_core::pool\n",
            ),
        );
        let out = gate.heard(9, &panic, now);
        assert_eq!(events(&out), ["core.panic"]);
        let fields = &out[0].1;
        assert_eq!(fields["generation"], 9);
        assert_eq!(fields["thread"], "momo-hub");
        assert_eq!(fields["location"], "crates/core/src/pool/mod.rs:10:5");
        assert_eq!(fields["message"], "index out of bounds");
        assert_eq!(fields["backtrace"], "0: momo_core::pool\n");
        // A core never names another generation.
        let slow = stderr_event::line(
            "hub.slow",
            json!({"generation": 1, "kind": "pool", "method": "acquire", "ms": 812, "jobMs": 790, "request": 41}),
        );
        assert_eq!(
            gate.heard(9, &slow, now),
            [(
                "core.hub.slow".to_owned(),
                json!({"generation": 9, "kind": "pool", "method": "acquire", "ms": 812, "jobMs": 790, "request": 41})
            )]
        );
    }

    #[test]
    fn a_flood_is_cut_per_minute_and_what_it_skipped_is_written_after() {
        let mut gate = Gate::default();
        let t0 = Instant::now();
        for _ in 0..LINES_PER_WINDOW {
            assert_eq!(events(&gate.heard(2, "noise", t0)), ["core.stderr"]);
        }
        assert!(gate.heard(2, "noise", t0).is_empty());
        assert!(
            gate.heard(2, "noise", t0 + WINDOW - Duration::from_millis(1))
                .is_empty()
        );
        // Structured lines have their own allowance: a panic still gets through a flood of plain lines.
        let panic = stderr_event::line("panic", json!({"message": "boom"}));
        assert_eq!(events(&gate.heard(2, &panic, t0)), ["core.panic"]);
        for _ in 1..EVENTS_PER_WINDOW {
            gate.heard(2, &panic, t0);
        }
        assert!(gate.heard(2, &panic, t0).is_empty());
        // Another core's lines are its own.
        assert_eq!(events(&gate.heard(3, "other", t0)), ["core.stderr"]);
        let next = gate.heard(2, "after", t0 + WINDOW);
        assert_eq!(
            next,
            [
                (
                    "core.stderrSuppressed".to_owned(),
                    json!({"generation": 2, "lines": 2, "events": 1})
                ),
                (
                    "core.stderr".to_owned(),
                    json!({"generation": 2, "line": "after"})
                ),
            ]
        );
        // Gone: what it skipped since is written once, and the generation is forgotten.
        for _ in 0..LINES_PER_WINDOW {
            gate.heard(2, "noise", t0 + WINDOW);
        }
        assert_eq!(
            gate.gone(2),
            Some((
                "core.stderrSuppressed".to_owned(),
                json!({"generation": 2, "lines": 1, "events": 0})
            ))
        );
        assert_eq!(gate.gone(2), None);
        assert_eq!(gate.gone(3), None);
    }

    #[test]
    fn a_long_structured_line_is_kept_as_a_cut_plain_line() {
        let mut gate = Gate::default();
        let line = stderr_event::line("panic", json!({"message": "x".repeat(MAX_EVENT_BYTES)}));
        let out = gate.heard(1, &line, Instant::now());
        assert_eq!(events(&out), ["core.stderr"]);
        assert_eq!(out[0].1["cut"], line.len() - MAX_LINE_BYTES);
    }

    #[test]
    fn only_a_few_generations_are_followed_and_the_oldest_gives_way_with_its_count() {
        let mut gate = Gate::default();
        let t0 = Instant::now();
        for generation in 0..MAX_TRACKED as u64 {
            gate.heard(generation, "line", t0);
        }
        for _ in 0..LINES_PER_WINDOW {
            gate.heard(0, "line", t0);
        }
        let out = gate.heard(100, "line", t0);
        assert_eq!(
            out[0],
            (
                "core.stderrSuppressed".to_owned(),
                json!({"generation": 0, "lines": 1, "events": 0})
            )
        );
        assert_eq!(gate.tallies.len(), MAX_TRACKED);
        assert!(!gate.tallies.contains_key(&0));
    }
}
