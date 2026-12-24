//! Small pictures made from large files (a reply's picture at the size it is shown, a video's poster and its frame
//! sheet), kept on disk under `<userData>/media-cache` so the next open, also after a restart, draws at once. A name is
//! the hash of the file's path, size and time and of what was made, so a changed file is made again and nothing is
//! ever stale. All of it can be made again: a write that fails (a full disk) is dropped, and past [`LIMIT`] the entries
//! unused the longest go first.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

use sha2::{Digest, Sha256};

use super::picture::Picture;
use crate::relock::Relock;

/// What the cache may hold on disk.
pub const LIMIT: u64 = 256 * 1024 * 1024;
/// Past [`LIMIT`] it is brought down to this share of it, so not every write lists the folder.
const KEEP: u64 = 4;
/// A larger entry is no thumbnail.
const ENTRY: usize = 8 * 1024 * 1024;

/// Bytes each folder is known to hold; read once from disk, then counted.
static HELD: LazyLock<Mutex<HashMap<PathBuf, u64>>> = LazyLock::new(Mutex::default);

#[derive(Clone, Debug)]
pub struct MediaCache {
    dir: PathBuf,
    limit: u64,
}

/// The file a small picture was made from, as it was measured.
#[derive(Clone, Copy, Debug)]
pub struct Source<'a> {
    pub path: &'a str,
    pub size: u64,
    pub mtime_ms: f64,
}

impl MediaCache {
    pub fn new(user_data: &Path) -> MediaCache {
        MediaCache {
            dir: user_data.join("media-cache"),
            limit: LIMIT,
        }
    }

