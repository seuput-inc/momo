//! Which sessions are chats (was `src/main/session-kinds.ts`). Stock omp has no session kind: a chat tab is plain omp
//! started in the GUI's default workspace, so the GUI remembers the ids of the sessions its chat tabs created, and the
//! session list (`sessions.listed`, `sessions.kind`) labels them for the sidebar's Chats section. Sessions the old
//! forked agent wrote carry the label in their header instead (`legacy_chat`).
//!
//! Kept in `<userData>/session-kinds.json` (`{"chat":[id, …]}`, oldest first). Main marks a chat through the hub kind
//! `kinds`, a synchronous call, so a new chat is labelled before the next list is read. Only the mark runs
//! on the hub. A blocking worker merges the old record and saves through `write_kept`, which keeps the
//! latest snapshot in memory on a full disk and saves it when there is room.

use crate::relock::Relock;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock};

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::disk::saves::{waiting_content, write_kept};
use crate::hub::{Kind, Outcome, params};

#[derive(Default)]
struct Chats {
    order: Vec<String>,
    ids: HashSet<String>,
    writing: bool,
}

impl Chats {
    fn load(file: &Path) -> Chats {
        let mut chats = Chats::default();
        // No record yet, or a damaged one: no chats. What waits for room on a full disk is newer than the file.
        let ids = waiting_content(file)
            .or_else(|| std::fs::read(file).ok())
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|value| value.get("chat")?.as_array().cloned())
            .unwrap_or_default();
        for id in ids {
            if let Some(id) = id.as_str() {
                chats.add(id);
            }
        }
        chats
    }

    fn add(&mut self, id: &str) -> bool {
        if !self.ids.insert(id.to_owned()) {
            return false;
        }
        self.order.push(id.to_owned());
        true
    }
}

#[derive(Default)]
struct Record {
    loaded: OnceLock<()>,
    chats: Mutex<Chats>,
    // Only a writer and shutdown ever wait here. Marks and lists use the in-memory record.
    writer: Mutex<()>,
}

static FILES: LazyLock<Mutex<HashMap<PathBuf, Arc<Record>>>> = LazyLock::new(Default::default);

fn record(file: &Path) -> Arc<Record> {
    Arc::clone(FILES.relock().entry(file.to_owned()).or_default())
}

impl Record {
    fn current(&self, file: &Path) -> MutexGuard<'_, Chats> {
        self.loaded.get_or_init(|| {
            let mut saved = Chats::load(file);
            let mut pending = self.chats.relock();
            // A mark can arrive before or during the first read. Oldest ids still come first.
            let before = saved.order.len();
            for id in &pending.order {
                saved.add(id);
            }
            saved.writing = saved.order.len() != before;
            *pending = saved;
        });
        self.chats.relock()
    }

    fn drain(&self, file: &Path, write: impl Fn(&Path, &[String])) {
        let _writer = self.writer.relock();
        let mut chats = self.current(file);
        while chats.writing {
            let order = chats.order.clone();
            drop(chats);
            write(file, &order);
            chats = self.chats.relock();
            // Marks only append. Retire under the same lock as mark, or save one newer snapshot.
            chats.writing = chats.order.len() != order.len();
        }
    }
}

/// Which of `ids` the record at `file` names as chats, in order; all false without a record.
pub fn which(file: Option<&Path>, ids: &[&str]) -> Vec<bool> {
    match file {
        Some(file) => {
            let record = record(file);
            let chats = record.current(file);
            ids.iter().map(|id| chats.ids.contains(*id)).collect()
        }
        None => vec![false; ids.len()],
    }
}

fn mark(file: &Path, id: &str) {
    mark_with(file, id, save);
}

fn save(file: &Path, ids: &[String]) {
    let bytes = json!({ "chat": ids }).to_string();
    if let Err(fault) = write_kept(file, bytes.as_bytes(), None, 0o700) {
        eprintln!("[session-kinds] not saved: {}", fault.message);
    }
}

fn mark_with(file: &Path, id: &str, write: impl Fn(&Path, &[String]) + Send + 'static) {
    let record = record(file);
    let mut chats = record.chats.relock();
    if !chats.add(id) || chats.writing {
        return;
    }
    chats.writing = true;
    drop(chats);
    let file = file.to_owned();
    tokio::task::spawn_blocking(move || record.drain(&file, write));
}

