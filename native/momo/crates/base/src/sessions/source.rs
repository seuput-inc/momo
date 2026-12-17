//! Where a tree's raw changes come from: one recursive watch of the whole tree by the operating system, never one
//! per folder. libuv's macOS backend keeps one FSEvents stream for all its watches and recreates it, from "now",
//! whenever a watched folder is added or removed, so a watch per folder dropped the new and removed session files of
//! the whole tree that the old stream had not delivered yet.
//!
//! - Windows: `ReadDirectoryChangesW` on the root (`sys.rs`), read by one thread at a pace (`watched`): a burst is a
//!   few reads of many names, and a system that keeps dropping changes is read less and less often.
//! - macOS: one FSEvents stream on the root (the `notify` crate), file events, no latency.
//! - Anything else (Linux, where the core is built only for the tests CI runs there): the three levels the index
//!   looks at are read again every 300 ms and compared.

use std::io;
use std::path::Path;
#[cfg(any(windows, test))]
use std::time::Duration;

/// What a source says.
pub enum Raw {
    /// Entries that changed, relative to the root, the system's separator between segments; the empty name is the
    /// root itself.
    Names(Vec<String>),
    /// The system dropped changes: anything may have changed. (A scan drops none.)
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    Anything,
    /// The source stopped by itself, and why.
    Ended(String),
}

#[cfg(windows)]
pub use tree::{Source, start};

#[cfg(target_os = "macos")]
pub use fsevents::{Source, start};

#[cfg(not(any(windows, target_os = "macos")))]
pub use scan::{Source, start};

#[cfg(windows)]
mod tree {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;

    use super::{Path, Raw, Read, io};
    use crate::sys::{DirChange, DirChanges, StopDirChanges};

    /// Room for some 13 000 changed names between two reads: a build writing thousands of files in a watched
    /// checkout overflowed 64 KiB (about 800) at once, and every overflow reads the whole tree again. The most a
    /// network volume (SMB) takes is 64 KiB: a larger buffer is refused there (`ERROR_INVALID_PARAMETER`), when the
    /// watch starts or when its first read completes.
    const SIZES: &[usize] = &[1024 * 1024, 64 * 1024];

    /// A running watch; dropping it stops its thread.
    pub struct Source {
        /// The stop of the watch the thread reads now (it opens another with a smaller buffer when the system refuses
        /// the first); taken by `drop`, after which the thread opens none.
        stop: Arc<Mutex<Option<StopDirChanges>>>,
        thread: Option<JoinHandle<()>>,
    }

    /// Watches `root`. Once this returned, every change under it is named, or reported as `Anything`.
    pub fn start(root: &Path, raw: impl Fn(Raw) + Send + 'static) -> io::Result<Source> {
        let ((changes, stop), bytes) =
            super::opened(SIZES, |bytes| Ok((DirChanges::open(root, bytes)?, bytes)))?;
        let stop = Arc::new(Mutex::new(Some(stop)));
        let current = Arc::clone(&stop);
        let root: PathBuf = root.to_path_buf();
        let thread = std::thread::Builder::new()
            .name("momo-sessions-watch".into())
            .spawn(move || {
                let reopen = |bytes: usize| {
                    let opened = DirChanges::open(&root, bytes);
                    let mut current = current.lock().unwrap();
                    // Stopped meanwhile: the new watch goes unread.
                    current.as_ref()?;
                    Some(opened.map(|(changes, stop)| {
                        *current = Some(stop);
                        changes
                    }))
                };
                let pause = |changes: &mut DirChanges, wait| changes.pause(wait);
                super::watched(changes, bytes, SIZES, read, pause, reopen, raw);
            })?;
        Ok(Source {
            stop,
            thread: Some(thread),
        })
    }

    fn read(changes: &mut DirChanges) -> Read {
        match changes.next() {
            Ok(DirChange::Names(names)) => Read::Names(names),
            Ok(DirChange::Overflow) => Read::Overflow,
            Ok(DirChange::Stopped) => Read::Stopped,
            Err(error) => Read::Failed(error),
        }
    }

