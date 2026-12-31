//! Inspect the entire tree before unlinking anything. Re-open only the inspected
//! entries, relative to held directories. A late arrival prevents rmdir.
use super::super::aside;
use super::super::saved::entry::{Entry, Kind, RootId, identity};
use crate::relock::Relock;
use std::{
    collections::BTreeMap,
    fs::{File, Metadata},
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

fn remember(parent: &File, id: RootId, changed: Option<SystemTime>, remaining: &[Plan]) {
    if let Some(modified) = changed
        && let Ok(parent_id) = identity(parent)
    {
        let remaining = remaining.iter().map(|p| (p.name.clone(), p.id)).collect();
        RETRIES.relock().insert(
            (parent_id, id),
            Retry {
                modified,
                remaining,
            },
        );
    }
}

pub(super) fn expire_retries() {
    let now = SystemTime::now();
    RETRIES.relock().retain(|_, retry| {
        now.duration_since(retry.modified)
            .is_ok_and(|age| age < super::TRANSFER_TTL)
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
pub(super) fn children(dir: &File) -> Option<Vec<PathBuf>> {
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
pub(super) fn children(dir: &File) -> Option<Vec<PathBuf>> {
    let path = crate::sys::final_file_path(dir).ok()?;
    std::fs::read_dir(path)
        .ok()?
        .map(|e| Some(e.ok()?.file_name().into()))
        .collect()
}

fn disposable(name: &str) -> bool {
    !aside::personal(name)
        && !aside::key(name)
        && !matches!(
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
pub(super) enum Layout<'a> {
    Slot(&'a str),
    Work,
    Transfer,
    Blobs,
    Contents,
    #[cfg(target_os = "macos")]
    Shard(super::playwright::Digest),
    #[cfg(target_os = "macos")]
    Transform,
    #[cfg(target_os = "macos")]
    Fixture(super::test_fixture::Part),
}

impl Layout<'_> {
    fn disposable(self, name: &str) -> bool {
        // Only the tools fixture can justify this exact prefs file.
        // Its bytes and the matching backup must both pass inspection.
        #[cfg(target_os = "macos")]
        if name == "prefs.json" && matches!(self, Self::Fixture(super::test_fixture::Part::Tools)) {
            return true;
        }
        disposable(name)
    }

    // Only the lane's work folder and a transfer's artifacts can have
    // arbitrary descendants. The transport names every other part.
    fn child(self, name: &str, directory: bool) -> Option<Self> {
        match (self, name, directory) {
            (Self::Slot(marker), name, false) if name == marker => Some(self),
            (Self::Slot(_), "work", true) | (Self::Work, _, _) => Some(Self::Work),
            (Self::Transfer, "artifacts", true)
            | (Self::Transfer, "session.jsonl", false)
            | (Self::Contents, _, _) => Some(Self::Contents),
            (Self::Transfer, "blobs", true) => Some(Self::Blobs),
            (Self::Blobs, hash, false) if super::super::temp_sweep::hex(hash, 64) => {
                Some(Self::Contents)
            }
            #[cfg(target_os = "macos")]
            (Self::Shard(_), _, false) => Some(Self::Transform),
            #[cfg(target_os = "macos")]
            (Self::Fixture(part), _, _) => part.child(name, directory).map(Self::Fixture),
            _ => None,
        }
    }
}

pub(super) struct Plan {
    pub(super) name: PathBuf,
    pub(super) id: RootId,
    modified: SystemTime,
    item: Item,
    #[cfg(unix)]
    link_depth: u8,
}

enum Item {
    Directory(Vec<Plan>),
    // Removal walks the plan in inspection order. This is the number of names
    // the file must *still* have when we reach it.
    File(u64),
    Lease(Option<File>),
    #[cfg(unix)]
    Link(PathBuf),
}

#[cfg(unix)]
fn link(parent: &File, name: &Path) -> Option<Plan> {
    use rustix::fs::{AtFlags, FileType, readlinkat, statat};
    use std::os::unix::ffi::OsStrExt;
    let stat = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Symlink || stat.st_nlink != 1 {
        return None;
    }
    #[cfg(target_os = "macos")]
    if stat.st_uid != crate::sys::own_uid() {
        return None;
    }
    let device = stat.st_dev as u64;
    let inode = stat.st_ino;
    let modified = SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::new(
        stat.st_mtime.try_into().ok()?,
        stat.st_mtime_nsec.try_into().ok()?,
    ))?;
    let target = readlinkat(parent, name, Vec::new()).ok()?;
    Some(Plan {
        name: name.into(),
        id: [
            (device >> 32) as u32,
            device as u32,
            (inode >> 32) as u32,
            inode as u32,
        ],
        modified,
        item: Item::Link(std::ffi::OsStr::from_bytes(target.to_bytes()).into()),
        link_depth: 1,
    })
}

fn file_size(file: &File, meta: &Metadata) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = file;
        Some((meta.nlink(), meta.blocks().saturating_mul(512)))
    }
    #[cfg(windows)]
    {
        Some((crate::sys::file_identity(file).ok()?.2.into(), meta.len()))
    }
}

// Cargo links profile binaries to their hashed artifacts. Accept only sets
// entirely accounted for in the same abandoned work folder. Count each inode
// once and pin Cargo's own locks through the last unlink.
#[derive(Default)]
pub(super) struct Inspection {
    remaining: BTreeMap<RootId, u64>,
    pub(super) bytes: u64,
    #[cfg(unix)]
    locks: Vec<crate::git::build_cache::Held>,
    #[cfg(target_os = "macos")]
    pub(super) lock_fds: Vec<std::os::fd::RawFd>,
    #[cfg(target_os = "macos")]
    pub(super) fixture: super::test_fixture::Evidence,
    #[cfg(unix)]
    work: PathBuf,
    #[cfg(target_os = "macos")]
    pub(super) worker_write_error: Option<std::io::Error>,
}

impl Inspection {
    pub(super) fn inspect(
        &mut self,
        parent: &File,
        path: &Path,
        cutoff: SystemTime,
        layout: Layout<'_>,
    ) -> Result<Plan, &'static str> {
        #[cfg(unix)]
        if matches!(layout, Layout::Slot(_)) {
            self.work = path.join("work");
        }
        let plan = self.walk(parent, path, cutoff, 0, layout)?;
        if self.remaining.values().any(|count| *count != 0) {
            return Err("external_hardlink");
        }
        Ok(plan)
    }

    fn walk(
        &mut self,
        parent: &File,
        path: &Path,
        cutoff: SystemTime,
        depth: usize,
        layout: Layout<'_>,
    ) -> Result<Plan, &'static str> {
        let name = Path::new(path.file_name().ok_or("unexpected_entry")?);
        let text = name.to_str().ok_or("unreadable")?;
        if depth > 128 || !layout.disposable(text) {
            return Err("protected");
        }
        let entry = Entry::in_dir(parent.try_clone().map_err(|_| "unreadable")?, name, false)
            .map_err(|_| "unreadable")?;
        let kind = entry.kind().map_err(|_| "unreadable")?;
        if matches!(layout, Layout::Work)
            && kind != Kind::File
            && crate::git::build_cache::profile_lock(text)
        {
            return Err("invalid_cargo_lock");
        }
        let directory = match kind {
            Kind::Directory => true,
            Kind::File if depth != 0 => false,
            #[cfg(unix)]
            Kind::Link if matches!(layout, Layout::Work) => {
                let mut item = link(parent, name).ok_or("unreadable")?;
                if item.id[..2] != identity(parent).map_err(|_| "unreadable")?[..2] {
                    return Err("different_device");
                }
                let Item::Link(target) = &item.item else {
                    unreachable!()
                };
                let place = aside::Place {
                    worktree: &self.work,
                    entry: "",
                    cutoff: 0,
                    proof: aside::Proof::Basic,
                    merged: false,
                    moved: &[],
                };
                let relative = path.strip_prefix(&self.work).map_err(|_| "unsafe_link")?;
                if item.modified > cutoff {
                    return Err("recent");
                }
                item.link_depth = place.link_depth(relative, target).ok_or("unsafe_link")?;
                return Ok(item);
            }
            _ => return Err("unexpected_entry"),
        };
        let layout = if depth == 0 {
            layout
        } else {
            layout.child(text, directory).ok_or("unexpected_entry")?
        };
        let lease =
            !directory && matches!(layout, Layout::Slot(marker) if marker != super::worker::CLOSED);
        let file = if directory {
            entry.open_directory()
        } else if lease {
            entry.file_to_remove()
        } else {
            entry.file(false)
        }
        .map_err(|_| "unreadable")?;
        let meta = file.metadata().map_err(|_| "unreadable")?;
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::fs::MetadataExt;
            if matches!(
                layout,
                Layout::Slot(_) | Layout::Work | Layout::Shard(_) | Layout::Transform
            ) && meta.uid() != crate::sys::own_uid()
            {
                return Err("different_owner");
            }
            if matches!(layout, Layout::Shard(_) | Layout::Transform) && meta.mode() & 0o022 != 0 {
                return Err("untrusted_cache");
            }
        }
        let modified = meta.modified().map_err(|_| "unreadable")?;
        let id = identity(&file).map_err(|_| "unreadable")?;
        let parent_id = identity(parent).map_err(|_| "unreadable")?;
        if id[..2] != parent_id[..2] {
            return Err("different_device");
        }
        #[cfg(target_os = "macos")]
        if let Layout::Fixture(part) = layout {
            self.fixture
                .check(part, &file, &meta, cutoff, &mut self.lock_fds)?;
        }
        let item = if directory {
            if !old_directory(parent_id, id, modified, cutoff) {
                return Err("recent");
            }
            let names = children(&file).ok_or("unreadable")?;
            // Unlink needs write access to the containing directory, not
            // the file. Detect blocked worker subtrees before removing any
            // aliases or siblings. A read-only empty directory can still go.
            #[cfg(target_os = "macos")]
            if matches!(layout, Layout::Slot(_) | Layout::Work)
                && !names.is_empty()
                && self.worker_write_error.is_none()
            {
                use rustix::fs::{Access, AtFlags, accessat};
                use std::os::unix::fs::MetadataExt;
                if let Err(error) = accessat(&file, ".", Access::WRITE_OK, AtFlags::empty()) {
                    let mode = meta.mode() & 0o777;
                    let error = std::io::Error::from(error);
                    self.worker_write_error = Some(std::io::Error::new(
                        error.kind(),
                        format!("directory write check (depth {depth}, mode {mode:04o}): {error}"),
                    ));
                }
            }
            #[cfg(target_os = "macos")]
            if let Layout::Fixture(part) = layout
                && names.len() != part.children()
            {
                return Err(super::test_fixture::INVALID);
            }
            let mut items = Vec::new();
            for child in names {
                items.push(self.walk(&file, &path.join(child), cutoff, depth + 1, layout)?);
            }
            #[cfg(target_os = "macos")]
            if let Layout::Shard(digest) = layout {
                super::playwright::verify(&file, text, &mut items, digest)?;
            }
            if modified > cutoff {
                let retries = RETRIES.relock();
                let retry = retries.get(&(parent_id, id)).ok_or("changed")?;
                if retry.modified != modified
                    || retry.remaining.len() != items.len()
                    || items
                        .iter()
                        .any(|item| retry.remaining.get(&item.name) != Some(&item.id))
                {
                    return Err("changed");
                }
            }
            // Keep the lease through the very last removal under work.
            if matches!(layout, Layout::Slot(marker) if marker != super::worker::CLOSED) {
                items.sort_by_key(|child| matches!(child.item, Item::Lease(_)));
            }
            Item::Directory(items)
        } else if modified > cutoff {
            return Err("recent");
        } else {
            let (count, bytes) = file_size(&file, &meta).ok_or("unreadable")?;
            let mut links = 1;
            if count != 1 {
                if !matches!(layout, Layout::Work) {
                    return Err("external_hardlink");
                }
                let remaining = self.remaining.entry(id).or_insert(count);
                links = *remaining;
                *remaining = remaining.checked_sub(1).ok_or("changed")?;
            }
            if links == 1 {
                self.bytes = self.bytes.saturating_add(bytes);
            }
            if lease {
                file.try_lock().map_err(|_| "worker_active")?;
                #[cfg(target_os = "macos")]
                self.lock_fds.push(std::os::fd::AsRawFd::as_raw_fd(&file));
                Item::Lease(Some(file))
            } else {
                #[cfg(unix)]
                if matches!(layout, Layout::Work) && crate::git::build_cache::profile_lock(text) {
                    #[cfg(target_os = "macos")]
                    self.lock_fds.push(std::os::fd::AsRawFd::as_raw_fd(&file));
                    self.locks.push(
                        crate::git::build_cache::Held::exclusive(file).map_err(|_| "cargo_busy")?,
                    );
                }
                Item::File(links)
            }
        };
        Ok(Plan {
            name: name.into(),
            id,
            modified,
            #[cfg(unix)]
            link_depth: match &item {
                Item::Directory(items) => items
                    .iter()
                    .map(|child| child.link_depth)
                    .max()
                    .unwrap_or(0),
                _ => 0,
            },
            item,
        })
    }
}

