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
    /// Set while the file could not be read (locked by another program, a transient error; not missing, not corrupt):
    /// `entries` then holds only what this process changed since, replayed over the file once it reads. Nothing is
    /// written meanwhile, since a write would drop every other session's entry.
    unread: Option<Vec<Change>>,
}

/// One change to the entries, kept to replay over a file that could not be read yet.
#[derive(Clone)]
enum Change {
    Keep(Entry),
    Forget(String),
}

impl Change {
    /// Applies the change; whether the entries changed.
    fn apply(&self, entries: &mut Vec<Entry>) -> bool {
        match self {
            Change::Keep(entry) => {
                entries.retain(|kept| kept.session != entry.session);
                entries.push(entry.clone());
                true
            }
            Change::Forget(session) => {
                let before = entries.len();
                entries.retain(|entry| entry.session != *session);
                entries.len() != before
            }
        }
    }
}

/// The file's entries: none when it is missing or not a list of entries (it is rewritten whole), an error when it
/// could not be read now.
fn read(file: &Path) -> std::io::Result<Vec<Entry>> {
    #[cfg(test)]
    if tests::unreadable(file) {
        return Err(std::io::Error::other("the file is locked"));
    }
    let bytes = match waiting_content(file).map_or_else(|| std::fs::read(file), Ok) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    Ok(serde_json::from_slice::<Vec<Value>>(&bytes)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|item| serde_json::from_value::<Entry>(item).ok())
        .collect())
}

impl Store {
    fn load(file: &Path) -> Store {
        match read(file) {
            Ok(entries) => Store {
                entries,
                ..Store::default()
            },
            Err(_) => Store {
                unread: Some(Vec::new()),
                ..Store::default()
            },
        }
    }

    /// A store the file could not be read into tries again: the file's entries with this process's changes over
    /// them. Whether that changed what is to be saved.
    fn retry(&mut self, file: &Path) -> bool {
        let Some(changes) = &self.unread else {
            return false;
        };
        let Ok(mut entries) = read(file) else {
            return false;
        };
        for change in changes {
            change.apply(&mut entries);
        }
        let changed = !changes.is_empty();
        self.entries = entries;
        self.unread = None;
        changed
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

/// Runs `work` on `file`'s entries (`change`, if any, applied first) and saves them when they changed and the file
/// was read.
fn with<T>(
    file: Option<&Path>,
    change: Option<Change>,
    work: impl FnOnce(&[Entry]) -> T,
) -> Option<T> {
    let file = file?;
    let now = now_ms();
    let (value, save) = {
        let mut stores = stores();
        let store = stores
            .entry(file.to_path_buf())
            .or_insert_with(|| Store::load(file));
        let mut changed = store.retry(file);
        if let Some(change) = change {
            changed |= change.apply(&mut store.entries);
            if let Some(unread) = &mut store.unread {
                unread.push(change);
            }
        }
        let changed = store.prune(now) || changed;
        let value = work(&store.entries);
        let save = changed && store.unread.is_none() && !store.saving;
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
    with(file, None, |entries| {
        entries
            .iter()
            .find(|entry| entry.session == session)
            .map(|entry| entry.last.clone())
    })
    .flatten()
}

/// Keeps `last` as the session's suggestion (it becomes the newest entry).
pub(super) fn keep(file: Option<&Path>, session: &str, last: &Value) {
    let entry = Entry {
        session: session.to_owned(),
        last: last.clone(),
        at: now_ms(),
    };
    with(file, Some(Change::Keep(entry)), |_| ());
}

/// Lets the session's suggestion go: it is stale.
pub(super) fn forget(file: Option<&Path>, session: &str) {
    with(file, Some(Change::Forget(session.to_owned())), |_| ());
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

    /// Files a test made unreadable for now, as another program's lock does on Windows.
    static UNREADABLE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    pub(super) fn unreadable(file: &Path) -> bool {
        UNREADABLE.lock().unwrap().iter().any(|held| held == file)
    }

    fn lock(file: &Path, locked: bool) {
        let mut held = UNREADABLE.lock().unwrap();
        held.retain(|path| path != file);
        if locked {
            held.push(file.to_path_buf());
        }
    }

    /// A read that fails for now (not a missing or corrupt file) never stands for an empty file: nothing is written
    /// over the other sessions' entries, and once the file reads the changes made meanwhile land on top of them.
    #[test]
    fn a_file_that_cannot_be_read_now_keeps_the_other_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("next-prompt-kept.json");
        let last = serde_json::json!({ "id": "s-1", "candidates": ["로그 보여줘"], "at": 1 });
        keep(Some(&file), "session-a", &last);
        keep(Some(&file), "session-gone", &last);
        let on_disk = std::fs::read(&file).unwrap();

        reload(&file);
        lock(&file, true);
        keep(Some(&file), "session-b", &last);
        forget(Some(&file), "session-gone");
        assert_eq!(kept(Some(&file), "session-b"), Some(last.clone()));
        assert_eq!(std::fs::read(&file).unwrap(), on_disk, "nothing written");

        lock(&file, false);
        assert_eq!(kept(Some(&file), "session-a"), Some(last.clone()));
        reload(&file);
        assert_eq!(kept(Some(&file), "session-a"), Some(last.clone()));
        assert_eq!(kept(Some(&file), "session-b"), Some(last));
        assert_eq!(kept(Some(&file), "session-gone"), None);

        // A corrupt file is no list of entries: it starts over.
        std::fs::write(&file, b"{not json").unwrap();
        reload(&file);
        assert_eq!(kept(Some(&file), "session-a"), None);
    }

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
