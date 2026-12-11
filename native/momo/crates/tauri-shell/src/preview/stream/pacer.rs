//! The frame pacer of a viewer's streamed Preview page (design §7.1, the counterpart of CDP's screencast ack), ported
//! from main's `web/preview-pacer.ts` (Stage 2 B3-48, #436).
//!
//! The page paints whenever it changes; a phone cannot take that. The pacer decides when one frame may be encoded and
//! sent, so a still page costs nothing and a busy one never queues:
//!
//! - nothing is encoded until the viewer acknowledged the frame before it (`ack`), so a slow link or a slow decoder
//!   skips frames instead of buffering them; only the newest paint is ever kept;
//! - frames are at least `1000 / max_fps` ms apart (12 on a phone), measured from the last send;
//! - a frame whose ack never comes (the viewer reconnected) is given up after `ACK_TIMEOUT_MS`;
//! - a navigation or a size change marks the next frame urgent: it skips the interval (never the ack);
//! - the JPEG quality follows the measured ack round trip.
//!
//! Times are milliseconds on any monotonic clock the caller reads; the pacer never reads one itself.

/// A frame whose ack has not come this long after it was sent is taken as lost.
pub const ACK_TIMEOUT_MS: f64 = 3000.0;
pub const QUALITY_MIN: u8 = 50;
pub const QUALITY_MAX: u8 = 80;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Readiness {
    /// Encode and send now.
    Ready,
    /// Dirty, but sent too recently: look again in this many ms.
    Wait(u64),
    /// The last frame is not acknowledged yet.
    Blocked,
    /// Nothing painted since the last frame.
    Idle,
}

#[derive(Debug)]
pub struct Pacer {
    max_fps: u32,
    dirty: bool,
    urgent: bool,
    seq: u64,
    /// The frame sent and not yet acknowledged, with when.
    in_flight: Option<(u64, f64)>,
    last_sent_at: Option<f64>,
    /// Smoothed ack round trip in ms; None before the first ack.
    rtt: Option<f64>,
    pub dropped: u64,
    pub lost: u64,
}

impl Pacer {
    pub fn new(max_fps: u32) -> Self {
        Self {
            max_fps: max_fps.max(1),
            dirty: false,
            urgent: false,
            seq: 0,
            in_flight: None,
            last_sent_at: None,
            rtt: None,
            dropped: 0,
            lost: 0,
        }
    }

    pub fn set_max_fps(&mut self, fps: u32) {
        self.max_fps = fps.max(1);
    }

    /// The page painted: a newer picture than the last frame exists. A paint over an unsent one drops that one.
    pub fn mark_dirty(&mut self) {
        if self.dirty {
            self.dropped += 1;
        }
        self.dirty = true;
    }

    /// The next frame must not wait for the interval (a navigation, a resize, a new viewer).
    pub fn mark_urgent(&mut self) {
        self.dirty = true;
        self.urgent = true;
    }

    pub fn readiness(&mut self, now: f64) -> Readiness {
        if !self.dirty {
            return Readiness::Idle;
        }
        if let Some((_, at)) = self.in_flight {
            if now - at < ACK_TIMEOUT_MS {
                return Readiness::Blocked;
            }
            // The viewer reconnected or died: its ack is not coming.
            self.in_flight = None;
            self.lost += 1;
        }
        if self.urgent {
            return Readiness::Ready;
        }
        let Some(last) = self.last_sent_at else {
            return Readiness::Ready;
        };
        let wait = last + 1000.0 / f64::from(self.max_fps) - now;
        if wait > 0.0 {
            Readiness::Wait(wait.ceil() as u64)
        } else {
            Readiness::Ready
        }
    }

    /// A frame is being sent as number `seq` (the viewer's one counter): the paint it carries no longer waits.
    pub fn sent(&mut self, seq: u64, now: f64) -> u64 {
        self.seq = seq;
        self.in_flight = Some((seq, now));
        self.last_sent_at = Some(now);
        self.dirty = false;
        self.urgent = false;
        seq
    }