impl Plan {
    pub(super) fn valid_receipt(&self, parent: &File, release: &super::worker::Release) -> bool {
        let super::worker::Release::Deleted {
            marker, expected, ..
        } = release
        else {
            return true;
        };
        let Item::Directory(items) = &self.item else {
            return false;
        };
        let [work, receipt] = items.as_slice() else {
            return false;
        };
        let Item::Lease(Some(file)) = &receipt.item else {
            return false;
        };
        let check = || -> std::io::Result<bool> {
            use std::io::Read;
            let dir = Entry::in_dir(parent.try_clone()?, &self.name, false)?.open_directory()?;
            let mut bytes = [0; 64];
            let mut reader = file;
            reader.read_exact(&mut bytes)?;
            Ok(identity(&dir)? == self.id
                && identity(
                    &Entry::in_dir(dir.try_clone()?, &work.name, false)?.open_directory()?,
                )? == work.id
                && Entry::in_dir(dir, Path::new(marker), false)?.still_names(file)?
                && file.metadata()?.len() == 64
                && bytes == expected.as_bytes())
        };
        check().unwrap_or(false)
    }

    #[cfg(target_os = "macos")]
    pub(super) fn in_use(&self, held: &std::collections::HashSet<RootId>) -> bool {
        held.contains(&self.id)
            || matches!(&self.item, Item::Directory(items) if items.iter().any(|item| item.in_use(held)))
    }

