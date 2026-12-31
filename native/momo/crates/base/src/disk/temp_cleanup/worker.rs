//! Slot layout issued by agent/src/agent/worker_scratch.rs. Never accept
//! MOMO_SCRATCH_DIR or any other client-provided path as proof.
use crate::disk::saved::entry::{Entry, Kind};
use crate::fs::disk::{directory_identity, linked};
use std::{fs, io, path::Path};

pub const ROOT: &str = "momo-worker-scratch";
pub const RANDOM: usize = 20;
// Old "closed" receipts were also issued for idle, unfinished workers.
// Never promote them: their contents identify directories, not a session.
pub const CLOSED: &str = "closed-finished";
pub const KEEP: &str = "KEEP.txt";

/// A marker is a veto, never evidence that the rest of the slot is ours.
/// A dangling link or an unreadable entry must not look like absence.
pub fn keep(slot: &Path) -> bool {
    let Ok(dir) = crate::disk::saved::entry::directory(slot) else {
        kept(slot, "slot-unreadable");
        return true;
    };
    keep_in(slot, &dir)
}

fn keep_in(slot: &Path, dir: &fs::File) -> bool {
    for name in [KEEP, "work/KEEP.txt"] {
        match dir
            .try_clone()
            .and_then(|root| Entry::in_dir(root, Path::new(name), false))
            .and_then(|entry| entry.kind())
        {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => kept(slot, "marker-unreadable"),
            Ok(_) => kept(slot, KEEP),
        }
        return true;
    }
    false
}

/// Bind the host's receipt to both directories. A replacement at the same
/// path, or a filesystem without birth times, proves no ownership.
pub fn identity(slot: &Path) -> io::Result<String> {
    let id = directory_identity(slot)?;
    let work = directory_identity(&slot.join("work"))?;
    if id.ends_with(":?") || work.ends_with(":?") {
        return Err(io::Error::other("Unknown scratch identity"));
    }
    Ok(crate::sha256_hex(format!("{id}/{work}").as_bytes()))
}

pub fn receipt(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !linked(&m) && m.len() == 64)
}

fn changed() -> io::Error {
    io::Error::other("Worker scratch directory changed")
}

// Never recursively remove the slot by path. Entry walks relative to the
// checked handles on Unix and denies renames while held on Windows.
pub fn remove_closed(slot: &Path, expected: &str) -> io::Result<bool> {
    use std::io::Read;
    let root = slot
        .parent()
        .filter(|p| private_root(p))
        .ok_or_else(changed)?;
    if owner(slot).is_none() {
        return Err(changed());
    }
    let entry = Entry::at(
        root,
        Path::new(slot.file_name().ok_or_else(changed)?),
        false,
    )?;
    let held = entry.open_directory()?;
    let work = Entry::in_dir(held.try_clone()?, Path::new("work"), false)?;
    let dir = work.open_directory()?;
    let closed = Entry::in_dir(held.try_clone()?, Path::new(CLOSED), false)?;
    let mut marker = closed.file_to_remove()?;
    let mut saved = [0; 64];
    marker.read_exact(&mut saved)?;
    if marker.metadata()?.len() != 64
        || saved != expected.as_bytes()
        || identity(slot)? != expected
        || !entry.still_names(&held)?
        || !work.still_names(&dir)?
        || !closed.still_names(&marker)?
    {
        return Err(changed());
    }
    if keep_in(slot, &held) {
        return Ok(false);
    }
    empty(&dir)?;
    remove_empty(work, dir)?;
    if !closed.still_names(&marker)? {
        return Err(changed());
    }
    closed.remove_held(marker)?;
    drop(closed);
    remove_empty(entry, held)?;
    Ok(true)
}

fn remove_empty(entry: Entry<'_>, dir: fs::File) -> io::Result<()> {
    if !entry.still_names(&dir)? {
        return Err(changed());
    }
    drop(dir);
    entry.remove_empty_directory()
}

fn empty(dir: &fs::File) -> io::Result<()> {
    for name in super::plan::children(dir).ok_or_else(changed)? {
        let child = Entry::in_dir(dir.try_clone()?, &name, false)?;
        if child.kind()? == Kind::Directory {
            let held = child.open_directory()?;
            empty(&held)?;
            remove_empty(child, held)?;
        } else {
            child.remove()?;
        }
    }
    Ok(())
}

/// The desktop captures core stderr. Only log an issued basename, never
/// the user's temp path, account or conversation identity.
pub fn removed(slot: &Path, reason: &str) {
    log(slot, "removed", reason);
}

pub fn kept(slot: &Path, reason: &str) {
    log(slot, "kept", reason);
}

fn log(slot: &Path, action: &str, reason: &str) {
    use std::io::Write;
    if owner(slot).is_some()
        && let Some(name) = slot.file_name().and_then(|n| n.to_str())
    {
        let _ = writeln!(
            io::stderr(),
            "[worker-scratch] {action} {name} reason={reason}"
        );
    }
}

