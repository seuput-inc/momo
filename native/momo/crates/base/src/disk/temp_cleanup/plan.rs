//! Inspect the entire tree before unlinking anything. Re-open only the inspected
//! entries, relative to held directories. A late arrival prevents rmdir.
use super::super::saved::entry::{Entry, Kind, RootId, identity};
use crate::relock::Relock;
use std::{
    collections::BTreeMap,
    fs::File,
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};

// Unlinking a child updates its directory's mtime. Remember only that
// exact change for the next sweep. Never backdate a directory on disk.
// A restart, replacement or subsequent write falls back to the normal TTL.
struct Retry {
    modified: SystemTime,
    // A concurrent arrival or same-name replacement could have updated
    // the mtime between unlink and stat. Require the exact planned remainder.
    remaining: BTreeMap<PathBuf, RootId>,
}

static RETRIES: Mutex<BTreeMap<(RootId, RootId), Retry>> = Mutex::new(BTreeMap::new());

pub(super) fn expire_retries() {
    let now = SystemTime::now();
    RETRIES.relock().retain(|_, retry| {
        now.duration_since(retry.modified)
            .is_ok_and(|age| age < super::TTL)
    });
}

pub(super) fn old_directory(
    parent: RootId,
    id: RootId,
    modified: SystemTime,
    cutoff: SystemTime,
) -> bool {
    modified <= cutoff
        || RETRIES
            .relock()
            .get(&(parent, id))
            .is_some_and(|retry| retry.modified == modified)
}

#[cfg(unix)]
fn children(dir: &File) -> Option<Vec<PathBuf>> {
    use std::os::unix::ffi::OsStrExt;
    let mut names = Vec::new();
    for entry in rustix::fs::Dir::read_from(dir).ok()? {
        let entry = entry.ok()?;
        let bytes = entry.file_name().to_bytes();
        if !matches!(bytes, b"." | b"..") {
            names.push(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)));
        }
    }
    Some(names)
}

#[cfg(windows)]
fn children(dir: &File) -> Option<Vec<PathBuf>> {
    let path = crate::sys::final_file_path(dir).ok()?;
    std::fs::read_dir(path)
        .ok()?
        .map(|e| Some(e.ok()?.file_name().into()))
        .collect()
}

fn disposable(name: &str) -> bool {
    !matches!(
        name.to_ascii_lowercase().as_str(),
        ".git"
            | ".hg"
            | ".svn"
            | ".momo"
            | "memory"
            | "memory.md"
            | "bots.json"
            | "items.sqlite3"
            | "saved.json"
            | "sessions"
            | "saved"
            | "archives"
            | "prefs.json"
    )
}

#[derive(Clone, Copy)]
pub(super) enum Layout {
    Slot,
    Transfer,
    Blobs,
    Contents,
}

impl Layout {
    // Only the lane's work folder and a transfer's artifacts can have
    // arbitrary descendants. The transport names every other part.
    fn child(self, name: &str, directory: bool) -> Option<Self> {
        match (self, name, directory) {
            (Self::Slot, "work", true)
            | (Self::Transfer, "artifacts", true)
            | (Self::Transfer, "session.jsonl", false)
            | (Self::Contents, _, _) => Some(Self::Contents),
            (Self::Transfer, "blobs", true) => Some(Self::Blobs),
            (Self::Blobs, hash, false) if super::super::temp_sweep::hex(hash, 64) => {
                Some(Self::Contents)
            }
            _ => None,
        }
    }
}

pub(super) struct Plan {
    name: PathBuf,
    pub(super) id: RootId,
    modified: SystemTime,
    contents: Option<Vec<Plan>>,
}

fn open(entry: &Entry<'_>, directory: bool) -> Option<File> {
    if directory {
        return entry.open_directory().ok();
    }
    let file = entry.file(false).ok()?;
    #[cfg(unix)]
    let links = {
        use std::os::unix::fs::MetadataExt;
        file.metadata().ok()?.nlink()
    };
    #[cfg(windows)]
    let links = crate::sys::file_identity(&file).ok()?.2;
    (links == 1).then_some(file)
}

