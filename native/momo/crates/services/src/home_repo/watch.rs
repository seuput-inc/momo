//! External editors are independent writers. Update search even while
//! offline, without staging their work or publishing from the watcher.
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex, atomic::Ordering};
use std::time::Duration;

use momo_base::relock::Relock;
use notify::{Event, EventKind, RecursiveMode, Watcher};
use tokio::sync::mpsc;

use super::repository::{Binding, SyncState};
use super::service::Changes;
use super::{Result, firewall};

#[derive(Default)]
struct Pending {
    paths: BTreeSet<String>,
    rescan: bool,
}

impl Pending {
    fn note(&mut self, root: &Path, event: notify::Result<Event>) -> bool {
        match event {
            Ok(event) if !event.need_rescan() && matches!(event.kind, EventKind::Access(_)) => {
                return false;
            }
            Ok(event) if !event.need_rescan() && !event.paths.is_empty() => {
                for path in event.paths {
                    let Ok(path) = path.strip_prefix(root) else {
                        self.rescan = true;
                        break;
                    };
                    if path.starts_with(".git") {
                        continue;
                    }
                    let Some(text) = path.to_str() else {
                        self.rescan = true;
                        break;
                    };
                    let text = text.replace(std::path::MAIN_SEPARATOR, "/");
                    if self.paths.len() >= 1024 || firewall::validate_path(&text).is_err() {
                        self.rescan = true;
                        break;
                    }
                    self.paths.insert(text);
                }
            }
            _ => self.rescan = true,
        }
        if self.rescan {
            self.paths.clear();
        }
        self.rescan || !self.paths.is_empty()
    }
}

fn refresh(binding: &Binding, pending: Pending) -> Result<bool> {
    let mut state = binding.local.relock();
    if !binding.active.load(Ordering::Acquire)
        || binding.scope.cancelled()
        || state.blocked.is_some()
    {
        return Ok(false);
    }
    let head: Option<String> = state.inbox.get("head")?;
    let prior = state.index.generation()?;
    let before = state.index_ready;
    let result = if pending.rescan || !before {
        state.index.reconcile(&binding.git.root, head.as_deref())
    } else {
        let paths = pending.paths.into_iter().collect::<Vec<_>>();
        state
            .index
            .update(&binding.git.root, head.as_deref(), &paths)
    };
    state.index_ready = result.is_ok();
    match result {
        Ok(generation) if before && generation == prior => return Ok(false),
        Ok(_) => {
            if state.sync == SyncState::Clean || !before {
                state.sync = SyncState::Pending;
                state.error = None;
            }
        }
        Err(error) => {
            state.error = Some(error);
            state.sync = SyncState::Blocked;
        }
    }
    binding.bump();
    Ok(true)
}

pub(super) fn start(binding: &Arc<Binding>, changed: Changes) {
    let pending = Arc::new(Mutex::new(Pending::default()));
    let notes = pending.clone();
    let (tx, mut rx) = mpsc::channel(1);
    let Ok(root) = binding.git.root.canonicalize() else {
        return;
    };
    let watched = root.clone();
    let Ok(mut watcher) = notify::recommended_watcher(move |event| {
        if notes.relock().note(&watched, event) {
            let _ = tx.try_send(());
        }
    }) else {
        return;
    };
    // Periodic reconciliation remains available when a volume has no watches.
    if watcher.watch(&root, RecursiveMode::Recursive).is_err() {
        return;
    }
    *binding.watcher.relock() = Some(watcher);
    let scope = binding.scope.clone();
    let weak = Arc::downgrade(binding);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _=scope.on_cancel()=>break,
                next=rx.recv()=>if next.is_none(){break;}
            }
            tokio::select! {
                _=scope.on_cancel()=>break,
                _=momo_base::clock::sleep(Duration::from_millis(150))=>{}
            }
            let pending = std::mem::take(&mut *pending.relock());
            if !pending.rescan && pending.paths.is_empty() {
                continue;
            }
            let Some(binding) = weak.upgrade() else {
                break;
            };
            let announce = changed.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if refresh(&binding, pending) == Ok(true)
                    && let Ok(snapshot) = binding.snapshot()
                {
                    announce(snapshot);
                }
            })
            .await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coalesces_relative_paths_and_recovers_from_watcher_overflow() {
        let root = Path::new("repo");
        let event = |path: &str| Ok(Event::new(EventKind::Any).add_path(root.join(path)));
        let mut work = Pending::default();
        assert!(!work.note(root, event(".git/index")));
        assert!(work.note(root, event("folder/a.md")));
        assert!(work.note(root, event("folder/a.md")));
        assert_eq!(work.paths, BTreeSet::from(["folder/a.md".to_owned()]));
        assert!(work.note(root, Err(notify::Error::generic("rescan"))));
        assert!(work.rescan && work.paths.is_empty());
    }
}
