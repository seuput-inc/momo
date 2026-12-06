use super::scheduler::{CARD_HOLD, Facts, MINUTE, Scheduler};

#[test]
fn quiet_moment_needs_a_free_turn_and_an_unfocused_or_idle_window() {
    let mut f = Facts {
        focused: true,
        ..Facts::default()
    };
    assert!(!f.quiet());
    f.focused = false;
    assert!(f.quiet());
    f.focused = true;
    f.idle_ms = 2 * MINUTE - 1;
    assert!(!f.quiet());
    f.idle_ms += 1;
    assert!(f.quiet());
    f.focused = false;
    f.busy = true;
    assert!(!f.quiet());
}

#[derive(Clone)]
struct Run {
    scheduler: Scheduler,
    facts: Facts,
    now: u64,
    opened: Option<u64>,
    installs: u8,
}

impl Run {
    fn tick(&mut self, elapsed: u64) -> bool {
        self.now += elapsed;
        if self.facts.asking {
            self.opened.get_or_insert(self.now);
        } else {
            self.opened = None;
        }
        let decision = self
            .scheduler
            .tick(self.now, &self.facts, MINUTE, 30 * MINUTE);
        if decision.install {
            self.installs += 1;
            assert_eq!(self.installs, 1);
            assert!(!self.facts.compacting);
            if let Some(opened) = self.opened {
                assert!(self.now - opened >= CARD_HOLD && self.facts.idle_ms >= CARD_HOLD);
                return true;
            }
        }
        false
    }

    fn explore(&self, depth: u8) -> u32 {
        if depth == 0 {
            return 0;
        }
        let mut over_card = 0;
        for step in 0..7 {
            let mut run = self.clone();
            match step {
                0..=2 => over_card += u32::from(run.tick([1000, MINUTE, CARD_HOLD][step])),
                3 => {
                    run.facts.asking = !run.facts.asking;
                    run.facts.busy = run.facts.asking;
                }
                4 => run.facts.compacting = !run.facts.compacting,
                5 => run.facts.idle_ms = 0,
                _ => run.facts.idle_ms = 24 * 60 * MINUTE,
            }
            over_card += run.explore(depth - 1);
        }
        over_card
    }
}

#[test]
fn every_seven_step_sequence_installs_at_most_once_and_only_over_an_unattended_card() {
    let mut run = Run {
        scheduler: Scheduler::default(),
        facts: Facts {
            enabled: true,
            installable: true,
            resumes: true,
            ..Facts::default()
        },
        now: 1_000_000,
        opened: None,
        installs: 0,
    };
    run.tick(0);
    assert!(run.explore(7) > 0);
}
