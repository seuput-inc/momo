//! A short memory history per workspace, per session and for the app, kept only in this process (Orca's
//! `src/main/memory/{workspace-memory-series,memory-snapshot-buckets}.ts` at d75eb51c, MIT; adapted): each key holds
//! its last `CAPACITY` readings, a key no read touched for `STALE_MS` goes, and at most `MAX_KEYS` keys are kept
//! (the least recently read go first). Nothing is written to disk.
//!
//! A point is added by `procs.workspaceFootprints`, the read the Memory panel asks for while it is open; two reads
//! closer than `MIN_GAP_MS` (the board and the popover reading at once) keep one point. `memory.series` answers
//! what is kept.

use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::server::{Registry, Reply};

/// Readings kept per key (Orca's `HISTORY_CAPACITY`).
pub const CAPACITY: usize = 60;
/// A key not read for this long goes (Orca's `HISTORY_STALE_MS`).
pub const STALE_MS: u64 = 10 * 60 * 1000;
/// Keys kept at most: a bounded table, whatever the number of sessions a day opens.
pub const MAX_KEYS: usize = 512;
/// Readings closer than this replace the last point instead of adding one.
pub const MIN_GAP_MS: u64 = 1_000;

#[derive(Default)]
struct Ring {
    values: VecDeque<u64>,
    last_ms: u64,
}

/// The kept readings, by key.
#[derive(Default)]
pub struct Series {
    rings: HashMap<String, Ring>,
}

impl Series {
    /// Adds `value` to `key` at `now_ms`, then drops stale keys and the oldest past `MAX_KEYS`.
    pub fn record(&mut self, key: &str, value: u64, now_ms: u64) {
        let ring = self.rings.entry(key.to_owned()).or_default();
        if !ring.values.is_empty() && now_ms.saturating_sub(ring.last_ms) < MIN_GAP_MS {
            if let Some(last) = ring.values.back_mut() {
                *last = value;
            }
        } else {
            ring.values.push_back(value);
            while ring.values.len() > CAPACITY {
                ring.values.pop_front();
            }
        }
        ring.last_ms = now_ms;
        self.prune(now_ms);
    }

    fn prune(&mut self, now_ms: u64) {
        self.rings
            .retain(|_, ring| now_ms.saturating_sub(ring.last_ms) < STALE_MS);
        if self.rings.len() > MAX_KEYS {
            let mut by_age: Vec<(u64, String)> = self
                .rings
                .iter()
                .map(|(key, ring)| (ring.last_ms, key.clone()))
                .collect();
            by_age.sort();
            let over = self.rings.len() - MAX_KEYS;
            for (_, key) in by_age.into_iter().take(over) {
                self.rings.remove(&key);
            }
        }
    }

    /// A key's readings, oldest first; empty for a key not kept (or gone stale by `now_ms`).
    pub fn read(&self, key: &str, now_ms: u64) -> Vec<u64> {
        self.rings
            .get(key)
            .filter(|ring| now_ms.saturating_sub(ring.last_ms) < STALE_MS)
            .map(|ring| ring.values.iter().copied().collect())
            .unwrap_or_default()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.rings.len()
    }

    pub fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.rings.keys().cloned().collect();
        keys.sort();
        keys
    }
}

static SERIES: LazyLock<Mutex<Series>> = LazyLock::new(Mutex::default);

/// The process's series.
pub fn series() -> std::sync::MutexGuard<'static, Series> {
    SERIES.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Deserialize)]
struct Params {
    /// The keys asked; absent: every key kept.
    #[serde(default)]
    keys: Option<Vec<String>>,
}

#[derive(Serialize)]
struct Answer {
    capacity: usize,
    series: HashMap<String, Vec<u64>>,
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("memory.series", |call| {
        Box::pin(async move {
            let Params { keys } = call.params()?;
            let now = crate::clock::now_ms();
            let kept = series();
            let keys = keys.unwrap_or_else(|| kept.keys());
            let answer = Answer {
                capacity: CAPACITY,
                series: keys
                    .into_iter()
                    .map(|key| {
                        let values = kept.read(&key, now);
                        (key, values)
                    })
                    .collect(),
            };
            Reply::json(&answer)
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_last_capacity_readings_oldest_first() {
        let mut series = Series::default();
        for i in 0..(CAPACITY as u64 + 15) {
            series.record("ws:a", i, 1_000_000 + i * 2_000);
        }
        let kept = series.read("ws:a", 1_000_000 + (CAPACITY as u64 + 15) * 2_000);
        assert_eq!(kept.len(), CAPACITY);
        assert_eq!(kept[0], 15);
        assert_eq!(*kept.last().unwrap(), CAPACITY as u64 + 14);
    }

    #[test]
    fn two_reads_within_the_gap_keep_one_point() {
        let mut series = Series::default();
        series.record("app", 10, 5_000);
        series.record("app", 11, 5_400);
        series.record("app", 12, 6_500);
        assert_eq!(series.read("app", 6_500), vec![11, 12]);
    }

    #[test]
    fn a_key_not_read_for_the_stale_time_goes() {
        let mut series = Series::default();
        series.record("s:old", 1, 0);
        series.record("s:new", 2, STALE_MS - 1);
        assert_eq!(series.read("s:old", STALE_MS - 1), vec![1]);
        series.record("s:new", 3, STALE_MS + 1);
        assert_eq!(series.len(), 1);
        assert!(series.read("s:old", STALE_MS + 1).is_empty());
        // Read past its stale time, a kept key answers nothing even before a record prunes it.
        assert!(series.read("s:new", STALE_MS * 3).is_empty());
    }

    #[test]
    fn keeps_at_most_max_keys_dropping_the_least_recently_read() {
        let mut series = Series::default();
        for i in 0..(MAX_KEYS + 20) {
            series.record(&format!("s:{i:04}"), i as u64, 10_000 + i as u64);
        }
        assert_eq!(series.len(), MAX_KEYS);
        assert!(series.read("s:0000", 20_000).is_empty());
        assert!(series.read("s:0019", 20_000).is_empty());
        assert_eq!(series.read("s:0020", 20_000), vec![20]);
    }
}
