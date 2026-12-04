//! The provider CLI processes a chat lane runs right now. A Claude Code or Antigravity tab starts its CLI only when it
//! sends a turn (`claude -p` per turn, one `agy acp` for many), long after the lane reported the tab's start with no
//! pid. The backend registers each such child here while it runs, under the lane it serves (`SessionSpec::session_id`,
//! main's `SidecarManager` lane id, not the tab id), so `procs.workspaceFootprints` counts that process tree under the
//! chat row of the tab whose sidecar runs that lane (`laneTab` of `pool.memoryTabs`) instead of under Momo itself.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

/// Each running child's lane and the registration that put it there.
static LIVE: LazyLock<Mutex<HashMap<u32, (String, u64)>>> = LazyLock::new(Default::default);
static NEXT: AtomicU64 = AtomicU64::new(1);

/// Keeps one child registered under its lane until dropped: hold it for as long as the child is not yet reaped.
#[must_use = "the child is registered only while this is held"]
pub(crate) struct LiveCli {
    entry: Option<(u32, u64)>,
}

/// Registers the lane `lane`'s running provider CLI `pid` (`Child::id`; none once it was reaped, which registers
/// nothing).
pub(crate) fn register(lane: &str, pid: Option<u32>) -> LiveCli {
    let entry = pid.map(|pid| {
        let token = NEXT.fetch_add(1, Ordering::Relaxed);
        LIVE.lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(pid, (lane.to_owned(), token));
        (pid, token)
    });
    LiveCli { entry }
}

impl Drop for LiveCli {
    /// Removes only its own registration: once the pid was reused and registered again, an older guard dropped late
    /// leaves the newer one.
    fn drop(&mut self) {
        let Some((pid, token)) = self.entry else {
            return;
        };
        let mut live = LIVE.lock().unwrap_or_else(|p| p.into_inner());
        if live.get(&pid).is_some_and(|(_, held)| *held == token) {
            live.remove(&pid);
        }
    }
}

/// The running provider CLI children of `lane`.
pub(crate) fn of_lane(lane: &str) -> Vec<u32> {
    let mut pids: Vec<u32> = LIVE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .filter(|(_, (owner, _))| owner.as_str() == lane)
        .map(|(&pid, _)| pid)
        .collect();
    pids.sort_unstable();
    pids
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
}
