//! A store's save that finds the disk or its quota full: the file keeps its old bytes (`write_atomic_if` removes its
//! temp file), the caller still gets the error and keeps its state in memory, and the same content is tried again
//! here on a backoff until it lands or a newer save of that file replaces it. While it waits the file is held in the
//! one disk-full list (`full.rs`), which tells main and the person. Main's deferred writer uses the same waits in
//! `deferred.rs`.
//!
//! Each file's writes and retries take that file's turn, so a retry never lands older content over a newer save. The
//! bookkeeping lock is never held across a write: `waiting_content` runs on the hub thread (every prefs read), so one
//! store's save on a busy disk must not stall the hub past main's 2 s answer deadline.

use crate::relock::Relock;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use serde::Deserialize;

use super::full::{self, Hold, Watch};
use super::tree::write_atomic_if;
use crate::server::{Fault, Registry, Reply};

/// Waits between tries while the disk stays full; the last one repeats.
pub(super) const RETRY_MS: [u64; 5] = [5_000, 10_000, 20_000, 40_000, 60_000];

type Writer = dyn Fn(&Path, &[u8], Option<u32>, u32) -> Result<bool, Fault> + Send + Sync;

/// A disk without room or a writer at its disk quota.
pub fn disk_full(fault: &Fault) -> bool {
    fault.message.starts_with("ENOSPC:") || fault.message.starts_with("EDQUOT:")
}

/// A retry must repeat the whole save, including validation and backup rotation.
#[derive(Clone, Copy)]
enum Method {
    Atomic(Option<u32>, u32),
    Store(fn(&Path, &[u8]) -> Result<(), Fault>),
}

impl Method {
    fn run(self, saves: &Saves, file: &Path, bytes: &[u8]) -> Result<bool, Fault> {
        match self {
            Self::Atomic(mode, dir_mode) => (saves.writer)(file, bytes, mode, dir_mode),
            Self::Store(write) => write(file, bytes).map(|()| true),
        }
    }
}

struct Kept {
    bytes: Vec<u8>,
    method: Method,
    /// The file's place in the disk-full list, let go with what it kept.
    _hold: Hold,
}

struct State {
    /// The files waiting for space, with what each should hold.
    kept: HashMap<PathBuf, Kept>,
}

pub struct Saves {
    state: Mutex<State>,
    watch: &'static Watch,
    /// One turn per file: its write and its retries run one at a time.
    turns: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>,
    writer: Box<Writer>,
    delays: Vec<u64>,
}