    impl Drop for Source {
        fn drop(&mut self) {
            if let Some(stop) = self.stop.lock().unwrap().take() {
                stop.stop();
            }
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod fsevents {
    use notify::{RecursiveMode, Watcher};

    use super::{Path, Raw, io, relative};

    /// A running watch; dropping it ends its stream.
    pub struct Source {
        _watcher: notify::RecommendedWatcher,
    }

    /// Watches `root` with one FSEvents stream. The stream starts delivering a moment after this returned.
    pub fn start(root: &Path, raw: impl Fn(Raw) + Send + 'static) -> io::Result<Source> {
        let given = root.to_path_buf();
        // FSEvents names what changed by its real path (`/private/var/…` for a root given as `/var/…`).
        let real = std::fs::canonicalize(root)?;
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| match event {
                Ok(event) if event.need_rescan() => raw(Raw::Anything),
                Ok(event) => {
                    let names: Vec<String> = event
                        .paths
                        .iter()
                        .filter_map(|path| relative(path, &real, &given))
                        .collect();
                    if !names.is_empty() {
                        raw(Raw::Names(names));
                    }
                }
                Err(error) => raw(Raw::Ended(error.to_string())),
            })
            .map_err(io::Error::other)?;
        watcher
            .watch(root, RecursiveMode::Recursive)
            .map_err(|error| match error.kind {
                notify::ErrorKind::PathNotFound => io::Error::from(io::ErrorKind::NotFound),
                notify::ErrorKind::Io(inner) => inner,
                other => io::Error::other(format!("{other:?}")),
            })?;
        Ok(Source { _watcher: watcher })
    }
}

/// What one read of a watch saw.
#[cfg(any(windows, test))]
enum Read {
    Names(Vec<String>),
    Overflow,
    Stopped,
    Failed(io::Error),
}

/// After a read that named changes, the next one waits this long: the system keeps collecting meanwhile, so a burst
/// is a few reads of many names instead of a read (and a wake of the index) per name. The first change after a quiet
/// time is still named at once, by the read already in flight.
#[cfg(any(windows, test))]
const BURST: Duration = Duration::from_millis(50);
/// After the system dropped changes, or completed a read with nothing in it, the next read waits this long, twice as
/// long after each drop in a row up to `DROPPED_MAX`: every drop has the index read the whole tree again, and a system
/// that completes each read at once with nothing would otherwise keep a core busy.
#[cfg(any(windows, test))]
const DROPPED: Duration = Duration::from_millis(100);
#[cfg(any(windows, test))]
const DROPPED_MAX: Duration = Duration::from_secs(2);

/// Reads `watch` (its buffer `bytes`) until it is stopped or fails, passing on what it names, at the pace of `BURST`
/// and `DROPPED` (`pause`: waits, true when the watch was stopped meanwhile). A read the system refuses for its
/// buffer's size (`ERROR_INVALID_PARAMETER`: a network volume took the large buffer when the watch started and
/// refuses it once a change completes the first read) opens the watch again with the next smaller of `sizes`
/// (`reopen`, `None` once the watch was stopped meanwhile), and says `Anything`: what changed between the two is lost.
/// Any other failure, or that one with no smaller size left, ends the watch: its owner tries again a second later.
#[cfg(any(windows, test))]
fn watched<W>(
    mut watch: W,
    mut bytes: usize,
    sizes: &[usize],
    mut read: impl FnMut(&mut W) -> Read,
    mut pause: impl FnMut(&mut W, Duration) -> bool,
    mut reopen: impl FnMut(usize) -> Option<io::Result<W>>,
    raw: impl Fn(Raw),
) {
    const ERROR_INVALID_PARAMETER: i32 = 87;
    let mut wait = Duration::ZERO;
    loop {
        if !wait.is_zero() && pause(&mut watch, wait) {
            return;
        }
        let error = match read(&mut watch) {
            Read::Names(names) => {
                raw(Raw::Names(names));
                wait = BURST;
                continue;
            }
            Read::Overflow => {
                raw(Raw::Anything);
                wait = if wait < DROPPED {
                    DROPPED
                } else {
                    (wait * 2).min(DROPPED_MAX)
                };
                continue;
            }
            Read::Stopped => return,
            Read::Failed(error) => error,
        };
        let smaller = sizes.iter().copied().find(|size| *size < bytes);
        let Some(smaller) =
            smaller.filter(|_| error.raw_os_error() == Some(ERROR_INVALID_PARAMETER))
        else {
            raw(Raw::Ended(error.to_string()));
            return;
        };
        match reopen(smaller) {
            None => return,
            Some(Ok(reopened)) => {
                (watch, bytes) = (reopened, smaller);
                raw(Raw::Anything);
            }
            Some(Err(error)) => {
                raw(Raw::Ended(error.to_string()));
                return;
            }
        }
    }
}

/// The first of `sizes` `open` takes; the last one's error when it takes none. The system refuses a buffer larger than
/// a volume takes when the watch starts, so a smaller one is tried then.
#[cfg(any(windows, test))]
fn opened<T>(sizes: &[usize], open: impl Fn(usize) -> io::Result<T>) -> io::Result<T> {
    let mut refused = io::Error::other("no buffer size to watch with");
    for &bytes in sizes {
        match open(bytes) {
            Ok(opened) => return Ok(opened),
            Err(error) => refused = error,
        }
    }
    Err(refused)
}

/// `path` relative to the root, which the system may name by its real path or as it was given.
#[cfg(any(target_os = "macos", test))]
fn relative(path: &Path, real: &Path, given: &Path) -> Option<String> {
    let name = path
        .strip_prefix(real)
        .or_else(|_| path.strip_prefix(given))
        .ok()?;
    Some(name.to_string_lossy().into_owned())
}

#[cfg(any(test, not(any(windows, target_os = "macos"))))]
mod scan {
    use std::collections::HashMap;
    use std::fs;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;
    use std::time::{Duration, SystemTime};

