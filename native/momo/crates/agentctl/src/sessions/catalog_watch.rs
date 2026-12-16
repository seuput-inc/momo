//! What a list of the owner catalog keeps of the native journals between two lists (`JournalStore::catalog_headers`).
//!
//! A kept read is used only while a watch of its folder runs: the watch names every journal that changes, and that
//! journal is opened again by the next list (so is one whose listing stamp moved). The name covers what a stamp cannot
//! show (a rewrite of the same size in the same clock step, a Windows folder listing that trails a write); the stamp
//! covers a list that runs before the watch's settle has reported. Whatever the watch cannot name (its
//! start, its end, a change the system dropped, an entry that is not a journal) makes the next list open every journal
//! again. With no watch running, a list opens every journal, as it did before anything was kept.
//!
//! The rows themselves are made fresh by every list: a tombstone, a lane, who holds a session and who opened it are
//! never kept here, only what a journal's file says.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use crate::agent::AgentError;
use crate::agent::journal::{CatalogHeaders, CatalogReads, JournalStore};
use crate::relock::Relock;

use super::watch::Report;

#[derive(Default)]
struct Folder {
    /// The watches registered for this folder, and whether each one watches it now.
    watches: HashMap<u64, bool>,
    /// Journals named changed since a list last took them.
    named: HashSet<String>,
    /// Anything may have changed since a list last looked: the next one opens every journal.
    all: bool,
    kept: Arc<Mutex<CatalogHeaders>>,
}

impl Folder {
    fn watched(&self) -> bool {
        self.watches.values().any(|on| *on)
    }
}

static FOLDERS: LazyLock<Mutex<HashMap<PathBuf, Folder>>> = LazyLock::new(Default::default);

/// One watch of a journal folder, as its reports name it. A copy goes into the watch's report callback.
#[derive(Clone)]
pub(super) struct JournalWatch {
    root: PathBuf,
    id: u64,
}

/// A watch's registration with its folder. Dropping it (the watch was stopped or replaced) ends what that watch
/// vouched for, even if its task has not stopped yet: its later reports are ignored.
pub(super) struct Registered(JournalWatch);

/// Registers a watch of the journal folder `root` that is about to start; nothing is kept on its word until it
/// reports that it watches.
pub(super) fn register(root: &Path) -> Registered {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut folders = FOLDERS.relock();
    let folder = folders.entry(root.to_path_buf()).or_default();
    folder.watches.insert(id, false);
    folder.all = true;
    Registered(JournalWatch {
        root: root.to_path_buf(),
        id,
    })
}

impl Registered {
    pub(super) fn watch(&self) -> JournalWatch {
        self.0.clone()
    }
}

impl Drop for Registered {
    fn drop(&mut self) {
        let mut folders = FOLDERS.relock();
        if let Some(folder) = folders.get_mut(&self.0.root) {
            folder.watches.remove(&self.0.id);
            folder.all = true;
            if folder.watches.is_empty() {
                folders.remove(&self.0.root);
            }
        }
    }
}

impl JournalWatch {
    /// Takes in what the watch reported. Called before the report is sent on, so the list it starts sees it.
    pub(super) fn report(&self, report: &Report) {
        let mut folders = FOLDERS.relock();
        let Some(folder) = folders
            .get_mut(&self.root)
            .filter(|folder| folder.watches.contains_key(&self.id))
        else {
            return;
        };
        match report {
            // Started (or started again): what changed before is not known.
            Report::Watching { .. } => {
                folder.watches.insert(self.id, true);
                folder.all = true;
            }
            Report::Unwatched => {
                folder.watches.insert(self.id, false);
                folder.all = true;
            }
            Report::Anything => folder.all = true,
            Report::Changed(settled) => {
                for entry in settled {
                    match journal_of(&entry.name) {
                        Some(id) => {
                            folder.named.insert(id.to_owned());
                        }
                        None => folder.all = true,
                    }
                }
            }
        }
        if folder.all {
            folder.named.clear();
        }
    }
}

/// The journal a settled name is: `<id>.jsonl` directly in the folder. Anything else is not named by one id.
fn journal_of(name: &str) -> Option<&str> {
    name.strip_suffix(".jsonl")
        .filter(|id| !id.is_empty() && !id.contains(['/', '\\']))
}

/// Every journal's catalog read for one list: what the folder keeps while a watch of it runs, opening only the
/// journals named or restamped since; with no watch running, every journal is opened.
pub(super) fn catalog_headers(store: &JournalStore) -> Result<CatalogReads, AgentError> {
    let kept = FOLDERS
        .relock()
        .get(store.root())
        .filter(|folder| folder.watched())
        .map(|folder| Arc::clone(&folder.kept));
    let Some(kept) = kept else {
        return store.catalog_headers(&mut CatalogHeaders::default());
    };
    // Held through the read: a report taken in after this list took the names waits for the next list.
    let mut reads = kept.relock();
    {
        let mut folders = FOLDERS.relock();
        match folders.get_mut(store.root()) {
            Some(folder) if folder.watched() && Arc::ptr_eq(&folder.kept, &kept) => {
                if std::mem::take(&mut folder.all) {
                    reads.clear();
                }
                for id in folder.named.drain() {
                    reads.changed(&id);
                }
            }
            // The watch ended between the two looks.
            _ => reads.clear(),
        }
    }
    store.catalog_headers(&mut reads)
}

