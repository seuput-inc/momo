//! Inspect the entire tree before unlinking anything. Re-open only the inspected
//! entries, relative to held directories. A late arrival prevents rmdir.
use super::super::saved::entry::{Entry, Kind, RootId, identity};
use std::{
    fs::File,
    path::{Path, PathBuf},
    time::SystemTime,
};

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
        if modified > cutoff || id[..2] != identity(parent).ok()?[..2] {
            return None;
        }
        let contents = if directory {
            let mut items = Vec::new();
            for child in children(&file)? {
                items.push(Self::inspect(&file, &child, cutoff, depth + 1, layout)?);
            }
            Some(items)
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

    pub(super) fn remove(self, parent: &File) -> Option<()> {
        let entry = Entry::in_dir(parent.try_clone().ok()?, &self.name, false).ok()?;
        let file = open(&entry, self.contents.is_some())?;
        if identity(&file).ok()? != self.id
            || file.metadata().ok()?.modified().ok()? != self.modified
        {
            return None;
        }
        if let Some(children) = self.contents {
            for child in children {
                child.remove(&file)?;
            }
            drop(file);
            entry.remove_empty_directory().ok()
        } else {
            if !entry.still_names(&file).ok()? {
                return None;
            }
            drop(file);
            entry.remove().ok()
        }
    }
}