    // Unlink internal aliases first. If removal is interrupted, a missing
    // referent must not turn the remaining tree into one with a broken link.
    #[cfg(unix)]
    fn unlink_aliases(&mut self, parent: &File, depth: u8) -> Option<()> {
        let entry = Entry::in_dir(parent.try_clone().ok()?, &self.name, false).ok()?;
        let Item::Directory(items) = &mut self.item else {
            let actual = link(parent, &self.name)?;
            if actual.id != self.id
                || actual.modified != self.modified
                || !matches!((&self.item, actual.item), (Item::Link(a), Item::Link(b)) if a == &b)
            {
                return None;
            }
            return entry.remove().ok();
        };
        let dir = entry.open_directory().ok()?;
        if identity(&dir).ok()? != self.id || dir.metadata().ok()?.modified().ok()? != self.modified
        {
            return None;
        }
        let before = items.len();
        let mut complete = true;
        items.retain_mut(|child| {
            if !complete || child.link_depth < depth {
                return true;
            }
            complete = child.unlink_aliases(&dir, depth).is_some();
            !complete || !matches!(child.item, Item::Link(_))
        });
        if before != items.len() {
            self.modified = dir.metadata().ok()?.modified().ok()?;
            // A failure in another directory, or before the first ordinary
            // file, must not restart this directory's entire idle period.
            remember(parent, self.id, Some(self.modified), items);
        }
        complete.then_some(())
    }