/// Before exit, join an active writer or take over its queued work. The hub has its own runtime.
pub fn flush() {
    let records = FILES.relock().clone();
    for (file, record) in records {
        record.drain(&file, save);
    }
}

// ---- the hub kind -------------------------------------------------------------------------------------------------

pub const KIND: Kind = Kind {
    name: "kinds",
    open: |_, _, _| Ok(()),
    call,
    close: |_| {},
};

#[derive(Deserialize)]
struct Marked {
    file: PathBuf,
    id: String,
}

fn call(_: u64, method: &str, raw: &RawValue) -> Outcome {
    match method {
        "mark" => match params::<Marked>(raw) {
            Ok(marked) => {
                mark(&marked.file, &marked.id);
                Outcome::Now(Ok(Value::Null))
            }
            Err(fault) => Outcome::Now(Err(fault)),
        },
        _ => Outcome::fault("no_method", format!("kinds has no {method}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(tempfile::TempDir);

    impl Fixture {
        fn file(&self) -> PathBuf {
            self.0.path().join("session-kinds.json")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let file = self.file();
            // Finish only this test's writer, without holding the shared records lock.
            let record = FILES.relock().remove(&file);
            if let Some(record) = record {
                record.drain(&file, save);
            }
            let _ = crate::disk::saves::remove_kept(&file);
        }
    }

    fn fixture(name: &str) -> Fixture {
        let dir = tempfile::Builder::new()
            .prefix(&format!("momo-kinds-{name}-{}-", std::process::id()))
            .rand_bytes(crate::disk::temp_cleanup::worker::RANDOM)
            .tempdir()
            .unwrap();
        Fixture(dir)
    }

    #[tokio::test]
    async fn fixture_dirs_isolate_chat_records_and_retire_pending_writes_on_unwind() {
        let first = fixture("kept");
        let path = first.file();
        std::fs::write(&path, b"{}").unwrap();
        let second = fixture("kept");
        let other = second.file();
        assert_ne!(path, other);
        assert!(path.is_file());
        mark(&other, "pending");
        let result = std::panic::catch_unwind(move || {
            let _owner = second;
            std::panic::resume_unwind(Box::new(()))
        });
        assert!(result.is_err());
        assert!(!FILES.relock().contains_key(&other));
        assert!(!other.parent().unwrap().try_exists().unwrap());
        assert!(path.is_file());
        drop(first);
        assert!(!path.parent().unwrap().try_exists().unwrap());
    }

    #[tokio::test]
    async fn a_marked_chat_is_saved_in_order_and_read_back_by_a_new_core() {
        let dir = fixture("kept");
        let file = dir.file();
        std::fs::write(&file, r#"{"chat":["old"]}"#).unwrap();
        mark(&file, "new");
        mark(&file, "old");
        assert_eq!(
            which(Some(&file), &["old", "new", "other"]),
            [true, true, false]
        );
        record(&file).drain(&file, save);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            r#"{"chat":["old","new"]}"#
        );
        FILES.relock().remove(&file);
        assert_eq!(which(Some(&file), &["new"]), [true]);
    }

    #[tokio::test]
    async fn session_labels_save_off_the_hub_and_flush_every_mark_made_during_a_write() {
        use std::sync::mpsc;
        use std::thread;

        let dir = fixture("slow");
        let file = dir.file();
        let hub = thread::current().id();
        let (entered, writes) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        mark_with(&file, "first", move |file, ids| {
            entered.send(thread::current().id()).unwrap();
            if ids.len() == 1 && thread::current().id() != hub {
                resume.recv().unwrap();
            }
            save(file, ids);
        });
        assert_ne!(writes.recv().unwrap(), hub);
        mark(&file, "second");
        mark(&file, "first");
        assert_eq!(which(Some(&file), &["first", "second"]), [true, true]);
        assert!(!file.exists());
        release.send(()).unwrap();
        flush();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            r#"{"chat":["first","second"]}"#
        );
    }

    #[test]
    fn a_damaged_or_missing_record_names_no_chat() {
        let dir = fixture("damaged");
        let file = dir.file();
        assert_eq!(which(Some(&file), &["a"]), [false]);
        FILES.relock().remove(&file);
        std::fs::write(&file, r#"{"chat":"a"}"#).unwrap();
        assert_eq!(which(Some(&file), &["a"]), [false]);
        assert_eq!(which(None, &["a"]), [false]);
    }
}
