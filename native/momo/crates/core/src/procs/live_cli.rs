//! The provider CLI processes a chat tab runs right now. A Claude Code or Antigravity tab starts its CLI only when it
//! sends a turn (`claude -p` per turn, one `agy acp` for many), long after the lane reported the tab's start with no
//! pid. The backend registers each such child here while it runs, under the tab it serves, so `procs.workspaceFootprints`
//! counts that process tree under the tab's chat row instead of under Momo itself.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

static LIVE: LazyLock<Mutex<HashMap<u32, String>>> = LazyLock::new(Default::default);

/// Keeps one child registered under its tab until dropped: hold it for as long as the child is not yet reaped.
#[must_use = "the child is registered only while this is held"]
pub(crate) struct LiveCli {
    pid: Option<u32>,
}

/// Registers the chat tab `tab`'s running provider CLI `pid` (`Child::id`; none once it was reaped, which
/// registers nothing).
pub(crate) fn register(tab: &str, pid: Option<u32>) -> LiveCli {
    if let Some(pid) = pid {
        LIVE.lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(pid, tab.to_owned());
    }
    LiveCli { pid }
}

impl Drop for LiveCli {
    fn drop(&mut self) {
        if let Some(pid) = self.pid {
            LIVE.lock().unwrap_or_else(|p| p.into_inner()).remove(&pid);
        }
    }
}

/// The running provider CLI children of `tab`.
pub(crate) fn of_tab(tab: &str) -> Vec<u32> {
    let mut pids: Vec<u32> = LIVE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .filter(|(_, owner)| owner.as_str() == tab)
        .map(|(&pid, _)| pid)
        .collect();
    pids.sort_unstable();
    pids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_child_is_listed_under_its_tab_only_while_held() {
        let first = register("live-cli-tab-a", Some(4_000_001));
        let second = register("live-cli-tab-a", Some(4_000_002));
        let other = register("live-cli-tab-b", Some(4_000_003));
        let reaped = register("live-cli-tab-a", None);
        assert_eq!(of_tab("live-cli-tab-a"), vec![4_000_001, 4_000_002]);
        drop(first);
        assert_eq!(of_tab("live-cli-tab-a"), vec![4_000_002]);
        drop((second, reaped));
        assert!(of_tab("live-cli-tab-a").is_empty());
        assert_eq!(of_tab("live-cli-tab-b"), vec![4_000_003]);
        drop(other);
        assert!(of_tab("live-cli-tab-b").is_empty());
    }
}