impl Saves {
    fn new(writer: Box<Writer>, delays: Vec<u64>, watch: &'static Watch) -> Saves {
        Saves {
            state: Mutex::new(State {
                kept: HashMap::new(),
            }),
            watch,
            turns: Mutex::new(HashMap::new()),
            writer,
            delays,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.relock()
    }

    fn turn(&self, file: &Path) -> Arc<Mutex<()>> {
        let mut turns = self.turns.relock();
        Arc::clone(turns.entry(file.to_path_buf()).or_default())
    }

    fn delay(&self, tries: usize) -> Duration {
        let last = self.delays.len().saturating_sub(1);
        let ms = self.delays.get(tries.min(last)).copied().unwrap_or(60_000);
        Duration::from_millis(ms)
    }

    /// Writes `bytes` to `file`. A full disk is still returned as the error, and the content is kept and tried again;
    /// any other result means the file no longer waits for space (a newer save replaced what was kept).
    pub fn write(
        self: &Arc<Self>,
        file: &Path,
        bytes: &[u8],
        mode: Option<u32>,
        dir_mode: u32,
    ) -> Result<bool, Fault> {
        self.write_with(file, bytes, Method::Atomic(mode, dir_mode))
    }

    fn write_with(
        self: &Arc<Self>,
        file: &Path,
        bytes: &[u8],
        method: Method,
    ) -> Result<bool, Fault> {
        let turn = self.turn(file);
        let _turn = turn.relock();
        let result = method.run(self, file, bytes);
        let mut state = self.lock();
        if matches!(&result, Err(fault) if disk_full(fault)) {
            match state.kept.get_mut(file) {
                Some(kept) => {
                    kept.bytes = bytes.to_vec();
                    kept.method = method;
                }
                None => {
                    let kept = Kept {
                        bytes: bytes.to_vec(),
                        method,
                        _hold: self.watch.hold(file),
                    };
                    state.kept.insert(file.to_path_buf(), kept);
                    self.retry(file);
                }
            }
        } else {
            state.kept.remove(file);
        }
        result
    }

    /// A rejected proposal must never become a later save. Leave any older ordinary save owed
    /// unless the new bytes actually replaced the file, under the same turn as its retry.
    pub fn commit(&self, file: &Path, bytes: &[u8], mode: u32) -> Result<(), Fault> {
        let turn = self.turn(file);
        let _turn = turn.relock();
        if !(self.writer)(file, bytes, Some(mode), 0o777)? {
            return Err(Fault::new("not_saved", "The file was not replaced."));
        }
        self.lock().kept.remove(file);
        Ok(())
    }

    fn retry(self: &Arc<Self>, file: &Path) {
        #[cfg(test)]
        if self.delays.is_empty() {
            return;
        }
        let saves = Arc::clone(self);
        let file = file.to_path_buf();
        std::thread::spawn(move || {
            let mut tries = 0;
            loop {
                std::thread::sleep(saves.delay(tries));
                tries += 1;
                if saves.retry_once(&file) {
                    return;
                }
            }
        });
    }

    pub fn waiting_for_space(&self, file: &Path) -> bool {
        self.lock().kept.contains_key(file)
    }

    #[cfg(test)]
    pub fn manual(writer: Box<Writer>) -> Arc<Self> {
        Arc::new(Self::new(writer, Vec::new(), full::test_watch()))
    }

    pub fn retry_once(&self, file: &Path) -> bool {
        let turn = self.turn(file);
        let held = turn.relock();
        // Only a write of this file changes what it keeps, and that write waits for this turn.
        let Some((bytes, method)) = self
            .lock()
            .kept
            .get(file)
            .map(|kept| (kept.bytes.clone(), kept.method))
        else {
            return true;
        };
        let result = method.run(self, file, &bytes);
        if matches!(&result, Err(fault) if disk_full(fault)) {
            return false;
        }
        // Release the disk-full hold before anyone can observe the file missing from `kept`.
        // The retry already owns the bytes it wrote, even if a newer save takes the next turn.
        {
            let mut state = self.lock();
            state
                .kept
                .remove(file)
                .expect("kept under this file's turn");
        }
        // `saved_after_retry` takes the visuals catalog's lock, whose holder may be waiting for this file's turn.
        drop(held);
        match result {
            Ok(true) => crate::visuals::saved_after_retry(file, &bytes, self),
            Err(fault) => eprintln!(
                "momo-core: couldn't save {} after the disk was full: {}",
                file.display(),
                fault.message
            ),
            Ok(false) => (),
        }
        true
    }

    /// Deletes `file` and forgets what waited to be written to it, in the file's turn, so no retry brings back a file
    /// its store removed (a closed terminal's history).
    fn remove(&self, file: &Path) -> std::io::Result<()> {
        let turn = self.turn(file);
        let _turn = turn.relock();
        self.lock().kept.remove(file);
        match std::fs::remove_file(file) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}

pub static SAVES: LazyLock<Arc<Saves>> = LazyLock::new(|| {
    Arc::new(Saves::new(
        Box::new(|file, bytes, mode, dir_mode| {
            write_atomic_if(file, bytes, mode, dir_mode, &|| true)
        }),
        RETRY_MS.to_vec(),
        &full::WATCH,
    ))
});

/// `write_atomic_if(file, bytes, mode, dir_mode, &|| true)` for a store that keeps its state in memory and saves it on
/// every change: on a full disk the content waits and is saved when there is room (`Saves::write`).
pub fn write_kept(
    file: &Path,
    bytes: &[u8],
    mode: Option<u32>,
    dir_mode: u32,
) -> Result<bool, Fault> {
    SAVES.write(file, bytes, mode, dir_mode)
}

/// Like `write_kept`, with a store-specific writer that runs under the same per-file lock
/// on the initial attempt and every disk-full retry.
pub fn write_kept_with(
    file: &Path,
    bytes: &[u8],
    write: fn(&Path, &[u8]) -> Result<(), Fault>,
) -> Result<bool, Fault> {
    SAVES.write_with(file, bytes, Method::Store(write))
}

pub fn waiting_content(file: &Path) -> Option<Vec<u8>> {
    SAVES.lock().kept.get(file).map(|kept| kept.bytes.clone())
}

/// Tests: `file` waits for space with `bytes`, as after a save that found the disk full (no retry is started); `None`
/// stops it waiting.
#[cfg(test)]
pub fn set_waiting_for_test(file: &Path, bytes: Option<&[u8]>) {
    let mut state = SAVES.lock();
    match bytes {
        Some(bytes) => {
            state.kept.insert(
                file.to_path_buf(),
                Kept {
                    bytes: bytes.to_vec(),
                    method: Method::Atomic(Some(0o600), 0o700),
                    _hold: full::WATCH.hold(file),
                },
            );
        }
        None => {
            state.kept.remove(file);
        }
    }
}

/// Removes a file `write_kept` writes, with any content still waiting for space (`Saves::remove`).
pub fn remove_kept(file: &Path) -> std::io::Result<()> {
    SAVES.remove(file)
}

#[derive(Deserialize)]
struct WriteKept {
    file: String,
    text: String,
}

/// `disk.writeKept {file, text}`: another process's store file written through `write_kept`, so a full disk keeps the
/// content, tries again here and tells main as the core's own stores do. The shell's `<userData>/window-state.json`
/// (`tauri-shell/src/window_state.rs`). Owner-only file (0600). Answers whether it was written; a full disk is still
/// the error, as for every store.
fn write_text(file: &str, text: &str) -> Result<bool, Fault> {
    let file = Path::new(file);
    if !file.is_absolute() {
        return Err(Fault::new(
            "invalid_params",
            "file must be an absolute path",
        ));
    }
    write_kept(file, text.as_bytes(), Some(0o600), 0o777)
}

pub fn register(registry: &mut Registry) {
    registry.add("disk.writeKept", |call| {
        Box::pin(async move {
            let WriteKept { file, text } = call.params()?;
            let written = crate::git::read::blocking(move || write_text(&file, &text)).await??;
            Reply::json(&written)
        })
    });
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("momo-core-saves-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn enospc() -> Fault {
        Fault::new("io", "ENOSPC: no space left on device, open 'x.tmp'")
    }

    /// A disk that can be full: while it is, nothing is written and the file keeps its bytes (as `write_atomic_if`
    /// leaves it); otherwise the real atomic write.
    fn disk(full: &Arc<AtomicBool>, other: Option<&'static str>) -> Box<Writer> {
        let full = Arc::clone(full);
        Box::new(move |file, bytes, mode, dir_mode| {
            if let Some(message) = other {
                return Err(Fault::new("io", message));
            }
            if full.load(Ordering::SeqCst) {
                return Err(enospc());
            }
            write_atomic_if(file, bytes, mode, dir_mode, &|| true)
        })
    }

    /// A store's saves with a disk-full list of their own, which the test reads.
    fn saves(writer: Box<Writer>, delays: Vec<u64>) -> (Arc<Saves>, &'static Watch) {
        let watch = full::test_watch();
        (Arc::new(Saves::new(writer, delays, watch)), watch)
    }

    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(5), "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_full_disk_keeps_the_old_file_tells_once_and_saves_the_newest_content_when_there_is_room() {
        let dir = temp("retry");
        let file = dir.join("state.json");
        fs::write(&file, "old").unwrap();
        let full = Arc::new(AtomicBool::new(true));
        let (saves, watch) = saves(disk(&full, None), vec![10]);

        let first = saves.write(&file, b"new", Some(0o600), 0o700);
        assert!(first.unwrap_err().message.starts_with("ENOSPC:"));
        assert!(saves.write(&file, b"newer", Some(0o600), 0o700).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "old");
        assert_eq!(watch.names(), ["state.json"]);
        assert_eq!(watch.holders(&file), 1);

        full.store(false, Ordering::SeqCst);
        until("the newest content is saved", || {
            fs::read_to_string(&file).unwrap() == "newer"
        });
        until("the file is told as saved", || {
            !saves.waiting_for_space(&file)
        });
        assert!(watch.names().is_empty());
        assert!(fs::read_dir(&dir).unwrap().count() == 1, "no temp file");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_full_retry_repeats_the_store_writer_with_the_latest_bytes() {
        let dir = temp("custom");
        let path = dir.join("prefs.json");
        let saves = Saves::manual(Box::new(|_, _, _, _| panic!("lost the store writer")));
        let method = Method::Store(|file, bytes| {
            if !file.exists() {
                return Err(enospc());
            }
            super::super::tree::write_json::<serde_json::Value>(file, bytes, |_| Ok(()))
        });
        for bytes in [b"1", b"2"] {
            assert!(saves.write_with(&path, bytes, method).is_err());
        }
        fs::write(&path, b"0").unwrap();
        assert!(saves.retry_once(&path));
        assert_eq!(fs::read(path).unwrap(), b"2");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_disk_quota_error_keeps_the_write_until_quota_is_available() {
        let dir = temp("quota");
        let file = dir.join("state.json");
        fs::write(&file, b"old").unwrap();
        #[cfg(unix)]
        let quota = libc::EDQUOT;
        #[cfg(windows)]
        let quota = 1295; // ERROR_DISK_QUOTA_EXCEEDED
        let full = AtomicBool::new(true);
        let saves = Saves::manual(Box::new(move |file, bytes, mode, dir_mode| {
            if full.swap(false, Ordering::SeqCst) {
                Err(super::super::tree::fault(
                    &std::io::Error::from_raw_os_error(quota),
                    "write",
                    file,
                ))
            } else {
                write_atomic_if(file, bytes, mode, dir_mode, &|| true)
            }
        }));
        let failed = saves.write(&file, b"new", Some(0o600), 0o700).unwrap_err();
        assert!(failed.message.starts_with("EDQUOT:"));
        assert_eq!(fs::read(&file).unwrap(), b"old");
        assert!(saves.waiting_for_space(&file));
        assert!(saves.retry_once(&file));
        assert_eq!(fs::read(&file).unwrap(), b"new");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_newer_save_that_lands_is_never_overwritten_by_the_retry_of_an_older_one() {
        let dir = temp("newer");
        let file = dir.join("state.json");
        let full = Arc::new(AtomicBool::new(true));
        let (saves, watch) = saves(disk(&full, None), vec![20]);

        assert!(saves.write(&file, b"older", None, 0o700).is_err());
        assert_eq!(watch.names(), ["state.json"]);
        full.store(false, Ordering::SeqCst);
        assert!(saves.write(&file, b"newer", None, 0o700).unwrap());
        assert_eq!(fs::read_to_string(&file).unwrap(), "newer");

        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(fs::read_to_string(&file).unwrap(), "newer");
        assert!(watch.names().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failure_that_is_not_a_full_disk_is_only_returned() {
        let dir = temp("other");
        let file = dir.join("state.json");
        let full = Arc::new(AtomicBool::new(false));
        let (saves, watch) = saves(
            disk(&full, Some("EACCES: permission denied, open 'x'")),
            vec![10],
        );

        assert!(saves.write(&file, b"x", None, 0o700).is_err());
        assert!(watch.names().is_empty());
        assert!(saves.lock().kept.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_removed_file_is_not_written_back_by_the_retry_of_content_that_waited_for_space() {
        let dir = temp("remove");
        let file = dir.join("history.json");
        fs::write(&file, "old").unwrap();
        let full = Arc::new(AtomicBool::new(true));
        let (saves, watch) = saves(disk(&full, None), vec![10]);

        assert!(saves.write(&file, b"secret", Some(0o600), 0o700).is_err());
        saves.remove(&file).unwrap();
        assert!(watch.names().is_empty());
        assert!(!file.exists());
        saves.remove(&file).unwrap();
        full.store(false, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        assert!(!file.exists(), "the kept content came back");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_save_held_up_by_the_disk_never_holds_up_another_file_or_the_waiting_check() {
        use std::sync::mpsc;
        let dir = temp("slow");
        let slow = dir.join("journal.json");
        let quick = dir.join("prefs.json");
        let (entered, writing) = mpsc::channel::<()>();
        let (release, held) = mpsc::channel::<()>();
        let held = Mutex::new(held);
        let slow_name = slow.clone();
        let saves = Saves::manual(Box::new(move |file, bytes, mode, dir_mode| {
            if file == slow_name {
                let _ = entered.send(());
                let _ = held.lock().unwrap().recv();
            }
            write_atomic_if(file, bytes, mode, dir_mode, &|| true)
        }));
        let writer = {
            let saves = Arc::clone(&saves);
            let slow = slow.clone();
            std::thread::spawn(move || saves.write(&slow, b"slow", None, 0o700))
        };
        writing.recv().unwrap();

        let (done, finished) = mpsc::channel();
        {
            let saves = Arc::clone(&saves);
            let quick = quick.clone();
            std::thread::spawn(move || {
                let waiting = saves.waiting_for_space(&quick);
                let saved = saves.write(&quick, b"{}", None, 0o700).is_ok();
                let _ = done.send((waiting, saved));
            });
        }
        let answered = finished.recv_timeout(Duration::from_secs(5));
        release.send(()).unwrap();
        assert!(writer.join().unwrap().unwrap());
        assert_eq!(
            answered,
            Ok((false, true)),
            "the other file waited for the slow save"
        );
        assert_eq!(fs::read_to_string(&slow).unwrap(), "slow");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn another_process_store_file_is_written_only_at_an_absolute_path() {
        let dir = temp("write-text");
        let file = dir.join("window-state.json");
        assert!(write_text(file.to_str().unwrap(), "{\"a\":1}").unwrap());
        assert_eq!(fs::read_to_string(&file).unwrap(), "{\"a\":1}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let refused = write_text("window-state.json", "{}").unwrap_err();
        assert_eq!(refused.code, "invalid_params");
        assert!(!Path::new("window-state.json").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