    use super::super::rules;
    use super::{Path, Raw, io};

    const EVERY: Duration = Duration::from_millis(300);

    /// Each looked-at entry's modification time and size.
    type Seen = HashMap<String, (Option<SystemTime>, u64)>;

    /// A running scan; dropping it stops its thread.
    pub struct Source {
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    /// Reads the tree now and again every 300 ms, and names what differs. A root that cannot be read ends it.
    pub fn start(root: &Path, raw: impl Fn(Raw) + Send + 'static) -> io::Result<Source> {
        let mut seen = scan(root)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let root = root.to_path_buf();
        let thread = std::thread::Builder::new()
            .name("momo-sessions-scan".into())
            .spawn(move || {
                loop {
                    std::thread::park_timeout(EVERY);
                    if stopped.load(Ordering::Acquire) {
                        break;
                    }
                    let now = match scan(&root) {
                        Ok(now) => now,
                        Err(error) => {
                            raw(Raw::Ended(error.to_string()));
                            break;
                        }
                    };
                    let names = changed(&seen, &now);
                    seen = now;
                    if !names.is_empty() {
                        raw(Raw::Names(names));
                    }
                }
            })?;
        Ok(Source {
            stop,
            thread: Some(thread),
        })
    }

    impl Drop for Source {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(thread) = self.thread.take() {
                thread.thread().unpark();
                let _ = thread.join();
            }
        }
    }

    fn scan(root: &Path) -> io::Result<Seen> {
        let mut seen = Seen::new();
        for entry in fs::read_dir(root)? {
            look(&entry?, "", &mut seen);
        }
        Ok(seen)
    }

    fn look(entry: &fs::DirEntry, parent: &str, seen: &mut Seen) {
        let name = format!("{parent}{}", entry.file_name().to_string_lossy());
        let Ok(meta) = entry.metadata() else {
            return;
        };
        if meta.is_dir() && name.split('/').count() < rules::SESSION_FILE_SEGMENTS {
            let inside = format!("{name}/");
            for child in fs::read_dir(entry.path()).into_iter().flatten().flatten() {
                look(&child, &inside, seen);
            }
        }
        if rules::watched(&name) {
            seen.insert(name, (meta.modified().ok(), meta.len()));
        }
    }

