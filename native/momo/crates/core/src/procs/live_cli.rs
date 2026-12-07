//! The provider CLI processes a chat lane runs right now. A Claude Code or Antigravity tab starts its CLI only when it
//! sends a turn (`claude -p` per turn, one `agy acp` for many), long after the lane reported the tab's start with no
//! pid. The backend registers each such child here while it runs, under the lane it serves (`SessionSpec::session_id`,
//! main's `SidecarManager` lane id, not the tab id), so `procs.workspaceFootprints` counts that process tree under the
//! chat row of the tab whose sidecar runs that lane (`laneTab` of `pool.memoryTabs`) instead of under Momo itself.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

/// Each live registration token's owning lane and child PID. Keyed by token so multiple lanes
/// sharing one multiplexed provider CLI process (e.g. shared `agy acp`) each track the PID
/// independently without overwriting one another when one lane stops.
static LIVE: LazyLock<Mutex<HashMap<u64, (String, u32)>>> = LazyLock::new(Default::default);
static NEXT: AtomicU64 = AtomicU64::new(1);

/// Keeps one child registered under its lane until dropped: hold it for as long as the child is not yet reaped.
#[must_use = "the child is registered only while this is held"]
pub(crate) struct LiveCli {
    token: Option<u64>,
}

/// Registers the lane `lane`'s running provider CLI `pid` (`Child::id`; none once it was reaped, which registers
/// nothing).
pub(crate) fn register(lane: &str, pid: Option<u32>) -> LiveCli {
    let token = pid.map(|pid| {
        let token = NEXT.fetch_add(1, Ordering::Relaxed);
        LIVE.lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(token, (lane.to_owned(), pid));
        token
    });
    LiveCli { token }
}

impl Drop for LiveCli {
    /// Removes only its own registration token so sibling lanes sharing the same PID (or a reused
    /// PID registered later) stay tracked.
    fn drop(&mut self) {
        let Some(token) = self.token else {
            return;
        };
        LIVE.lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&token);
    }
}

/// The running provider CLI children of `lane`.
pub(crate) fn of_lane(lane: &str) -> Vec<u32> {
    let mut pids: Vec<u32> = LIVE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .values()
        .filter(|(owner, _)| owner.as_str() == lane)
        .map(|(_, pid)| *pid)
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// Distinct local lanes currently holding a running provider CLI child process.
pub(crate) fn live_lane_count() -> usize {
    let lanes: std::collections::HashSet<String> = LIVE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .values()
        .map(|(owner, _)| owner.clone())
        .collect();
    lanes.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_child_is_listed_under_its_lane_only_while_held() {
        let first = register("live-cli-lane-a", Some(4_000_001));
        let second = register("live-cli-lane-a", Some(4_000_002));
        let other = register("live-cli-lane-b", Some(4_000_003));
        let reaped = register("live-cli-lane-a", None);
        assert_eq!(of_lane("live-cli-lane-a"), vec![4_000_001, 4_000_002]);
        drop(first);
        assert_eq!(of_lane("live-cli-lane-a"), vec![4_000_002]);
        drop((second, reaped));
        assert!(of_lane("live-cli-lane-a").is_empty());
        assert_eq!(of_lane("live-cli-lane-b"), vec![4_000_003]);
        drop(other);
        assert!(of_lane("live-cli-lane-b").is_empty());
    }

    /// A pid the OS gave again to another lane's CLI while the first guard still waited (draining an inherited
    /// stderr): the first guard dropping later leaves the second registration.
    #[test]
    fn an_older_guard_leaves_a_newer_registration_of_its_pid() {
        let earlier = register("live-cli-lane-old", Some(4_000_010));
        let later = register("live-cli-lane-new", Some(4_000_010));
        drop(earlier);
        assert!(of_lane("live-cli-lane-old").is_empty());
        assert_eq!(of_lane("live-cli-lane-new"), vec![4_000_010]);
        drop(later);
        assert!(of_lane("live-cli-lane-new").is_empty());
    }

    #[test]
    fn shared_pid_tracks_multiple_lanes_independently() {
        let lane_a = register("live-cli-shared-a", Some(4_000_099));
        let lane_b = register("live-cli-shared-b", Some(4_000_099));
        assert_eq!(of_lane("live-cli-shared-a"), vec![4_000_099]);
        assert_eq!(of_lane("live-cli-shared-b"), vec![4_000_099]);
        drop(lane_a);
        assert!(of_lane("live-cli-shared-a").is_empty());
        assert_eq!(of_lane("live-cli-shared-b"), vec![4_000_099]);
        drop(lane_b);
        assert!(of_lane("live-cli-shared-b").is_empty());
    }
}
