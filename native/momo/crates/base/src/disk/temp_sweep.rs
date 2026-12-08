//! A session dump's private folder Momo left in the system's temp folder and no longer uses (after Orca's temp sweeps,
//! `src/main/ipc/runtime-transfers/runtime-upload-temp-sweep.ts` at d75eb51c, MIT; adapted). Only what is provably
//! such a folder goes, and only once nothing in it changed for a day:
//!
//! - its name is `momo-archive-<32 hex>` (`archive.rs` makes it), it is a real folder, not a link;
//! - it holds exactly its receipt (`receipt-<32 hex>`) and at most its own dump (`momo-dump-<id>.zip`, the folder's
//!   id), each a plain file: anything else (a person's file, a subfolder, a link) keeps it;
//! - neither the folder nor anything in it was written for `ARCHIVE_AGE`, so a dump still being written or read is
//!   left alone.
//!
//! It is removed file by file, by those exact names, and the folder last with a plain `remove_dir`, which fails when
//! anything new appeared meanwhile: no recursive walk. Nothing is kept of what goes. (A setup command's log,
//! `momo-isolated-<uuid>.log`, is not swept: whether its command still runs cannot be told.)

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use serde::Serialize;

use crate::server::{Registry, Reply};

const ARCHIVE_AGE: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Serialize, Debug, Default, PartialEq)]
pub struct Swept {
    pub removed: usize,
    pub bytes: u64,
}

fn hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_link(meta: &fs::Metadata) -> bool {
    // A symlink everywhere; on Windows also any reparse point (a junction).
    #[cfg(windows)]
    let reparse = {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let reparse = false;
    meta.file_type().is_symlink() || reparse
}

/// The files of a dump folder by its exact layout, with their bytes and newest write; none when it is anything else.
fn proven(folder: &Path, id: &str) -> Option<(Vec<std::path::PathBuf>, u64, SystemTime)> {
    let meta = fs::symlink_metadata(folder).ok()?;
    if !meta.is_dir() || is_link(&meta) {
        return None;
    }
    let mut newest = meta.modified().ok()?;
    let (mut files, mut bytes, mut receipt) = (Vec::new(), 0, false);
    let dump = format!("momo-dump-{id}.zip");
    for entry in fs::read_dir(folder).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name().into_string().ok()?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() || is_link(&meta) {
            return None;
        }
        if let Some(code) = name.strip_prefix("receipt-")
            && hex(code, 32)
            && !receipt
        {
            receipt = true;
        } else if name != dump {
            return None;
        }
        newest = newest.max(meta.modified().ok()?);
        bytes += meta.len();
        files.push(path);
    }
    receipt.then_some((files, bytes, newest))
}

/// Sweeps `temp` (the system's temp folder) as of `now`.
pub fn sweep(temp: &Path, now: SystemTime) -> Swept {
    let mut swept = Swept::default();
    let Ok(entries) = fs::read_dir(temp) else {
        return swept;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(id) = name.strip_prefix("momo-archive-").filter(|id| hex(id, 32)) else {
            continue;
        };
        let folder = entry.path();
        let Some((files, bytes, newest)) = proven(&folder, id) else {
            continue;
        };
        if now.duration_since(newest).unwrap_or_default() < ARCHIVE_AGE {
            continue;
        }
        if files.iter().all(|file| fs::remove_file(file).is_ok()) && fs::remove_dir(&folder).is_ok()
        {
            swept.removed += 1;
            swept.bytes += bytes;
        }
    }
    swept
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("disk.sweepTemp", |call| {
        Box::pin(async move {
            let _ = call;
            let swept =
                crate::git::read::blocking(move || sweep(&std::env::temp_dir(), SystemTime::now()))
                    .await?;
            Reply::json(&swept)
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let root =
            std::env::temp_dir().join(format!("momo-tempsweep-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn dump(root: &Path, id: &str) -> std::path::PathBuf {
        let folder = root.join(format!("momo-archive-{id}"));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(format!("receipt-{}", "c".repeat(32))), b"").unwrap();
        fs::write(folder.join(format!("momo-dump-{id}.zip")), b"zip bytes").unwrap();
        folder
    }

    /// Review rows 33 and 34: only a folder that is provably a dump, untouched for a day, goes, file by file.
    #[test]
    fn removes_only_a_provable_dump_folder_untouched_for_a_day() {
        let root = temp("sweep");
        let old = dump(&root, &"a".repeat(32));
        let now = SystemTime::now();
        // A dump folder holding a person's file, and one without a receipt: not provably Momo's own.
        let other = dump(&root, &"b".repeat(32));
        fs::write(other.join("mine.txt"), b"keep me").unwrap();
        let bare = root.join(format!("momo-archive-{}", "d".repeat(32)));
        fs::create_dir_all(&bare).unwrap();
        fs::write(bare.join("notes.txt"), b"x").unwrap();
        // Within the day: everything stays, including the provable dump.
        assert_eq!(
            sweep(&root, now + Duration::from_secs(60 * 60)),
            Swept::default()
        );
        let day = sweep(&root, now + Duration::from_secs(25 * 60 * 60));
        assert_eq!(day.removed, 1);
        assert_eq!(day.bytes, 9);
        assert!(!old.exists());
        assert!(other.join("mine.txt").exists() && bare.join("notes.txt").exists());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_dump_written_lately_stays_whatever_its_folder_s_age() {
        let root = temp("recent");
        let folder = dump(&root, &"e".repeat(32));
        let later = SystemTime::now() + Duration::from_secs(25 * 60 * 60);
        // The dump inside was written again: its own time is what counts.
        let zip = folder.join(format!("momo-dump-{}.zip", "e".repeat(32)));
        let file = fs::OpenOptions::new().write(true).open(&zip).unwrap();
        file.set_modified(later - Duration::from_secs(60)).unwrap();
        assert_eq!(sweep(&root, later), Swept::default());
        assert!(zip.exists());
        fs::remove_dir_all(&root).ok();
    }
}