    /// The names that are new, differ or are gone.
    fn changed(before: &Seen, now: &Seen) -> Vec<String> {
        let differs = now
            .iter()
            .filter(|(name, signature)| before.get(*name) != Some(signature))
            .map(|(name, _)| name.clone());
        let gone = before
            .keys()
            .filter(|name| !now.contains_key(*name))
            .cloned();
        differs.chain(gone).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    /// A network volume that took the large buffer when the watch started refuses it once the first read completes:
    /// the watch goes on with the smaller one and says anything may have changed meanwhile. Any other failure, or that
    /// one with the smallest buffer, ends it; a watch stopped while it was opened again ends quietly.
    #[test]
    fn a_read_refused_for_its_buffer_goes_on_with_the_smaller_one() {
        use std::collections::VecDeque;
        const LARGE: usize = 1024 * 1024;
        const SMALL: usize = 64 * 1024;
        let refused = || Read::Failed(io::Error::from_raw_os_error(87));
        let run = |first: Vec<Read>, at: usize, then: Option<Vec<Read>>| {
            let said = std::cell::RefCell::new(Vec::new());
            let reopened = std::cell::RefCell::new(Vec::new());
            let mut then = then.map(VecDeque::from);
            watched(
                VecDeque::from(first),
                at,
                &[LARGE, SMALL],
                |watch: &mut VecDeque<Read>| watch.pop_front().unwrap_or(Read::Stopped),
                |_, _| false,
                |bytes| {
                    reopened.borrow_mut().push(bytes);
                    then.take().map(Ok)
                },
                |raw| {
                    said.borrow_mut().push(match raw {
                        Raw::Names(names) => names.join(","),
                        Raw::Anything => "anything".into(),
                        Raw::Ended(_) => "ended".into(),
                    });
                },
            );
            (said.into_inner(), reopened.into_inner())
        };
        let names = |name: &str| Read::Names(vec![name.into()]);
        assert_eq!(
            run(
                vec![names("a"), Read::Overflow, refused()],
                LARGE,
                Some(vec![names("b")])
            ),
            (
                vec!["a".into(), "anything".into(), "anything".into(), "b".into()],
                vec![SMALL]
            )
        );
        assert_eq!(
            run(vec![refused()], SMALL, Some(Vec::new())),
            (vec!["ended".to_owned()], vec![])
        );
        let gone = Read::Failed(io::Error::from(io::ErrorKind::PermissionDenied));
        assert_eq!(
            run(vec![gone], LARGE, Some(Vec::new())),
            (vec!["ended".to_owned()], vec![])
        );
        assert_eq!(run(vec![refused()], LARGE, None), (vec![], vec![SMALL]));
    }

    /// What a watch said and each wait before a read, over `reads` (then stopped); `stop_at`: the pause with that
    /// index says the watch was stopped meanwhile.
    fn paced(reads: Vec<Read>, stop_at: Option<usize>) -> (Vec<String>, Vec<Duration>, usize) {
        use std::cell::RefCell;
        use std::collections::VecDeque;
        let said = RefCell::new(Vec::new());
        let waits = RefCell::new(Vec::new());
        let mut left = VecDeque::from(reads);
        watched(
            &mut left,
            1024,
            &[1024],
            |watch: &mut &mut VecDeque<Read>| watch.pop_front().unwrap_or(Read::Stopped),
            |_, wait| {
                waits.borrow_mut().push(wait);
                stop_at == Some(waits.borrow().len() - 1)
            },
            |_| None,
            |raw| {
                said.borrow_mut().push(match raw {
                    Raw::Names(names) => names.join(","),
                    Raw::Anything => "anything".into(),
                    Raw::Ended(_) => "ended".into(),
                });
            },
        );
        (said.into_inner(), waits.into_inner(), left.len())
    }

    /// The first change is read at once; while changes keep coming each next read waits `BURST`, so the system hands
    /// over many names at a time. Drops in a row wait twice as long each time up to `DROPPED_MAX`, back to `BURST` once
    /// a read names changes again: a system that keeps completing reads with nothing in them costs a read every two
    /// seconds, not a busy core. Nothing named is held back or lost.
    #[test]
    fn a_burst_is_read_at_a_pace_and_drops_in_a_row_back_off() {
        let names = |name: &str| Read::Names(vec![name.into()]);
        let mut reads = vec![names("a"), names("b")];
        reads.extend((0..7).map(|_| Read::Overflow));
        reads.extend([names("c"), Read::Overflow]);
        let (said, waits, _) = paced(reads, None);
        let ms = Duration::from_millis;
        assert_eq!(
            waits,
            [
                BURST,
                BURST,
                DROPPED,
                ms(200),
                ms(400),
                ms(800),
                ms(1600),
                DROPPED_MAX,
                DROPPED_MAX,
                BURST,
                DROPPED
            ]
        );
        let mut expected = vec!["a", "b"];
        expected.extend(["anything"; 7]);
        expected.extend(["c", "anything"]);
        assert_eq!(said, expected);

        // A system that only ever drops: after the first few, one read per `DROPPED_MAX`.
        let (said, waits, _) = paced((0..50).map(|_| Read::Overflow).collect(), None);
        assert_eq!(said.len(), 50);
        assert!(
            waits[5..].iter().all(|wait| *wait == DROPPED_MAX),
            "{waits:?}"
        );
    }

    /// A watch stopped while it waits reads nothing more.
    #[test]
    fn a_watch_stopped_during_a_pause_reads_no_more() {
        let names = |name: &str| Read::Names(vec![name.into()]);
        let (said, waits, left) = paced(vec![names("a"), names("b"), names("c")], Some(0));
        assert_eq!(said, ["a"]);
        assert_eq!(waits, [BURST]);
        assert_eq!(left, 2);
    }

    /// The system's wait: a pause takes its time while the watch runs and ends at once once it is stopped, before or
    /// meanwhile.
    #[cfg(windows)]
    #[test]
    fn windows_pause_waits_and_ends_at_the_stop() {
        use crate::sys::DirChanges;
        let root = std::env::temp_dir().join(format!("momo-core-pause-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let (changes, stop) = DirChanges::open(&root, 64 * 1024).unwrap();
        assert!(!changes.pause(Duration::from_millis(1)));
        let paused = std::thread::spawn(move || {
            let stopped = changes.pause(Duration::from_secs(600));
            (stopped, changes)
        });
        stop.stop();
        let (stopped, changes) = paused.join().unwrap();
        assert!(stopped);
        assert!(changes.pause(Duration::from_secs(600)));
        drop(changes);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A network volume refuses a watch buffer over 64 KiB: the watch starts with the smaller one there, and with the
    /// large one everywhere else.
    #[test]
    fn a_watch_falls_back_to_the_buffer_a_network_volume_takes() {
        const LARGE: usize = 1024 * 1024;
        const SMALL: usize = 64 * 1024;
        let tried = std::cell::RefCell::new(Vec::new());
        let network = |bytes: usize| {
            tried.borrow_mut().push(bytes);
            if bytes > SMALL {
                Err(io::Error::from_raw_os_error(87))
            } else {
                Ok(bytes)
            }
        };
        assert_eq!(opened(&[LARGE, SMALL], network).unwrap(), SMALL);
        assert_eq!(*tried.borrow(), [LARGE, SMALL]);
        tried.borrow_mut().clear();
        let local = |bytes: usize| {
            tried.borrow_mut().push(bytes);
            Ok::<_, io::Error>(bytes)
        };
        assert_eq!(opened(&[LARGE, SMALL], local).unwrap(), LARGE);
        assert_eq!(*tried.borrow(), [LARGE]);
        let gone = opened(&[LARGE, SMALL], |_| {
            Err::<usize, _>(io::Error::from(io::ErrorKind::NotFound))
        });
        assert_eq!(gone.unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn names_a_path_under_the_real_or_the_given_root() {
        let real = Path::new("/private/var/t/sessions");
        let given = Path::new("/var/t/sessions");
        let name = |path: &str| relative(Path::new(path), real, given);
        assert_eq!(
            name("/private/var/t/sessions/p/a.jsonl").map(PathBuf::from),
            Some(PathBuf::from("p").join("a.jsonl"))
        );
        assert_eq!(
            name("/var/t/sessions/p").map(PathBuf::from),
            Some(PathBuf::from("p"))
        );
        assert_eq!(name("/private/var/t/sessions").as_deref(), Some(""));
        assert_eq!(name("/private/var/t/other/a.jsonl"), None);
    }

    #[test]
    fn the_scan_names_what_appeared_changed_and_went() {
        let root = std::env::temp_dir().join(format!("momo-core-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("p").join("s")).unwrap();
        std::fs::write(root.join("p").join("old.jsonl"), "{}\n").unwrap();
        let (names, seen) = mpsc::channel();
        let source = scan::start(&root, move |raw| {
            let _ = names.send(raw);
        })
        .unwrap();
        let next = || match seen.recv_timeout(Duration::from_secs(20)).unwrap() {
            Raw::Names(mut names) => {
                names.sort();
                names
            }
            Raw::Anything => panic!("a scan drops nothing"),
            Raw::Ended(why) => panic!("ended: {why}"),
        };
        // A new folder with a session written at once, a subagent's session, and files the index never looks at.
        std::fs::create_dir(root.join("q")).unwrap();
        std::fs::write(root.join("q").join("new.jsonl"), "{}\n").unwrap();
        std::fs::write(root.join("p").join("s").join("sub.jsonl"), "{}\n").unwrap();
        std::fs::write(root.join("p").join("s").join("plan.md"), "plan\n").unwrap();
        std::fs::create_dir(root.join("p").join("s").join("deep")).unwrap();
        std::fs::write(
            root.join("p").join("s").join("deep").join("x.jsonl"),
            "{}\n",
        )
        .unwrap();
        let mut named = Vec::new();
        while !["q", "q/new.jsonl", "p/s/sub.jsonl"]
            .iter()
            .all(|name| named.iter().any(|seen| seen == name))
        {
            named.extend(next());
        }
        assert!(
            !named
                .iter()
                .any(|name| name.ends_with("plan.md") || name.contains("deep")),
            "{named:?}"
        );
        std::fs::remove_file(root.join("p").join("old.jsonl")).unwrap();
        let mut named = Vec::new();
        while !named.iter().any(|name| name == "p/old.jsonl") {
            named.extend(next());
        }
        // The root going ends the scan.
        std::fs::remove_dir_all(&root).unwrap();
        loop {
            match seen.recv_timeout(Duration::from_secs(20)).unwrap() {
                Raw::Ended(_) => break,
                Raw::Names(_) => {}
                Raw::Anything => panic!("a scan drops nothing"),
            }
        }
        drop(source);
    }
}
