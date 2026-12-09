//! The stall watchdog of a non-omp tab's running turn (`TurnStallWatchdog`).
//!
//! A CLI or API backend ends a turn with `TurnFinished`. When that end never comes (its process died without one, the
//! task reading it panicked, a server that stays up but answers nothing), the tab would show the turn running forever
//! and every worker or bot waiting on it would wait forever too. The lane asks this watchdog every
//! [`CHECK_EVERY`] while a turn runs:
//!
//! - **Lost**: the backend says what would end the turn is gone (`TurnLiveness::alive == false`) and nothing arrived
//!   for [`LOST_GRACE_MS`] (time for the end already on its way): the turn ends now, as failed.
//! - **Stalled**: no event and no output for [`STALL_MS`] while nothing runs, or [`WORKING_STALL_MS`] while a tool or
//!   a background task runs: the turn is stopped (the backend's own interrupt) with a warning.
//! - **Force end**: a stopped turn that still has not ended [`FORCE_GRACE_MS`] later ends as failed.
//!
//! What counts as activity is every event the lane accepted for the turn and whatever the backend itself read
//! (`TurnLiveness::quiet_ms`: a CLI's stream line that is no event, such as Claude Code's thinking-token counts). A
//! turn waiting on the person (an open approval card) is never stalled. The backends' own bounds are shorter (Claude
//! Code's reader: 5 min idle, 15 min in a tool), so for them this is the last line. A Claude Code turn waiting on a
//! background task Claude Code still reports running, or on its `ScheduleWakeup`, is no stall: its reader looks again
//! every 30 min and counts the reported task as a sign of life (`TurnLiveness::quiet_ms`), so the task is never ended
//! for its silence (#232).

use std::collections::HashSet;
use std::time::Duration;

use crate::agent::{AgentEvent, TurnLiveness};

/// How often the lane asks.
pub(in crate::sidecar) const CHECK_EVERY: Duration = Duration::from_secs(30);
/// The end of a turn whose backend task is gone may still be on its way through the channel this long.
pub(super) const LOST_GRACE_MS: u64 = 30_000;
/// Silence of a turn with nothing running that is read as stalled.
pub(super) const STALL_MS: u64 = 20 * 60_000;
/// Silence of a turn with a tool or background task running that is read as stalled.
pub(super) const WORKING_STALL_MS: u64 = 90 * 60_000;
/// How long a stopped stalled turn has to end before the lane ends it.
pub(super) const FORCE_GRACE_MS: u64 = 60_000;

/// The notice codes of the watchdog's events (`notice_level`: the warning is no error).
pub(in crate::sidecar) const STALL_WARNING: &str = "turn_stalled_warning";
pub(in crate::sidecar) const STALLED: &str = "turn_stalled";
pub(in crate::sidecar) const LOST: &str = "turn_process_lost";

/// What the lane does after a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::sidecar) enum StallStep {
    Quiet,
    /// The backend task is gone: end the turn as failed.
    Lost {
        quiet_ms: u64,
    },
    /// Silent too long: stop the turn.
    Stalled {
        quiet_ms: u64,
        working: bool,
    },
    /// Stopped and still not ended: end it as failed.
    ForceEnd {
        quiet_ms: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Watching,
    Stopping { at_ms: u64 },
    Done,
}

#[derive(Debug)]
pub(in crate::sidecar) struct TurnStallWatchdog {
    /// The turn generation watched; another one starts the watch afresh.
    turn_gen: Option<u64>,
    last_event_ms: u64,
    tools: HashSet<String>,
    stage: Stage,
}

impl Default for TurnStallWatchdog {
    fn default() -> Self {
        Self {
            turn_gen: None,
            last_event_ms: 0,
            tools: HashSet::new(),
            stage: Stage::Watching,
        }
    }
}

impl TurnStallWatchdog {
    fn follow(&mut self, turn_gen: u64, now_ms: u64) {
        if self.turn_gen != Some(turn_gen) {
            self.turn_gen = Some(turn_gen);
            self.last_event_ms = now_ms;
            self.tools.clear();
            self.stage = Stage::Watching;
        }
    }

    /// An event the lane accepted as turn `turn_gen`'s.
    pub(in crate::sidecar) fn observe(&mut self, event: &AgentEvent, turn_gen: u64, now_ms: u64) {
        self.follow(turn_gen, now_ms);
        self.last_event_ms = self.last_event_ms.max(now_ms);
        match event {
            AgentEvent::ToolCallStarted { call_id, .. } => {
                self.tools.insert(call_id.clone());
            }
            AgentEvent::ToolCallFinished { call_id, .. } => {
                self.tools.remove(call_id);
            }
            AgentEvent::TurnFinished { .. } => {
                self.tools.clear();
                self.stage = Stage::Watching;
            }
            _ => {}
        }
    }

