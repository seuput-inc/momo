//! The page watch's timing rules as plain state: no clock of its own, no engine, no host.

use std::time::{Duration, Instant};

/// A page is asked again this long after its last probe was sent.
pub const PROBE_EVERY: Duration = Duration::from_secs(5);
/// A probe unanswered this long makes the page `unresponsive`.
pub const UNRESPONSIVE_AFTER: Duration = Duration::from_secs(20);
/// A load holds probes off this long at most, so a page frozen while it loads is still noticed.
pub const LOAD_GRACE: Duration = Duration::from_secs(30);
/// The most one turn counts. A turn that comes later than this was the computer asleep or the host's UI thread held,
/// and the page had no chance to answer in that time.
pub const TURN_LIMIT: Duration = Duration::from_secs(2);

/// Measures the turns of the watch.
#[derive(Default)]
pub struct Clock(Option<Instant>);

impl Clock {
    pub const fn new() -> Self {
        Self(None)
    }

    /// The time this turn counts: what passed since the last one, at most [`TURN_LIMIT`]; nothing for the first.
    pub fn step(&mut self, now: Instant) -> Duration {
        let step = self.0.map_or(Duration::ZERO, |last| {
            now.saturating_duration_since(last).min(TURN_LIMIT)
        });
        self.0 = Some(now);
        step
    }
}

/// What the page is doing at a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    Hidden,
    Settled,
    Loading,
    /// Its Web Inspector is open: a script paused there answers nothing, and that is not a frozen page.
    Inspected,
}

/// What a turn asks of the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Send this probe.
    Probe(u64),
    /// Tell Node the page is `unresponsive`.
    Unresponsive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Phase {
    /// No document to ask: before the first load, and after the content process ended.
    #[default]
    Empty,
    /// Suspended probes have no deadline. Resume with a fresh probe id.
    Hidden,
    /// No probe is out; the last one was sent `since` ago.
    Resting { since: Duration },
    /// Probe `id` is out and has not answered for `waited`.
    Asked { id: u64, waited: Duration },
}

/// WebView2's main-frame PID belongs to the page, including while the lookup is pending.
#[cfg(any(windows, test))]
#[derive(Debug, Default, PartialEq, Eq)]
enum Renderer {
    #[default]
    Unknown,
    Looking(u64),
    Known(i32),
}

/// One app page's watch.
#[derive(Debug, Default)]
pub struct Watch {
    phase: Phase,
    last_probe: u64,
    /// The first probe whose success can report recovery, including late
    /// answers after hiding. Only the current visible hang can cause a restart.
    recover_from: Option<u64>,
    restart: Option<tokio::sync::watch::Sender<()>>,
    /// The host asked for this content process to end (`forcefullyCrashRenderer`).
    killing: bool,
    #[cfg(any(windows, test))]
    renderer: Renderer,
}

#[cfg(any(windows, test))]
impl Watch {
    pub(super) fn start_lookup(&mut self, probe: u64) -> bool {
        if self.phase == Phase::Empty
            || self.renderer != Renderer::Unknown
            || probe != self.last_probe
        {
            return false;
        }
        self.renderer = Renderer::Looking(probe);
        true
    }

    /// A late answer after process loss must not replace a newer lookup or PID.
    pub(super) fn finish_lookup(&mut self, probe: u64, pid: Option<i32>) -> bool {
        if self.renderer != Renderer::Looking(probe) {
            return false;
        }
        self.renderer = pid.map_or(Renderer::Unknown, Renderer::Known);
        true
    }

    pub(super) fn take_renderer(&mut self) -> Option<i32> {
        match std::mem::take(&mut self.renderer) {
            Renderer::Known(pid) => Some(pid),
            _ => None,
        }
    }
}

impl Watch {
    pub fn suspended(&self) -> bool {
        self.phase == Phase::Hidden
    }

    /// Closing this channel wakes the grace timer and invalidates a restart
    /// already posted to the UI thread. Each new hang gets its own channel.
    pub fn restart_timer(&self) -> Option<tokio::sync::watch::Receiver<()>> {
        self.restart.as_ref().map(|sender| sender.subscribe())
    }

