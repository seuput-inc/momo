//! The last prompt suggestion of a tab on another backend, kept across a relaunch (`suggest.rs`; the bridge journals an
//! OMP tab's as its `momo.next-prompt` entry). The lane notes it when a suggestion lands and lets it go the moment it
//! is stale (a turn starts, a prompt is sent, a new session, the switch off), so an entry on disk is always the
//! session's current one: a lane that opens on the session answers it as `get_next_prompt`'s `last` at once.
//!
//! Kept in `<userData>/next-prompt-kept.json` (0600, a JSON array, newest [`MAX_ENTRIES`], none older than
//! [`MAX_AGE_MS`]), written off the lane (`spawn_blocking`) through `write_kept` (a full disk keeps the content and
//! tries again), each save writing the newest state. Without a file (tests) nothing is kept.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::disk::saves::{waiting_content, write_kept};

const MAX_ENTRIES: usize = 200;
const MAX_AGE_MS: u64 = 14 * 24 * 60 * 60 * 1000;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entry {
    /// The session's identity as the composer files a suggestion (`sessionFile || sessionId`).
    session: String,
    /// `NextPromptLast`.
    last: Value,
    at: u64,
}

#[derive(Default)]
struct Store {
    entries: Vec<Entry>,
    saving: bool,
}

impl Store {
    fn load(file: &Path, now: u64) -> Store {
        let entries = waiting_content(file)
            .or_else(|| std::fs::read(file).ok())
            .and_then(|bytes| serde_json::from_slice::<Vec<Value>>(&bytes).ok())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|item| serde_json::from_value::<Entry>(item).ok())
            .collect();
        let mut store = Store {
            entries,
            saving: false,
        };
        store.prune(now);
        store
    }

    fn prune(&mut self, now: u64) -> bool {
        let before = self.entries.len();
        self.entries
            .retain(|entry| now.saturating_sub(entry.at) < MAX_AGE_MS);
        let over = self.entries.len().saturating_sub(MAX_ENTRIES);
        self.entries.drain(..over);
        self.entries.len() != before
    }
}

static STORES: LazyLock<Mutex<HashMap<PathBuf, Store>>> = LazyLock::new(Mutex::default);
/// One save at a time, each reading the entries when it writes: the last write holds the newest state.
static WRITES: Mutex<()> = Mutex::new(());

fn stores() -> MutexGuard<'static, HashMap<PathBuf, Store>> {
    STORES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// Runs `work` on `file`'s entries and saves them when `work` says they changed.
fn with<T>(file: Option<&Path>, work: impl FnOnce(&mut Vec<Entry>) -> (T, bool)) -> Option<T> {
    let file = file?;
    let now = now_ms();
    let (value, save) = {
        let mut stores = stores();
        let store = stores
            .entry(file.to_path_buf())
            .or_insert_with(|| Store::load(file, now));
        let (value, changed) = work(&mut store.entries);
        let changed = store.prune(now) || changed;
        let save = changed && !store.saving;
        if save {
            store.saving = true;
        }
        (value, save)
    };
    if save {
        let file = file.to_path_buf();
        let flush = move || flush(&file);
        // The lane never waits on the disk.
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(flush)),
            Err(_) => flush(),
        }
    }
    Some(value)
}

fn flush(file: &Path) {
    let _turn = WRITES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let bytes = {
        let mut stores = stores();
        let Some(store) = stores.get_mut(file) else {
            return;
        };
        store.saving = false;
        serde_json::to_vec(&store.entries).unwrap_or_default()
    };
    if let Err(fault) = write_kept(file, &bytes, Some(0o600), 0o700) {
        eprintln!("[next-prompt-kept] not saved: {}", fault.message);
    }
}

/// The session's kept suggestion, if any.
pub(super) fn kept(file: Option<&Path>, session: &str) -> Option<Value> {
    with(file, |entries| {
        let last = entries
            .iter()
            .find(|entry| entry.session == session)
            .map(|entry| entry.last.clone());
        (last, false)
    })
    .flatten()
}

/// Keeps `last` as the session's suggestion (it becomes the newest entry).
pub(super) fn keep(file: Option<&Path>, session: &str, last: &Value) {
    with(file, |entries| {
        entries.retain(|entry| entry.session != session);
        entries.push(Entry {
            session: session.to_owned(),
            last: last.clone(),
            at: now_ms(),
        });
        ((), true)
    });
}

/// Lets the session's suggestion go: it is stale.
pub(super) fn forget(file: Option<&Path>, session: &str) {
    with(file, |entries| {
        let before = entries.len();
        entries.retain(|entry| entry.session != session);
        ((), entries.len() != before)
    });
}

/// Drops this process's copy of `file`, so the next read is the disk's (a test's relaunch).
#[cfg(test)]
pub(super) fn reload(file: &Path) {
    let _turn = WRITES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    stores().remove(file);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_suggestion_survives_a_relaunch_and_goes_once_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("next-prompt-kept.json");
        let last = serde_json::json!({ "id": "s-1", "candidates": ["로그 보여줘"], "at": 1 });
        keep(Some(&file), "session-a", &last);
        keep(Some(&file), "session-b", &last);
        reload(&file);
        assert_eq!(kept(Some(&file), "session-a"), Some(last.clone()));
        forget(Some(&file), "session-a");
        reload(&file);
        assert_eq!(kept(Some(&file), "session-a"), None);
        assert_eq!(kept(Some(&file), "session-b"), Some(last));
        assert_eq!(kept(None, "session-b"), None, "no file, nothing kept");
    }
}