/// How many journals the lists of this folder opened from what it keeps (tests).
#[cfg(test)]
pub(super) fn opened(root: &Path) -> Option<u64> {
    let kept = FOLDERS
        .relock()
        .get(root)
        .map(|folder| Arc::clone(&folder.kept))?;
    Some(kept.relock().opened())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::backends::direct_api::ConversationMessage;
    use crate::agent::journal::{JournalEntry, JournalHeader};
    use crate::agent::types::{BackendId, DirectApiProvider};
    use crate::sessions::watch::Settled;

    fn append(store: &JournalStore, id: &str, text: &str) {
        store
            .append_entry(
                id,
                &JournalEntry::Message {
                    seq: 1,
                    timestamp_ms: 1,
                    message: ConversationMessage::user(text),
                },
            )
            .unwrap();
    }

    fn each(store: &JournalStore) -> CatalogReads {
        store
            .list_ids()
            .unwrap()
            .into_iter()
            .map(|id| {
                let read = store.catalog_header(&id);
                (id, read)
            })
            .collect()
    }

    fn changed(names: &[&str]) -> Report {
        Report::Changed(
            names
                .iter()
                .map(|name| Settled {
                    name: (*name).to_owned(),
                    gone: false,
                })
                .collect(),
        )
    }

    #[test]
    fn a_watched_folder_reopens_only_what_its_watch_named_and_everything_after_what_it_could_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("agent-journals");
        let store = JournalStore::new(&root);
        let backend = BackendId::DirectApi(DirectApiProvider::Anthropic);
        for id in ["a", "b", "c"] {
            store.create_new(&JournalHeader::new(id, backend)).unwrap();
            append(&store, id, &format!("First of {id}"));
        }
        let list = || {
            let listed = catalog_headers(&store).unwrap();
            assert_eq!(listed, each(&store));
            listed
        };
        // Nothing vouches for the folder yet: every list opens every journal, keeping nothing.
        list();
        assert_eq!(opened(&root), None);
        let registered = register(&root);
        let watch = registered.watch();
        list();
        assert_eq!(opened(&root), Some(0));

        watch.report(&Report::Watching { missed: false });
        list();
        assert_eq!(opened(&root), Some(3));
        list();
        assert_eq!(opened(&root), Some(3), "an unchanged folder opens nothing");

        // A named journal is opened again, and only it (`list` holds every answer to a fresh read).
        append(&store, "b", "Second of b");
        watch.report(&changed(&["b.jsonl"]));
        list();
        assert_eq!(opened(&root), Some(4));
        watch.report(&changed(&["c.jsonl"]));
        list();
        assert_eq!(
            opened(&root),
            Some(5),
            "named though its stamp did not move"
        );

        // What the watch cannot name by one journal reopens every journal.
        for report in [
            changed(&["moved-away"]),
            changed(&["sub/a.jsonl"]),
            Report::Anything,
            Report::Watching { missed: true },
        ] {
            let before = opened(&root).unwrap();
            watch.report(&changed(&["a.jsonl"]));
            watch.report(&report);
            list();
            assert_eq!(opened(&root), Some(before + 3));
        }

        // An ended watch vouches for nothing: lists open every journal and leave the kept reads alone.
        watch.report(&Report::Unwatched);
        let before = opened(&root).unwrap();
        list();
        assert_eq!(opened(&root), Some(before));
        // Started again: everything is read once more before anything is kept.
        watch.report(&Report::Watching { missed: true });
        list();
        assert_eq!(opened(&root), Some(before + 3));

        // A stopped watch's late report changes nothing: the folder is no longer kept at all.
        drop(registered);
        watch.report(&Report::Watching { missed: false });
        list();
        assert_eq!(opened(&root), None);
    }

    #[test]
    fn a_replaced_watch_vouches_only_once_its_successor_watches() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("agent-journals");
        let store = JournalStore::new(&root);
        let backend = BackendId::DirectApi(DirectApiProvider::OpenAiCompatible);
        store
            .create_new(&JournalHeader::new("one", backend))
            .unwrap();
        append(&store, "one", "Only one");
        let old = register(&root);
        old.watch().report(&Report::Watching { missed: false });
        catalog_headers(&store).unwrap();
        assert_eq!(opened(&root), Some(1));
        // `sessions.watch` again: the new watch registers before the old one is dropped.
        let new = register(&root);
        drop(old);
        catalog_headers(&store).unwrap();
        assert_eq!(opened(&root), Some(1), "not watched yet: nothing is kept");
        new.watch().report(&Report::Watching { missed: false });
        catalog_headers(&store).unwrap();
        assert_eq!(
            opened(&root),
            Some(2),
            "what came before the new watch is read again"
        );
    }
}
