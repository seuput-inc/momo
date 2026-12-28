//! A session dump's private folder Momo left in the system's temp folder and no longer uses (after Orca's temp sweeps,
//! `src/main/ipc/runtime-transfers/runtime-upload-temp-sweep.ts` at d75eb51c, MIT; adapted). Only what is provably
//! such a folder goes, and only once nothing in it changed for a day:
//!
//! - its name is `momo-archive-<32 hex>` (`archive.rs` makes it), it is a real folder, not a link;
//! - it holds exactly its receipt (`receipt-<32 hex>`) and at most its own dump (`momo-dump-<id>.zip`, the folder's
//!   id), each a plain file: anything else (a person's file, a subfolder, a link) keeps it;
//! - neither the folder nor anything in it was written for `STALE_AGE`, so a dump still being written or read is
//!   left alone.
//!
//! It is removed file by file, by those exact names, and the folder last with a plain `remove_dir`, which fails when
//! anything new appeared meanwhile: no recursive walk. Nothing is kept of what goes. (A setup command's log,
//! `momo-isolated-<uuid>.log`, is not swept: whether its command still runs cannot be told.)

use crate::fs::disk::linked;
use crate::handle;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::server::{Registry, Reply};

const STALE_AGE: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Serialize, Debug, Default, PartialEq)]
pub struct Swept {
    pub removed: usize,
    pub bytes: u64,
}

pub(super) fn hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The files of a dump folder by its exact layout, with their bytes and newest write; none when it is anything else.
fn proven(folder: &Path, id: &str) -> Option<(Vec<std::path::PathBuf>, u64, SystemTime)> {
    let meta = fs::symlink_metadata(folder).ok()?;
    if !meta.is_dir() || linked(&meta) {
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
        if !meta.is_file() || linked(&meta) {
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
    let report = sweep_report(temp, now);
    Swept {
        removed: report.count,
        bytes: report.bytes,
    }
}

pub(super) fn sweep_report(temp: &Path, now: SystemTime) -> super::Sweep {
    let mut swept = super::Sweep::default();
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
        if now.duration_since(newest).unwrap_or_default() < STALE_AGE {
            continue;
        }
        match files
            .iter()
            .try_for_each(fs::remove_file)
            .and_then(|()| fs::remove_dir(&folder))
        {
            Ok(()) => swept.add(bytes, 1),
            Err(error) => {
                swept.fail_at("app-temp", &folder, None, &crate::server::Fault::io(error))
            }
        }
    }
    swept
}

/// The sibling name used by both Rust and earlier Node writers: `<file>.<pid>-<counter>.tmp`.
fn atomic_temp_name(name: &str) -> bool {
    let Some((_, suffix)) = name
        .strip_suffix(".tmp")
        .and_then(|base| base.rsplit_once('.'))
    else {
        return false;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    suffix
        .split_once('-')
        .is_some_and(|(pid, counter)| digits(pid) && digits(counter))
}

fn sweep_files(dir: &Path, now: SystemTime) -> usize {
    if !fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir() && !linked(&meta)) {
        return 0;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| {
            if !entry.file_name().to_str().is_some_and(atomic_temp_name) {
                return false;
            }
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                return false;
            };
            meta.is_file()
                && !linked(&meta)
                && meta
                    .modified()
                    .is_ok_and(|mtime| now.duration_since(mtime).unwrap_or_default() >= STALE_AGE)
                && super::tree::unlink(&path, &meta).is_ok()
        })
        .count()
}

#[derive(Deserialize)]
struct SweepFiles {
    dir: PathBuf,
    now: u64,
}

pub(super) fn register(registry: &mut Registry) {
    handle!(registry, "disk.sweepStaleTemps", |call| async move {
        let SweepFiles { dir, now } = call.params()?;
        let removed = crate::git::read::blocking(move || {
            SystemTime::UNIX_EPOCH
                .checked_add(Duration::from_millis(now))
                .map_or(0, |now| sweep_files(&dir, now))
        })
        .await?;
        Reply::json(&removed)
    });
    handle!(registry, "disk.sweepTemp", |call| async move {
        let _ = call;
        let swept =
            crate::git::read::blocking(move || sweep(&std::env::temp_dir(), SystemTime::now()))
                .await?;
        Reply::json(&swept)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_staging_skips_linked_folders_and_files() {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let old = root.path().join("state.json.23-1.tmp");
        let keep = other.path().join("state.json.23-2.tmp");
        fs::write(&old, b"stale").unwrap();
        fs::write(&keep, b"outside").unwrap();
        let link = root.path().join("linked");
        #[cfg(windows)]
        crate::sys::junction(other.path(), &link).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(other.path(), &link).unwrap();
        let file = root.path().join("state.json.23-3.tmp");
        let made = crate::fs::disk::test_symlink(&keep, &file);
        let now = SystemTime::now() + STALE_AGE + Duration::from_secs(120);
        assert_eq!(sweep_files(&link, now), 0);
        assert_eq!(sweep_files(root.path(), now), 1);
        assert!(!old.exists() && keep.exists());
        assert!(!made || file.is_symlink());
    }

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
