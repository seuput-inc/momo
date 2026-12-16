//! Files the memory service reads over and over though they rarely change: the extension root's `.mcp.json`, the
//! terminal omp's extension and `mcp.json` (every poll, every Settings refresh, every omp the app spawns) and the root
//! token (every request). Each read here goes to the disk only when the file changed, told by one `fs::metadata`: the
//! stamp pattern of the prefs store (`momo-agent` `prefs/mod.rs`, `stamp` and `Prefs::current`), held process-wide
//! per path so every `Client` and every pass share it.
//!
//! What is kept answers exactly what a read of the disk answers now:
//! - A stamp is the length, the change time and, where the system has them, what the length and time cannot tell
//!   apart (Unix: the device, inode and status-change time, which nobody can set back; Windows: the creation time),
//!   all taken from one `fs::metadata` before the bytes are read. A write after that metadata moves the stamp, so at
//!   worst the next read goes to the disk once more; it never keeps older bytes under a newer stamp.
//! - A file whose change time lies less than `SETTLE` before the moment its stamp was taken is never kept. Change
//!   times have a resolution (FAT and exFAT: two seconds; HFS+: one; a Linux kernel's coarse clock: a few
//!   milliseconds): a rewrite of the same length within the same tick leaves the stamp as it was. Once the time is
//!   `SETTLE` in the past, any later write lands in a later tick and moves it (git's "racily clean" rule).
//! - A path that is no regular file, or whose metadata fails, is read every time and forgets what was kept: a missing
//!   file costs one failed `stat` either way, and nothing about it is remembered.
//! - Only a read that succeeded is kept. One that failed though the metadata was there (a sharing violation on
//!   Windows, `EMFILE`, `EIO`, the file gone in between) answers as a failure and is never kept, so it cannot hold a
//!   missing token or an unwired terminal until the app restarts.
//! - What one value of `T` holds is what the caller derived from the bytes, never more (`terminal.rs` keeps the
//!   `ai-memory` entry, not the person's whole `mcp.json` with other servers' keys).
//!
//! Not told apart: a rewrite at the same length that also sets the change time back to exactly the old one (`cp -p` of
//! another file of that size and time) on Windows, or on Unix within the same status-change tick. The service's own
//! writers (`remove_wiring`, `generate_root`) forget the paths they write (`Stamped::forget`); ai-memory's own writes
//! (`init`, `setup`, the generators) move the stamp.

use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use momo_base::relock::Relock;

/// How far a file's change time must lie in the past before a stamp of it is trusted: the coarsest change-time
/// resolution of the file systems Momo runs on (FAT, exFAT).
const SETTLE: Duration = Duration::from_secs(2);
/// The most paths one cache keeps; the oldest kept goes first. The service reads a handful of files.
const CAPACITY: usize = 16;

/// What tells a file's bytes apart without reading them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    node: (u64, u64, i64, i64),
    #[cfg(windows)]
    created: u64,
}

impl Stamp {
    /// A regular file's stamp; none for anything else or a time the system does not keep.
    fn of(meta: &Metadata) -> Option<Stamp> {
        if !meta.is_file() {
            return None;
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        #[cfg(windows)]
        use std::os::windows::fs::MetadataExt;
        Some(Stamp {
            len: meta.len(),
            modified: meta.modified().ok()?,
            #[cfg(unix)]
            node: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
            #[cfg(windows)]
            created: meta.creation_time(),
        })
    }

    /// The bytes read after this stamp are still the file's as long as the stamp stays the same: its change time lies
    /// `SETTLE` or more before `now` (taken before the stamp). A time after `now` (another clock) never settles.
    fn settled(&self, now: SystemTime) -> bool {
        now.duration_since(self.modified)
            .is_ok_and(|age| age >= SETTLE)
    }
}

/// One cache of what was derived from some files' bytes, by path.
pub struct Stamped<T> {
    kept: Mutex<Vec<(PathBuf, Stamp, T)>>,
}

impl<T: Clone> Stamped<T> {
    pub const fn new() -> Stamped<T> {
        Stamped {
            kept: Mutex::new(Vec::new()),
        }
    }

    /// `read(file)`, or what it answered before while the file has not changed since. Only what the bytes said is
    /// kept: a read that failed though the file's metadata was there (a sharing violation on Windows, `EMFILE`, `EIO`,
    /// the file gone in between) is answered as it is and never kept, so the next read goes to the disk again.
    pub fn read(
        &self,
        file: &Path,
        read: impl FnOnce(&Path) -> std::io::Result<T>,
    ) -> std::io::Result<T> {
        let now = SystemTime::now();
        let Some(stamp) = std::fs::metadata(file).ok().as_ref().and_then(Stamp::of) else {
            self.forget(file);
            return read(file);
        };
        if let Some((_, _, value)) = self
            .kept
            .relock()
            .iter()
            .find(|(path, kept, _)| path == file && *kept == stamp)
        {
            return Ok(value.clone());
        }
        let value = read(file);
        match &value {
            Ok(value) if stamp.settled(now) => self.keep(file, stamp, value.clone()),
            _ => self.forget(file),
        }
        value
    }

    fn keep(&self, file: &Path, stamp: Stamp, value: T) {
        let mut kept = self.kept.relock();
        kept.retain(|(path, _, _)| path != file);
        if kept.len() >= CAPACITY {
            kept.remove(0);
        }
        kept.push((file.to_owned(), stamp, value));
    }