    fn file(&self, source: Source<'_>, made: &str) -> PathBuf {
        let mut hash = Sha256::new();
        for part in [
            source.path.as_bytes(),
            &source.size.to_le_bytes(),
            &source.mtime_ms.to_bits().to_le_bytes(),
            made.as_bytes(),
        ] {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part);
        }
        let name: String = hash
            .finalize()
            .iter()
            .take(20)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        self.dir.join(name)
    }

    /// What was `made` from `source` before; reading it counts as a use.
    pub fn get(&self, source: Source<'_>, made: &str) -> Option<Vec<u8>> {
        let path = self.file(source, made);
        let bytes = std::fs::read(&path)
            .ok()
            .filter(|bytes| !bytes.is_empty())?;
        if let Ok(file) = std::fs::File::options().write(true).open(&path) {
            let _ = file.set_modified(SystemTime::now());
        }
        Some(bytes)
    }

    /// A picture made before; its size is the one it was kept with.
    pub fn picture(&self, source: Source<'_>, made: &str) -> Option<Picture> {
        let mut bytes = self.get(source, made)?;
        let end = bytes.iter().take(64).position(|byte| *byte == b'\n')?;
        let head = std::str::from_utf8(&bytes[..end]).ok()?;
        let [mime, width, height] = head.split(' ').collect::<Vec<_>>()[..] else {
            return None;
        };
        let mime = ["image/jpeg", "image/webp"]
            .into_iter()
            .find(|known| *known == mime)?;
        let (width, height) = (width.parse().ok()?, height.parse().ok()?);
        bytes.drain(..=end);
        Some(Picture {
            mime,
            bytes,
            width,
            height,
        })
    }

    /// Keeps `picture` with the size to answer for it (its own, or the original's).
    pub fn put_picture(&self, source: Source<'_>, made: &str, picture: &Picture) {
        let mut bytes =
            format!("{} {} {}\n", picture.mime, picture.width, picture.height).into_bytes();
        bytes.extend_from_slice(&picture.bytes);
        self.put(source, made, &bytes);
    }

    pub fn put(&self, source: Source<'_>, made: &str, bytes: &[u8]) {
        if bytes.is_empty() || bytes.len() > ENTRY {
            return;
        }
        let path = self.file(source, made);
        let mut held = HELD.relock();
        let known = held
            .get(&self.dir)
            .copied()
            .unwrap_or_else(|| self.entries().iter().map(|entry| entry.1).sum());
        let before = std::fs::metadata(&path).map_or(0, |meta| meta.len());
        let written =
            crate::disk::tree::write_atomic_if(&path, bytes, 0o600.into(), 0o700, &|| true);
        let mut total = known;
        if matches!(written, Ok(true)) {
            total = known.saturating_sub(before) + bytes.len() as u64;
        }
        if total > self.limit {
            total = self.prune();
        }
        held.insert(self.dir.clone(), total);
    }

    /// Every entry with its bytes and last use.
    fn entries(&self) -> Vec<(PathBuf, u64, SystemTime)> {
        let Ok(list) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        list.flatten()
            .filter_map(|entry| {
                let meta = entry.metadata().ok().filter(|meta| meta.is_file())?;
                Some((entry.path(), meta.len(), meta.modified().ok()?))
            })
            .collect()
    }

    /// Removes the entries unused the longest; the bytes that stay.
    fn prune(&self) -> u64 {
        let mut entries = self.entries();
        entries.sort_by_key(|entry| entry.2);
        let mut total: u64 = entries.iter().map(|entry| entry.1).sum();
        for (path, size, _) in entries {
            if total <= self.limit / KEEP * (KEEP - 1) {
                break;
            }
            if std::fs::remove_file(path).is_ok() {
                total -= size;
            }
        }
        total
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn source(path: &str) -> Source<'_> {
        Source {
            path,
            size: 10,
            mtime_ms: 1.5,
        }
    }

    #[test]
    fn a_changed_file_or_another_copy_is_another_entry() {
        let dir = tempfile::tempdir().unwrap();
        let cache = MediaCache::new(dir.path());
        assert_eq!(cache.get(source("/a.png"), "shown"), None);
        cache.put(source("/a.png"), "shown", b"small");
        assert_eq!(cache.get(source("/a.png"), "shown").unwrap(), b"small");
        assert_eq!(cache.get(source("/a.png"), "poster"), None);
        let changed = Source {
            size: 11,
            ..source("/a.png")
        };
        assert_eq!(cache.get(changed, "shown"), None);
    }

    #[test]
    fn a_picture_comes_back_with_the_size_it_was_kept_with() {
        let dir = tempfile::tempdir().unwrap();
        let cache = MediaCache::new(dir.path());
        let picture = Picture {
            mime: "image/webp",
            bytes: b"\n binary \n".to_vec(),
            width: 3840,
            height: 2160,
        };
        cache.put_picture(source("/a.png"), "shown", &picture);
        assert_eq!(cache.picture(source("/a.png"), "shown"), Some(picture));
        cache.put(source("/a.png"), "shown", b"text/html 1 2\n<b>");
        assert_eq!(cache.picture(source("/a.png"), "shown"), None);
    }

    #[test]
    fn past_the_limit_the_entries_unused_the_longest_go() {
        let dir = tempfile::tempdir().unwrap();
        let cache = MediaCache {
            limit: 1000,
            ..MediaCache::new(dir.path())
        };
        let hour = Duration::from_secs(3600);
        for (index, name) in ["/a", "/b", "/c"].into_iter().enumerate() {
            cache.put(source(name), "shown", &[1; 300]);
            let file = std::fs::File::options()
                .write(true)
                .open(cache.file(source(name), "shown"))
                .unwrap();
            file.set_modified(SystemTime::now() - hour * (3 - index as u32))
                .unwrap();
        }
        // A read is a use: the oldest entry stays.
        assert!(cache.get(source("/a"), "shown").is_some());
        cache.put(source("/d"), "shown", &[1; 300]);
        let left: Vec<bool> = ["/a", "/b", "/c", "/d"]
            .into_iter()
            .map(|name| cache.file(source(name), "shown").exists())
            .collect();
        assert_eq!(left, [true, false, false, true]);
        assert!(cache.entries().iter().map(|entry| entry.1).sum::<u64>() <= 1000);
    }

    #[test]
    fn a_folder_that_cannot_be_written_only_keeps_nothing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("media-cache"), b"a file").unwrap();
        let cache = MediaCache::new(dir.path());
        cache.put(source("/a.png"), "shown", b"small");
        assert_eq!(cache.get(source("/a.png"), "shown"), None);
    }
}