    /// One check of turn `turn_gen` (`in_flight`: the lane still waits for its end). `waiting_on_person`: an
    /// approval card is open. `liveness`: the backend's word, when it has one.
    pub(in crate::sidecar) fn check(
        &mut self,
        now_ms: u64,
        turn_gen: u64,
        in_flight: bool,
        waiting_on_person: bool,
        liveness: Option<TurnLiveness>,
    ) -> StallStep {
        if !in_flight {
            self.turn_gen = None;
            return StallStep::Quiet;
        }
        self.follow(turn_gen, now_ms);
        if waiting_on_person {
            self.last_event_ms = now_ms;
            return StallStep::Quiet;
        }
        let since_event = now_ms.saturating_sub(self.last_event_ms);
        if self.stage == Stage::Done {
            return StallStep::Quiet;
        }
        if liveness.is_some_and(|l| !l.alive) && since_event >= LOST_GRACE_MS {
            self.stage = Stage::Done;
            return StallStep::Lost {
                quiet_ms: since_event,
            };
        }
        let quiet_ms = liveness.map_or(since_event, |l| since_event.min(l.quiet_ms));
        let working = !self.tools.is_empty() || liveness.is_some_and(|l| l.working);
        match self.stage {
            Stage::Watching => {
                let bound = if working { WORKING_STALL_MS } else { STALL_MS };
                if quiet_ms < bound {
                    return StallStep::Quiet;
                }
                self.stage = Stage::Stopping { at_ms: now_ms };
                StallStep::Stalled { quiet_ms, working }
            }
            Stage::Stopping { at_ms } if now_ms.saturating_sub(at_ms) >= FORCE_GRACE_MS => {
                self.stage = Stage::Done;
                StallStep::ForceEnd { quiet_ms }
            }
            Stage::Stopping { .. } | Stage::Done => StallStep::Quiet,
        }
    }
}

/// Minutes, rounded down, for the notices.
fn minutes(ms: u64) -> u64 {
    ms / 60_000
}

/// What the lane does about a check: the events it handles as the turn's own (a notice, and the turn's end when it
/// ends it), and whether it asks the backend to stop the turn first.
pub(in crate::sidecar) struct Verdict {
    pub events: Vec<AgentEvent>,
    pub interrupt: bool,
    pub log: String,
}