    fn begin_hang(&mut self, probe: u64) {
        self.recover_from = Some(probe);
        self.restart = Some(tokio::sync::watch::Sender::new(()));
    }

    /// A document started in the page: it is asked from now on.
    pub fn document_started(&mut self) {
        self.killing = false;
        if self.phase == Phase::Empty {
            self.phase = Phase::Resting {
                since: Duration::ZERO,
            };
        }
    }

    /// `step` more time passed (see [`Clock::step`]).
    pub fn turn(&mut self, step: Duration, activity: Activity) -> Option<Step> {
        if self.phase != Phase::Empty && activity == Activity::Hidden {
            self.restart = None;
            self.phase = Phase::Hidden;
            return None;
        }
        if self.suspended() && activity != Activity::Inspected {
            self.phase = Phase::Resting { since: PROBE_EVERY };
        }
        match &mut self.phase {
            Phase::Empty | Phase::Hidden => None,
            Phase::Resting { since } => {
                *since = since.saturating_add(step);
                let due = match activity {
                    Activity::Settled => *since >= PROBE_EVERY,
                    Activity::Loading => *since >= LOAD_GRACE,
                    Activity::Hidden | Activity::Inspected => false,
                };
                if !due {
                    return None;
                }
                self.last_probe += 1;
                self.phase = Phase::Asked {
                    id: self.last_probe,
                    waited: Duration::ZERO,
                };
                Some(Step::Probe(self.last_probe))
            }
            Phase::Asked { waited, .. } => {
                if activity == Activity::Inspected {
                    return None;
                }
                *waited = waited.saturating_add(step);
                if self.restart.is_some() || *waited < UNRESPONSIVE_AFTER {
                    return None;
                }
                self.begin_hang(self.last_probe);
                Some(Step::Unresponsive)
            }
        }
    }

    /// The page answered probe `id`. True when Node must hear `responsive`.
    pub fn answered(&mut self, id: u64) -> bool {
        self.settle(id);
        // A show may already have started another probe. Only an answer to
        // that probe resets its deadline, but either answer proves recovery.
        if self
            .recover_from
            .is_some_and(|first| (first..=self.last_probe).contains(&id))
        {
            self.recover_from = None;
            self.restart = None;
            return true;
        }
        false
    }

    /// Probe `id` ended with no answer from the page (the engine refused it, or the content process ended).
    pub fn failed(&mut self, id: u64) {
        self.settle(id);
    }

    fn settle(&mut self, id: u64) {
        if let Phase::Asked { id: out, waited } = self.phase
            && out == id
        {
            self.phase = Phase::Resting { since: waited };
        }
    }

    /// The engine itself reported the page unresponsive (WebView2 only). True when Node must hear `unresponsive`.
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    pub fn engine_unresponsive(&mut self) -> bool {
        if self.restart.is_some() {
            return false;
        }
        self.begin_hang(match self.phase {
            Phase::Empty | Phase::Hidden => return false,
            Phase::Asked { id, .. } => id,
            Phase::Resting { .. } => self.last_probe + 1,
        });
        true
    }

    /// The host is about to end this page's content process; `false` takes back a kill that failed.
    pub fn killing(&mut self, on: bool) {
        self.killing = on;
    }