pub fn private_root(path: &Path) -> bool {
    let valid_root = path.file_name().is_some_and(|name| name == ROOT)
        && fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !crate::fs::disk::linked(&m))
        && fs::canonicalize(path).is_ok_and(|real| real == path);
    #[cfg(windows)]
    {
        valid_root
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if !valid_root {
            return false;
        }
        #[cfg(target_os = "macos")]
        let uid = crate::sys::own_uid();
        #[cfg(not(target_os = "macos"))]
        let Ok(uid) = fs::metadata("/proc/self").map(|m| m.uid()) else {
            return false;
        };
        fs::symlink_metadata(path).is_ok_and(|m| m.uid() == uid && m.mode() & 0o077 == 0)
    }
}

pub fn owner(slot: &Path) -> Option<u32> {
    let (id, nonce) = slot.file_name()?.to_str()?.split_once('-')?;
    if nonce.len() != RANDOM || !nonce.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    pid(id)
}

pub(super) fn pid(id: &str) -> Option<u32> {
    let pid = id.parse::<u32>().ok()?;
    (pid != 0 && id == pid.to_string()).then_some(pid)
}

/// Only the desktop can supply positive local deletion evidence. Recheck it
/// while holding the same exclusive receipt a resuming lane would need.
pub type Deletions =
    std::collections::HashMap<String, std::sync::Arc<dyn Fn() -> bool + Send + Sync>>;

pub(super) enum Release {
    Closed,
    Deleted {
        marker: String,
        expected: String,
        confirm: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
    },
}

impl Release {
    pub fn marker(&self) -> &str {
        match self {
            Self::Closed => CLOSED,
            Self::Deleted { marker, .. } => marker,
        }
    }

    pub fn current(&self, slot: &Path) -> bool {
        match self {
            Self::Closed => closed(slot),
            Self::Deleted {
                confirm, expected, ..
            } => confirm() && identity(slot).is_ok_and(|id| id == *expected),
        }
    }
}

fn closed(slot: &Path) -> bool {
    let path = slot.join(CLOSED);
    receipt(&path) && identity(slot).is_ok_and(|id| fs::read_to_string(path).is_ok_and(|s| s == id))
}

pub(super) fn abandoned(slot: &Path, deleted: &Deletions) -> Option<Release> {
    if !inactive(slot) {
        return None;
    }
    if closed(slot) {
        return Some(Release::Closed);
    }
    if deleted.is_empty() {
        return None;
    }
    let mut found = None;
    for child in fs::read_dir(slot).ok()? {
        let child = child.ok()?;
        if child.file_name() == "work" {
            continue;
        }
        let marker = child.file_name().into_string().ok()?;
        let confirm = deleted.get(&marker)?;
        let expected = identity(slot).ok()?;
        if found.is_some()
            || !marker
                .strip_prefix("session-")
                .is_some_and(|hash| super::super::temp_sweep::hex(hash, 64))
            || !receipt(&child.path())
            || fs::read_to_string(child.path()).ok()? != expected
            || !confirm()
        {
            return None;
        }
        found = Some(Release::Deleted {
            marker,
            expected,
            confirm: confirm.clone(),
        });
    }
    found
}

pub(super) fn inactive(slot: &Path) -> bool {
    let Some(pid) = owner(slot) else { return false };
    if pid == std::process::id()
        || !fs::symlink_metadata(slot).is_ok_and(|m| m.is_dir() && !linked(&m))
        || keep(slot)
    {
        return false;
    }
    #[cfg(unix)]
    {
        if !matches!(crate::sys::group_empty(pid), Ok(true)) {
            return false;
        }
        if !crate::sys::alive(pid) {
            return true;
        }
        // A reused PID is common after an app restart. A missing timestamp
        // or ambiguous ordering still keeps the slot. Never use its mtime,
        // which copying old build output can backdate.
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::fs::MetadataExt;
            let Ok(meta) = slot.symlink_metadata() else {
                return false;
            };
            meta.is_dir()
                && meta.uid() == crate::sys::own_uid()
                && reused(
                    meta.created().ok(),
                    meta.ctime(),
                    crate::sys::started_ms(pid),
                )
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }
    #[cfg(windows)]
    {
        matches!(crate::sys::process_started_ms(pid), Ok(None))
    }
}

#[cfg(target_os = "macos")]
fn reused(birth: Option<std::time::SystemTime>, changed: i64, started: Option<u64>) -> bool {
    let Some(birth) = birth.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()) else {
        return false;
    };
    let Ok(changed) = u64::try_from(changed) else {
        return false;
    };
    started.is_some_and(|start| start / 1_000 > birth.as_secs().max(changed))
}

#[cfg(target_os = "macos")]
#[test]
fn pid_reuse_requires_both_timestamps_before_the_new_process() {
    use std::time::{Duration, UNIX_EPOCH};
    let birth = Some(UNIX_EPOCH + Duration::from_secs(10));
    assert!(!reused(None, 10, Some(20_000)));
    assert!(!reused(birth, 10, None));
    assert!(!reused(birth, 10, Some(9_999)));
    assert!(!reused(birth, 10, Some(10_999)));
    assert!(!reused(birth, 20, Some(15_000)));
    assert!(reused(birth, 11, Some(12_000)));
}