/// The lane's answer to `step` for a turn of `backend` (its display name) whose id is `turn_id`.
pub(in crate::sidecar) fn verdict(
    step: StallStep,
    backend: &str,
    turn_id: Option<String>,
) -> Option<Verdict> {
    let (code, message, end) = match step {
        StallStep::Quiet => return None,
        StallStep::Lost { quiet_ms } => (
            LOST,
            format!(
                "{backend} stopped without finishing this turn (silent {} min); Momo ended the turn",
                minutes(quiet_ms)
            ),
            true,
        ),
        StallStep::Stalled { quiet_ms, working } => (
            STALL_WARNING,
            format!(
                "{backend} sent nothing for {} min{}; Momo is stopping this turn",
                minutes(quiet_ms),
                if working { " while a tool ran" } else { "" }
            ),
            false,
        ),
        StallStep::ForceEnd { quiet_ms } => (
            STALLED,
            format!(
                "{backend} did not stop after {} min of silence; Momo ended the turn",
                minutes(quiet_ms)
            ),
            true,
        ),
    };
    let log = format!("{code}: {message}");
    let mut events = vec![AgentEvent::Error {
        code: code.to_owned(),
        message,
        retryable: true,
    }];
    if end {
        events.push(AgentEvent::TurnFinished {
            turn_id,
            reason: crate::agent::TurnFinishReason::Error,
            resume_handle: None,
        });
    }
    Some(Verdict {
        events,
        interrupt: !end,
        log,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::TurnFinishReason;

    fn alive(quiet_ms: u64, working: bool) -> Option<TurnLiveness> {
        Some(TurnLiveness {
            alive: true,
            quiet_ms,
            working,
        })
    }

    fn text() -> AgentEvent {
        AgentEvent::TextDelta {
            text: "x".into(),
            block_index: None,
        }
    }

    #[test]
    fn a_turn_whose_backend_task_is_gone_ends_after_the_grace_once() {
        let mut dog = TurnStallWatchdog::default();
        dog.observe(&text(), 1, 1_000);
        let gone = Some(TurnLiveness {
            alive: false,
            quiet_ms: 0,
            working: false,
        });
        // Its end may still be in the channel.
        assert_eq!(dog.check(20_000, 1, true, false, gone), StallStep::Quiet);
        assert_eq!(
            dog.check(1_000 + LOST_GRACE_MS, 1, true, false, gone),
            StallStep::Lost {
                quiet_ms: LOST_GRACE_MS
            }
        );
        assert_eq!(
            dog.check(1_000 + 2 * LOST_GRACE_MS, 1, true, false, gone),
            StallStep::Quiet
        );
    }

    #[test]
    fn a_silent_turn_is_stopped_then_ended_and_a_working_one_gets_longer() {
        let mut dog = TurnStallWatchdog::default();
        dog.observe(&text(), 1, 0);
        assert_eq!(
            dog.check(STALL_MS - 1, 1, true, false, None),
            StallStep::Quiet
        );
        assert_eq!(
            dog.check(STALL_MS, 1, true, false, None),
            StallStep::Stalled {
                quiet_ms: STALL_MS,
                working: false
            }
        );
        assert_eq!(
            dog.check(STALL_MS + 1_000, 1, true, false, None),
            StallStep::Quiet
        );
        assert_eq!(
            dog.check(STALL_MS + FORCE_GRACE_MS, 1, true, false, None),
            StallStep::ForceEnd {
                quiet_ms: STALL_MS + FORCE_GRACE_MS
            }
        );

        // A tool that runs (a long test suite) is given the longer bound.
        let mut dog = TurnStallWatchdog::default();
        dog.observe(
            &AgentEvent::ToolCallStarted {
                call_id: "c1".into(),
                name: "bash".into(),
                arguments: None,
            },
            1,
            0,
        );
        assert_eq!(dog.check(STALL_MS, 1, true, false, None), StallStep::Quiet);
        assert!(matches!(
            dog.check(WORKING_STALL_MS, 1, true, false, None),
            StallStep::Stalled { working: true, .. }
        ));
        // So is a background task only the backend knows of.
        let mut dog = TurnStallWatchdog::default();
        dog.observe(&text(), 1, 0);
        assert_eq!(
            dog.check(STALL_MS, 1, true, false, alive(STALL_MS, true)),
            StallStep::Quiet
        );
    }

    #[test]
    fn output_the_backend_read_and_an_open_approval_keep_the_turn_alive() {
        let mut dog = TurnStallWatchdog::default();
        dog.observe(&text(), 1, 0);
        // Claude Code's thinking-token lines are no events, but the reader saw them a minute ago.
        assert_eq!(
            dog.check(STALL_MS * 2, 1, true, false, alive(60_000, false)),
            StallStep::Quiet
        );
        // An hour waiting on the person's answer is no stall, and the wait counts from the answer.
        let mut dog = TurnStallWatchdog::default();
        dog.observe(&text(), 1, 0);
        assert_eq!(
            dog.check(STALL_MS * 3, 1, true, true, None),
            StallStep::Quiet
        );
        assert_eq!(
            dog.check(STALL_MS * 3 + 1_000, 1, true, false, None),
            StallStep::Quiet
        );
    }

    #[test]
    fn a_lost_or_unstoppable_turn_is_ended_and_a_stalled_one_is_stopped_first() {
        assert!(verdict(StallStep::Quiet, "Claude Code", None).is_none());
        let lost = verdict(
            StallStep::Lost { quiet_ms: 60_000 },
            "Claude Code",
            Some("t1".into()),
        )
        .unwrap();
        assert!(!lost.interrupt);
        assert!(matches!(
            lost.events.as_slice(),
            [
                AgentEvent::Error { code, .. },
                AgentEvent::TurnFinished { reason: TurnFinishReason::Error, turn_id: Some(id), .. },
            ] if code == LOST && id == "t1"
        ));
        let stalled = verdict(
            StallStep::Stalled {
                quiet_ms: STALL_MS,
                working: false,
            },
            "Codex",
            None,
        )
        .unwrap();
        assert!(stalled.interrupt);
        assert!(matches!(
            stalled.events.as_slice(),
            [AgentEvent::Error { code, message, .. }] if code == STALL_WARNING && message.contains("20 min")
        ));
        let ended = verdict(StallStep::ForceEnd { quiet_ms: STALL_MS }, "Codex", None).unwrap();
        assert!(matches!(
            ended.events.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnFinishReason::Error,
                ..
            })
        ));
    }

    #[test]
    fn a_new_turn_or_an_ended_one_starts_the_watch_afresh() {
        let mut dog = TurnStallWatchdog::default();
        dog.observe(&text(), 1, 0);
        // Turn 2 began at STALL_MS: its silence counts from then.
        assert_eq!(dog.check(STALL_MS, 2, true, false, None), StallStep::Quiet);
        assert_eq!(
            dog.check(STALL_MS * 2 - 1, 2, true, false, None),
            StallStep::Quiet
        );
        dog.observe(
            &AgentEvent::TurnFinished {
                turn_id: None,
                reason: TurnFinishReason::Completed,
                resume_handle: None,
            },
            2,
            STALL_MS * 2,
        );
        assert_eq!(
            dog.check(STALL_MS * 10, 2, false, false, None),
            StallStep::Quiet
        );
    }
}