    pub(super) fn remove(&mut self, parent: &File) -> std::io::Result<()> {
        #[cfg(unix)]
        for depth in (1..=self.link_depth).rev() {
            self.unlink_aliases(parent, depth)
                .ok_or_else(|| std::io::Error::other("could not revalidate or unlink alias"))?;
        }
        self.remove_contents(parent)
    }

    fn remove_contents(&mut self, parent: &File) -> std::io::Result<()> {
        let entry = Entry::in_dir(parent.try_clone()?, &self.name, false)?;
        if let Item::Lease(lease) = &mut self.item {
            let file = lease
                .take()
                .ok_or_else(|| std::io::Error::other("missing lease"))?;
            if !entry.still_names(&file)? {
                return Err(std::io::Error::other("worker receipt changed"));
            }
            return entry.remove_held(file);
        }
        let file = if matches!(self.item, Item::Directory(_)) {
            entry.open_directory()
        } else {
            entry.file(false)
        }?;
        let meta = file.metadata()?;
        if identity(&file)? != self.id
            || meta.modified()? != self.modified
            || matches!(self.item, Item::File(expected) if file_size(&file, &meta).ok_or_else(|| std::io::Error::other("missing link count"))?.0 != expected)
        {
            return Err(std::io::Error::other("entry changed after inspection"));
        }
        if let Item::Directory(items) = &mut self.item {
            let mut changed = None;
            for (index, child) in items.iter_mut().enumerate() {
                if let Err(error) = child.remove_contents(&file) {
                    remember(parent, self.id, changed, &items[index..]);
                    return Err(error);
                }
                changed = file.metadata()?.modified().ok();
            }
            if !entry.still_names(&file)? {
                return Err(std::io::Error::other("entry changed after inspection"));
            }
            drop(file);
            if let Err(error) = entry.remove_empty_directory() {
                remember(parent, self.id, changed, &[]);
                return Err(error);
            }
            #[cfg(unix)]
            if self.link_depth > 0
                && let Ok(parent_id) = identity(parent)
            {
                RETRIES.relock().remove(&(parent_id, self.id));
            }
            Ok(())
        } else {
            if !entry.still_names(&file)? {
                return Err(std::io::Error::other("entry changed after inspection"));
            }
            drop(file);
            entry.remove()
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
    let cutoff = SystemTime::now() - super::TRANSFER_TTL;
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
    let inspect = || {
        Inspection::default()
            .inspect(&parent, name, cutoff, Layout::Contents)
            .ok()
    };
    let mut plan = inspect().unwrap();
    let Item::Directory(items) = &mut plan.item else {
        panic!()
    };
    // Make the second recheck fail regardless of enumeration order.
    let remaining = dir.join(&items[1].name);
    items[1].modified = SystemTime::UNIX_EPOCH;
    assert_eq!(
        plan.remove(&parent).unwrap_err().to_string(),
        "entry changed after inspection"
    );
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

#[cfg(unix)]
#[test]
fn interrupted_link_chains_do_not_leave_a_dangling_alias_in_another_directory() {
    use std::{fs, os::unix::fs::symlink};
    let temp = tempfile::tempdir().unwrap();
    let slot = temp.path().join("slot");
    let work = slot.join("work");
    fs::create_dir_all(work.join("sub")).unwrap();
    fs::write(work.join("binary"), b"built").unwrap();
    symlink("binary", work.join("inner")).unwrap();
    symlink("../inner", work.join("sub/outer")).unwrap();
    let parent = super::entry::directory(temp.path()).unwrap();
    let inspect = || {
        Inspection::default().inspect(
            &parent,
            &slot,
            SystemTime::now(),
            Layout::Slot(super::worker::CLOSED),
        )
    };
    let mut plan = inspect().unwrap();
    let Item::Directory(root) = &mut plan.item else {
        panic!()
    };
    let Item::Directory(items) = &mut root[0].item else {
        panic!()
    };
    // Force the referent first in directory order, then interrupt at it.
    items.sort_by_key(|item| item.name != Path::new("inner"));
    items[0].modified = SystemTime::UNIX_EPOCH;
    assert!(plan.remove(&parent).is_err());
    assert!(!work.join("sub/outer").is_symlink());
    assert!(work.join("inner").is_file());
    assert!(inspect().unwrap().remove(&parent).is_ok());
}

#[cfg(unix)]
#[test]
fn an_interruption_after_unlinking_an_alias_allows_an_exact_retry() {
    use std::{fs, os::unix::fs::symlink, time::Duration};
    let temp = tempfile::tempdir().unwrap();
    let slot = temp.path().join("slot");
    let work = slot.join("work");
    fs::create_dir_all(&work).unwrap();
    let output = work.join("binary");
    fs::write(&output, b"built").unwrap();
    symlink("binary", work.join("alias")).unwrap();
    let cutoff = SystemTime::now() - Duration::from_secs(900);
    for file in [&slot, &work, &output] {
        File::open(file).unwrap().set_modified(cutoff).unwrap();
    }
    let parent = super::entry::directory(temp.path()).unwrap();
    let inspect = |age| {
        Inspection::default().inspect(&parent, &slot, age, Layout::Slot(super::worker::CLOSED))
    };
    let mut plan = inspect(SystemTime::now()).unwrap();
    let Item::Directory(root) = &mut plan.item else {
        panic!()
    };
    let Item::Directory(items) = &mut root[0].item else {
        panic!()
    };
    let file = items
        .iter_mut()
        .find(|item| item.name == Path::new("binary"))
        .unwrap();
    file.modified = SystemTime::UNIX_EPOCH;
    assert!(plan.remove(&parent).is_err());
    assert!(!work.join("alias").is_symlink());
    assert!(output.exists());
    assert!(inspect(cutoff).unwrap().remove(&parent).is_ok());
}