impl Plan {
    pub(super) fn inspect(
        parent: &File,
        name: &Path,
        cutoff: SystemTime,
        depth: usize,
        layout: Layout,
    ) -> Option<Self> {
        if depth > 128 || !disposable(name.to_str()?) {
            return None;
        }
        let entry = Entry::in_dir(parent.try_clone().ok()?, name, false).ok()?;
        let directory = match entry.kind().ok()? {
            Kind::Directory => true,
            Kind::File if depth != 0 => false,
            _ => return None,
        };
        let layout = if depth == 0 {
            layout
        } else {
            layout.child(name.to_str()?, directory)?
        };
        let file = open(&entry, directory)?;
        let modified = file.metadata().ok()?.modified().ok()?;
        let id = identity(&file).ok()?;
        let parent_id = identity(parent).ok()?;
        if id[..2] != parent_id[..2] {
            return None;
        }
        let contents = if directory {
            if !old_directory(parent_id, id, modified, cutoff) {
                return None;
            }
            let mut items = Vec::new();
            for child in children(&file)? {
                items.push(Self::inspect(&file, &child, cutoff, depth + 1, layout)?);
            }
            if modified > cutoff {
                let retries = RETRIES.relock();
                let retry = retries.get(&(parent_id, id))?;
                if retry.modified != modified
                    || retry.remaining.len() != items.len()
                    || items
                        .iter()
                        .any(|item| retry.remaining.get(&item.name) != Some(&item.id))
                {
                    return None;
                }
            }
            Some(items)
        } else if modified > cutoff {
            return None;
        } else {
            None
        };
        Some(Self {
            name: name.into(),
            id,
            modified,
            contents,
        })
    }

    pub(super) fn remove(&self, parent: &File) -> Option<()> {
        let entry = Entry::in_dir(parent.try_clone().ok()?, &self.name, false).ok()?;
        let file = open(&entry, self.contents.is_some())?;
        if identity(&file).ok()? != self.id
            || file.metadata().ok()?.modified().ok()? != self.modified
        {
            return None;
        }
        if let Some(items) = &self.contents {
            let remember = |changed: Option<SystemTime>, remaining: &[Plan]| {
                if let Some(modified) = changed
                    && let Ok(parent_id) = identity(parent)
                {
                    let remaining = remaining.iter().map(|p| (p.name.clone(), p.id)).collect();
                    RETRIES.relock().insert(
                        (parent_id, self.id),
                        Retry {
                            modified,
                            remaining,
                        },
                    );
                }
            };
            let mut changed = None;
            for (index, child) in items.iter().enumerate() {
                if child.remove(&file).is_none() {
                    remember(changed, &items[index..]);
                    return None;
                }
                changed = file.metadata().ok()?.modified().ok();
            }
            drop(file);
            if entry.remove_empty_directory().is_err() {
                remember(changed, &[]);
                return None;
            }
            Some(())
        } else {
            if !entry.still_names(&file).ok()? {
                return None;
            }
            drop(file);
            entry.remove().ok()
        }
    }
}

#[test]
fn only_our_unlink_can_exempt_a_directory_from_the_next_age_check() {
    use std::fs;
    use std::time::Duration;

    let temp = tempfile::tempdir().unwrap();
    let parent = super::entry::directory(temp.path()).unwrap();
    let name = Path::new("artifacts");
    let dir = temp.path().join(name);
    fs::create_dir(&dir).unwrap();
    let cutoff = SystemTime::now() - super::TTL;
    let old = cutoff - Duration::from_secs(60);
    for child in ["one", "two"] {
        File::create(dir.join(child))
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    let set_dir_time = |at| {
        #[cfg(unix)]
        let handle = File::open(&dir).unwrap();
        #[cfg(windows)]
        let handle = {
            use std::os::windows::fs::OpenOptionsExt;
            File::options()
                .access_mode(0x100)
                .custom_flags(0x0200_0000)
                .open(&dir)
                .unwrap()
        };
        handle.set_modified(at).unwrap();
    };
    set_dir_time(old);
    let inspect = || Plan::inspect(&parent, name, cutoff, 0, Layout::Contents);
    let mut plan = inspect().unwrap();
    let items = plan.contents.as_mut().unwrap();
    // Make the second recheck fail regardless of enumeration order.
    let remaining = dir.join(&items[1].name);
    items[1].modified = SystemTime::UNIX_EPOCH;
    assert!(plan.remove(&parent).is_none());
    assert!(remaining.exists());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    let changed = fs::metadata(&dir).unwrap().modified().unwrap();
    assert!(changed > cutoff);
    assert!(inspect().is_some());

    let file = File::options().write(true).open(&remaining).unwrap();
    file.set_modified(changed).unwrap();
    drop(file);
    assert!(inspect().is_none());
    File::options()
        .write(true)
        .open(&remaining)
        .unwrap()
        .set_modified(old)
        .unwrap();
    assert!(inspect().is_some());
    set_dir_time(changed + Duration::from_secs(1));
    assert!(inspect().is_none());

    // Even with a matching mtime, neither an arrival nor a different
    // file under the original name can use the retry.
    let added = dir.join("added");
    File::create(&added).unwrap().set_modified(old).unwrap();
    set_dir_time(changed);
    assert!(inspect().is_none());
    fs::remove_file(added).unwrap();
    fs::rename(&remaining, temp.path().join("moved")).unwrap();
    File::create(&remaining).unwrap().set_modified(old).unwrap();
    set_dir_time(changed);
    assert!(inspect().is_none());
}