    /// The content process ended, and its document with it. True when the host ended it itself.
    pub fn process_gone(&mut self) -> bool {
        #[cfg(any(windows, test))]
        self.take_renderer();
        self.phase = Phase::Empty;
        self.restart = None;
        self.recover_from = None;
        std::mem::take(&mut self.killing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn loaded() -> Watch {
        let mut watch = Watch::default();
        watch.document_started();
        watch
    }

    /// What each of `seconds` one-second turns asked for.
    fn turns(watch: &mut Watch, seconds: u64, activity: Activity) -> Vec<(u64, Step)> {
        (1..=seconds)
            .filter_map(|second| watch.turn(SECOND, activity).map(|step| (second, step)))
            .collect()
    }

    #[test]
    fn hiding_after_webview2_reports_a_hang_between_probes_restarts_the_deadline_on_show() {
        let mut watch = loaded();
        watch.turn(PROBE_EVERY, Activity::Settled);
        assert!(!watch.answered(1));
        assert!(watch.engine_unresponsive());
        let old = watch.restart_timer().unwrap();
        watch.turn(Duration::ZERO, Activity::Hidden);
        assert!(old.has_changed().is_err());
        assert!(!watch.engine_unresponsive());
        assert_eq!(
            watch.turn(Duration::ZERO, Activity::Settled),
            Some(Step::Probe(2))
        );
        assert_eq!(turns(&mut watch, 19, Activity::Settled), []);
        assert_eq!(
            watch.turn(SECOND, Activity::Settled),
            Some(Step::Unresponsive)
        );
    }

    #[test]
    fn a_failed_timed_out_probe_does_not_leave_a_restart_across_hides() {
        let mut watch = loaded();
        for probe in 1..=3 {
            assert_eq!(
                watch.turn(PROBE_EVERY, Activity::Settled),
                Some(Step::Probe(probe))
            );
            assert_eq!(
                watch.turn(UNRESPONSIVE_AFTER, Activity::Settled),
                Some(Step::Unresponsive)
            );
            let timer = watch.restart_timer().unwrap();
            watch.failed(probe);
            assert!(timer.has_changed().is_ok());
            assert_eq!(turns(&mut watch, 60, Activity::Hidden), []);
            assert!(timer.has_changed().is_err());
        }
        assert_eq!(
            watch.turn(Duration::ZERO, Activity::Settled),
            Some(Step::Probe(4))
        );
        assert!(watch.answered(4));
    }

    #[test]
    fn a_second_hide_and_show_gives_webview2_a_fresh_hang_report() {
        let mut watch = loaded();
        for id in 1..=3 {
            watch.turn(Duration::ZERO, Activity::Hidden);
            assert_eq!(
                watch.turn(Duration::ZERO, Activity::Settled),
                Some(Step::Probe(id))
            );
            assert!(watch.engine_unresponsive());
            assert!(!watch.engine_unresponsive());
        }
        assert!(!watch.answered(1));
        assert!(watch.answered(3));
    }

    #[test]
    fn a_hidden_page_can_recover_during_the_restart_grace() {
        let mut watch = loaded();
        assert_eq!(
            watch.turn(PROBE_EVERY, Activity::Settled),
            Some(Step::Probe(1))
        );
        assert_eq!(
            watch.turn(UNRESPONSIVE_AFTER, Activity::Settled),
            Some(Step::Unresponsive)
        );
        assert_eq!(watch.turn(Duration::ZERO, Activity::Hidden), None);
        assert!(!watch.answered(0));
        assert!(
            watch.answered(1),
            "responsive must cancel the pending restart"
        );
        assert!(!watch.answered(1));
        assert!(watch.suspended());
        assert_eq!(turns(&mut watch, 60, Activity::Hidden), []);
        assert_eq!(
            watch.turn(Duration::ZERO, Activity::Settled),
            Some(Step::Probe(2))
        );
        assert_eq!(
            watch.turn(UNRESPONSIVE_AFTER, Activity::Settled),
            Some(Step::Unresponsive)
        );
    }

    #[test]
    fn a_second_hide_does_not_discard_a_newer_probes_recovery() {
        let mut watch = loaded();
        turns(&mut watch, 25, Activity::Settled);
        watch.turn(Duration::ZERO, Activity::Hidden);
        assert_eq!(
            watch.turn(Duration::ZERO, Activity::Settled),
            Some(Step::Probe(2))
        );
        watch.turn(Duration::ZERO, Activity::Hidden);
        assert!(watch.answered(2));
        assert!(!watch.answered(1));
    }

    #[test]
    fn hiding_retires_an_outstanding_probe_and_showing_probes_once_immediately() {
        let mut watch = loaded();
        assert_eq!(
            watch.turn(PROBE_EVERY, Activity::Settled),
            Some(Step::Probe(1))
        );
        assert_eq!(turns(&mut watch, 600, Activity::Hidden), []);
        assert!(!watch.engine_unresponsive());
        assert_eq!(
            watch.turn(Duration::ZERO, Activity::Settled),
            Some(Step::Probe(2))
        );
        assert!(!watch.answered(1));
        assert_eq!(turns(&mut watch, 10, Activity::Settled), []);
        assert!(!watch.answered(2));
        assert_eq!(watch.turn(SECOND, Activity::Hidden), None);
        assert_eq!(watch.turn(SECOND, Activity::Inspected), None);
        assert_eq!(
            watch.turn(Duration::ZERO, Activity::Settled),
            Some(Step::Probe(3))
        );
        assert_eq!(watch.turn(Duration::ZERO, Activity::Settled), None);
    }

    #[test]
    fn a_settled_page_is_asked_every_five_seconds() {
        let mut watch = loaded();
        assert_eq!(
            turns(&mut watch, 5, Activity::Settled),
            [(5, Step::Probe(1))]
        );
        assert!(!watch.answered(1));
        assert_eq!(
            turns(&mut watch, 5, Activity::Settled),
            [(5, Step::Probe(2))]
        );
    }

    #[test]
    fn no_second_probe_goes_out_while_one_is_unanswered() {
        let mut watch = loaded();
        let asked = turns(&mut watch, 60, Activity::Settled);
        assert_eq!(asked, [(5, Step::Probe(1)), (25, Step::Unresponsive)]);
    }

    #[test]
    fn a_probe_unanswered_for_twenty_seconds_is_unresponsive_once_and_its_answer_is_responsive_once()
     {
        let mut watch = loaded();
        turns(&mut watch, 5, Activity::Settled);
        assert_eq!(turns(&mut watch, 19, Activity::Settled), []);
        assert_eq!(
            watch.turn(SECOND, Activity::Settled),
            Some(Step::Unresponsive)
        );
        assert_eq!(turns(&mut watch, 600, Activity::Settled), []);
        assert!(watch.answered(1));
        assert!(!watch.answered(1));
        assert_eq!(
            turns(&mut watch, 5, Activity::Settled),
            [(1, Step::Probe(2))]
        );
        assert!(!watch.answered(2));
    }

    #[test]
    fn a_slow_answer_inside_twenty_seconds_tells_node_nothing() {
        let mut watch = loaded();
        turns(&mut watch, 5, Activity::Settled);
        assert_eq!(turns(&mut watch, 19, Activity::Settled), []);
        assert!(!watch.answered(1));
    }

    #[test]
    fn a_loading_page_is_not_asked_until_its_load_ends() {
        let mut watch = loaded();
        assert_eq!(turns(&mut watch, 29, Activity::Loading), []);
        assert_eq!(watch.turn(SECOND, Activity::Settled), Some(Step::Probe(1)));
    }

    #[test]
    fn a_load_that_never_ends_is_asked_after_its_grace() {
        let mut watch = loaded();
        assert_eq!(
            turns(&mut watch, 60, Activity::Loading),
            [(30, Step::Probe(1)), (50, Step::Unresponsive)]
        );
    }

    #[test]
    fn an_inspected_page_is_neither_asked_nor_timed() {
        let mut watch = loaded();
        assert_eq!(turns(&mut watch, 600, Activity::Inspected), []);
        assert_eq!(watch.turn(SECOND, Activity::Settled), Some(Step::Probe(1)));
        turns(&mut watch, 19, Activity::Settled);
        assert_eq!(turns(&mut watch, 600, Activity::Inspected), []);
        assert_eq!(
            watch.turn(SECOND, Activity::Settled),
            Some(Step::Unresponsive)
        );
    }

    #[test]
    fn a_page_with_no_document_is_not_asked() {
        let mut watch = Watch::default();
        assert_eq!(turns(&mut watch, 600, Activity::Settled), []);
        watch.document_started();
        assert_eq!(
            turns(&mut watch, 5, Activity::Settled),
            [(5, Step::Probe(1))]
        );
    }

    #[test]
    fn renderer_lookup_ends_with_the_page_and_ignores_late_answers() {
        let answer = |watch: &mut Watch, id| {
            watch.turn(PROBE_EVERY, Activity::Settled);
            watch.answered(id);
            watch.start_lookup(id)
        };
        let mut registry = crate::registry::Registry::default();
        registry.create(1, 1).unwrap();
        let watch = registry.watched(1).unwrap().1;
        watch.document_started();
        assert!(answer(watch, 1));
        assert!(!answer(watch, 2));
        assert!(watch.finish_lookup(1, None));
        assert!(answer(watch, 3));
        watch.process_gone();
        assert!(!watch.start_lookup(3));
        watch.document_started();
        assert!(answer(watch, 4));
        assert!(!watch.finish_lookup(3, Some(10)));
        assert!(watch.finish_lookup(4, Some(11)));
        assert!(!answer(watch, 5));
        assert_eq!(watch.take_renderer(), Some(11));
        assert!(answer(watch, 6));
        registry.begin_close(1);
        let late = |r: &mut crate::registry::Registry| {
            r.watched(1)
                .is_some_and(|(_, w)| w.finish_lookup(6, Some(12)))
        };
        assert!(!late(&mut registry));
        registry.remove(1);
        assert!(!late(&mut registry));
    }

    #[test]
    fn a_gone_content_process_ends_its_probe_until_the_next_document() {
        let mut watch = loaded();
        turns(&mut watch, 25, Activity::Settled);
        assert!(!watch.process_gone());
        assert_eq!(turns(&mut watch, 600, Activity::Settled), []);
        assert!(!watch.answered(1), "the dead document's probe says nothing");
        watch.document_started();
        assert_eq!(
            turns(&mut watch, 5, Activity::Settled),
            [(5, Step::Probe(2))]
        );
        assert!(
            !watch.answered(2),
            "the reloaded page was never unresponsive"
        );
    }

    #[test]
    fn a_process_the_host_ended_is_killed_and_any_other_is_not() {
        let mut watch = loaded();
        watch.killing(true);
        assert!(watch.process_gone());
        assert!(!watch.process_gone());
        watch.killing(true);
        watch.killing(false);
        assert!(!watch.process_gone(), "a kill that failed is not the cause");
        watch.killing(true);
        watch.document_started();
        assert!(
            !watch.process_gone(),
            "a kill that ended nothing does not name a later crash"
        );
    }

    #[test]
    fn a_probe_the_engine_refused_is_sent_again_and_takes_nothing_back() {
        let mut watch = loaded();
        turns(&mut watch, 25, Activity::Settled);
        watch.failed(1);
        assert_eq!(watch.turn(SECOND, Activity::Settled), Some(Step::Probe(2)));
        assert_eq!(
            turns(&mut watch, 600, Activity::Settled),
            [],
            "unresponsive is told once"
        );
        assert!(watch.answered(2));
    }

    #[test]
    fn an_answer_to_another_probe_changes_nothing() {
        let mut watch = loaded();
        turns(&mut watch, 25, Activity::Settled);
        assert!(!watch.answered(7));
        watch.failed(7);
        assert_eq!(turns(&mut watch, 600, Activity::Settled), []);
        assert!(watch.answered(1));
    }

    #[test]
    fn the_engines_own_report_is_unresponsive_once_and_the_next_answer_takes_it_back() {
        let mut watch = loaded();
        assert!(watch.engine_unresponsive());
        assert!(!watch.engine_unresponsive());
        assert_eq!(
            turns(&mut watch, 60, Activity::Settled),
            [(5, Step::Probe(1))]
        );
        assert!(watch.answered(1));
        assert!(!Watch::default().engine_unresponsive());
    }

    #[test]
    fn a_turn_after_a_sleep_counts_as_one_turn() {
        let start = Instant::now();
        let mut clock = Clock::new();
        assert_eq!(clock.step(start), Duration::ZERO);
        assert_eq!(clock.step(start + SECOND), SECOND);
        assert_eq!(clock.step(start + Duration::from_secs(3600)), TURN_LIMIT);
        assert_eq!(
            clock.step(start + Duration::from_secs(3600)),
            Duration::ZERO
        );
        assert_eq!(clock.step(start), Duration::ZERO, "a clock never runs back");
    }

    #[test]
    fn a_probe_out_across_a_sleep_is_not_unresponsive() {
        let start = Instant::now();
        let mut clock = Clock::new();
        let mut watch = loaded();
        let mut asked = Vec::new();
        for second in [0, 1, 2, 3, 4, 5, 6, 3600, 3601] {
            let step = clock.step(start + Duration::from_secs(second));
            asked.extend(watch.turn(step, Activity::Settled));
        }
        assert_eq!(asked, [Step::Probe(1)]);
    }
}
