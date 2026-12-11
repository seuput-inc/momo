//! Paired computers report every 30 seconds. A report remains authoritative for three intervals.
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Presence {
    peers: HashMap<String, (bool, u64)>,
}

impl Presence {
    pub(super) fn update(&mut self, device: String, away: Option<bool>, now: u64) {
        if let Some(away) = away {
            self.peers.insert(device, (away, now));
        } else {
            self.peers.remove(&device);
        }
    }

    pub(super) fn away(&mut self, local: Option<bool>, now: u64) -> Option<bool> {
        self.peers
            .retain(|_, (_, at)| now.saturating_sub(*at) <= 90_000);
        if self.peers.values().any(|(away, _)| !away) {
            Some(false)
        } else {
            local
        }
    }
}