    /// The viewer decoded `seq`. An ack of an older frame (or of none: a fresh poll after a reconnect) frees the
    /// pacer without a measurement.
    pub fn ack(&mut self, seq: Option<u64>, now: f64) {
        let Some((flight, at)) = self.in_flight else {
            return;
        };
        if seq.is_none_or(|seq| seq >= flight) {
            if seq == Some(flight) {
                let rtt = now - at;
                self.rtt = Some(self.rtt.map_or(rtt, |old| old * 0.7 + rtt * 0.3));
            }
            self.in_flight = None;
        }
    }

    /// JPEG quality for the next frame: the measured round trip decides how much detail the link affords.
    pub fn quality(&self) -> u8 {
        match self.rtt {
            None => QUALITY_MAX - 5,
            Some(rtt) if rtt < 120.0 => QUALITY_MAX - 5,
            Some(rtt) if rtt < 300.0 => 65,
            Some(rtt) if rtt < 600.0 => 58,
            Some(_) => QUALITY_MIN,
        }
    }

    #[cfg(test)]
    pub fn last_seq(&self) -> u64 {
        self.seq
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_painted_is_idle_and_a_paint_is_ready_at_once() {
        let mut pacer = Pacer::new(12);
        assert_eq!(pacer.readiness(0.0), Readiness::Idle);
        pacer.mark_dirty();
        assert_eq!(pacer.readiness(0.0), Readiness::Ready);
    }

    #[test]
    fn no_frame_goes_before_the_last_was_acknowledged() {
        let mut pacer = Pacer::new(12);
        pacer.mark_dirty();
        pacer.sent(1, 0.0);
        pacer.mark_dirty();
        assert_eq!(pacer.readiness(10.0), Readiness::Blocked);
        pacer.ack(Some(1), 50.0);
        // 1000 / 12 = 83.3 ms after the send.
        assert_eq!(pacer.readiness(50.0), Readiness::Wait(34));
        assert_eq!(pacer.readiness(84.0), Readiness::Ready);
    }

    #[test]
    fn an_ack_that_never_comes_is_given_up() {
        let mut pacer = Pacer::new(12);
        pacer.mark_dirty();
        pacer.sent(1, 0.0);
        pacer.mark_dirty();
        assert_eq!(pacer.readiness(ACK_TIMEOUT_MS - 1.0), Readiness::Blocked);
        assert_eq!(pacer.readiness(ACK_TIMEOUT_MS), Readiness::Ready);
        assert_eq!(pacer.lost, 1);
    }

    #[test]
    fn an_urgent_frame_skips_the_interval_but_never_the_ack() {
        let mut pacer = Pacer::new(12);
        pacer.mark_dirty();
        pacer.sent(1, 0.0);
        pacer.mark_urgent();
        assert_eq!(pacer.readiness(1.0), Readiness::Blocked);
        pacer.ack(Some(1), 2.0);
        assert_eq!(pacer.readiness(2.0), Readiness::Ready);
    }

    #[test]
    fn a_paint_over_an_unsent_one_drops_it() {
        let mut pacer = Pacer::new(12);
        pacer.mark_dirty();
        pacer.mark_dirty();
        assert_eq!(pacer.dropped, 1);
    }

    #[test]
    fn an_older_or_missing_ack_frees_without_a_measurement() {
        let mut pacer = Pacer::new(12);
        pacer.mark_dirty();
        pacer.sent(5, 0.0);
        pacer.ack(Some(4), 900.0);
        pacer.mark_dirty();
        assert_eq!(pacer.readiness(901.0), Readiness::Blocked);
        pacer.ack(None, 900.0);
        assert_eq!(pacer.readiness(901.0), Readiness::Ready);
        assert_eq!(pacer.quality(), QUALITY_MAX - 5);
        assert_eq!(pacer.last_seq(), 5);
    }

    #[test]
    fn quality_follows_the_round_trip() {
        let mut pacer = Pacer::new(12);
        let mut seq = 0;
        let mut round = |pacer: &mut Pacer, rtt: f64| {
            seq += 1;
            pacer.mark_dirty();
            pacer.sent(seq, 0.0);
            pacer.ack(Some(seq), rtt);
        };
        round(&mut pacer, 100.0);
        assert_eq!(pacer.quality(), 75);
        for _ in 0..10 {
            round(&mut pacer, 1000.0);
        }
        assert_eq!(pacer.quality(), QUALITY_MIN);
    }
}