    /// Drop what was kept for `file`: this module just wrote or removed it.
    pub fn forget(&self, file: &Path) {
        self.kept.relock().retain(|(path, _, _)| path != file);
    }
}

/// A file's bytes from the disk. Every read of a cached file goes through here, so a test can count them.
pub fn read(file: &Path) -> std::io::Result<Vec<u8>> {
    #[cfg(test)]
    counted::add(file);
    std::fs::read(file)
}

/// The first `len` bytes of a file (fewer when it is shorter), counted as `read` is.
pub fn read_prefix(file: &Path, len: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    #[cfg(test)]
    counted::add(file);
    let mut bytes = Vec::with_capacity(len);
    std::fs::File::open(file)?
        .take(len as u64)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod counted {
    use momo_base::relock::Relock;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    static READS: Mutex<Vec<(PathBuf, usize)>> = Mutex::new(Vec::new());

    pub fn add(file: &Path) {
        let mut reads = READS.relock();
        match reads.iter_mut().find(|(path, _)| path == file) {
            Some((_, count)) => *count += 1,
            None => reads.push((file.to_owned(), 1)),
        }
    }

    pub fn of(file: &Path) -> usize {
        READS
            .relock()
            .iter()
            .find(|(path, _)| path == file)
            .map_or(0, |(_, count)| *count)
    }
}

/// How often `file`'s bytes were read from the disk in this test process.
#[cfg(test)]
pub fn reads(file: &Path) -> usize {
    counted::of(file)
}

/// Puts `file`'s last change long in the past (`at` seconds after a fixed day), as a file written days ago.
#[cfg(test)]
pub fn long_ago(file: &Path, at: u64) {
    let when = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000 + at);
    std::fs::File::options()
        .write(true)
        .open(file)
        .unwrap()
        .set_modified(when)
        .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn stamp_of(file: &Path) -> Stamp {
        Stamp::of(&std::fs::metadata(file).unwrap()).unwrap()
    }

    #[test]
    fn trusts_a_stamp_only_once_its_change_time_is_safely_past() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f");
        std::fs::write(&file, "x").unwrap();
        let stamp = stamp_of(&file);
        let at = |offset: Duration| stamp.modified + offset;
        assert!(!stamp.settled(stamp.modified));
        assert!(!stamp.settled(at(Duration::from_millis(1_999))));
        assert!(stamp.settled(at(SETTLE)));
        assert!(stamp.settled(at(Duration::from_secs(3_600))));
        // A change time after the clock's now (another computer's clock, a time set ahead) never settles.
        assert!(!stamp.settled(stamp.modified - Duration::from_secs(60)));
    }

    #[test]
    fn keeps_at_most_its_capacity_dropping_the_oldest() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Stamped::<usize>::new();
        let read = Cell::new(0);
        let files: Vec<PathBuf> = (0..=CAPACITY)
            .map(|n| dir.path().join(n.to_string()))
            .collect();
        for (n, file) in files.iter().enumerate() {
            std::fs::write(file, n.to_string()).unwrap();
            long_ago(file, 0);
        }
        let read_all = |files: &[PathBuf]| {
            for file in files {
                let n: usize = std::fs::read_to_string(file).unwrap().parse().unwrap();
                let answered = cache.read(file, |_| {
                    read.set(read.get() + 1);
                    Ok(n)
                });
                assert_eq!(answered.unwrap(), n);
            }
        };
        read_all(&files);
        assert_eq!(read.get(), CAPACITY + 1);
        assert_eq!(cache.kept.relock().len(), CAPACITY);
        // The newest are kept; the first went to make room.
        read_all(&files[1..]);
        assert_eq!(read.get(), CAPACITY + 1);
        read_all(&files[..1]);
        assert_eq!(read.get(), CAPACITY + 2);
    }

    #[test]
    fn reads_a_folder_or_a_missing_file_every_time_and_forgets_a_written_one() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Stamped::<bool>::new();
        let read = Cell::new(0);
        let count = |_: &Path| {
            read.set(read.get() + 1);
            Ok(true)
        };
        for _ in 0..2 {
            let _ = cache.read(dir.path(), count);
            let _ = cache.read(&dir.path().join("missing"), count);
        }
        assert_eq!(read.get(), 4);
        assert!(cache.kept.relock().is_empty());

        let file = dir.path().join("f");
        std::fs::write(&file, "x").unwrap();
        long_ago(&file, 0);
        let _ = cache.read(&file, count);
        let _ = cache.read(&file, count);
        assert_eq!(read.get(), 5);
        cache.forget(&file);
        let _ = cache.read(&file, count);
        assert_eq!(read.get(), 6);
    }

    /// A read that fails though the file's metadata was there (a sharing violation, `EMFILE`, `EIO`) is answered as a
    /// failure once and never kept: the next read of the unchanged file goes to the disk and recovers at once.
    #[test]
    fn never_keeps_a_read_that_failed_and_recovers_at_the_next() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Stamped::<String>::new();
        let file = dir.path().join("token");
        std::fs::write(&file, "secret").unwrap();
        long_ago(&file, 0);
        let reads = Cell::new(0);
        let failing = |_: &Path| -> std::io::Result<String> {
            reads.set(reads.get() + 1);
            Err(std::io::Error::other("sharing violation"))
        };
        let disk = |file: &Path| -> std::io::Result<String> {
            reads.set(reads.get() + 1);
            std::fs::read_to_string(file)
        };
        assert!(cache.read(&file, failing).is_err());
        assert!(cache.kept.relock().is_empty(), "a failure is never kept");
        assert_eq!(cache.read(&file, disk).unwrap(), "secret");
        assert_eq!(
            cache.read(&file, failing).unwrap(),
            "secret",
            "the good read is kept"
        );
        assert_eq!(reads.get(), 2);
    }
}
