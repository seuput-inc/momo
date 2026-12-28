//! The registered worktree removal calls Git. An orphan has no index and
//! no entry Git can remove. Prove *every* file against the exact commit
//! before moving it aside. Never recursively delete what a directory holds.

use super::super::{aside::at, facts};
use crate::fs::disk;
use crate::git::{read::blocking, run::Git, worktree::unregistered::Orphan};
use crate::run::Opts;
use crate::server::{Fault, Scope};
use rustix::fs::{AtFlags, Dir, Mode, OFlags, openat, unlinkat};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

type Result<T> = std::result::Result<T, Fault>;
const LIST_LIMIT: usize = 64 * 1024 * 1024;
const BATCH: usize = 8 * 1024 * 1024;

fn changed() -> io::Error {
    io::Error::other("Orphan contains unverified or changed files")
}

struct Blob {
    oid: String,
    mode: u32,
    size: usize,
}

#[derive(Default)]
struct Tree {
    files: BTreeMap<String, Blob>,
    dirs: BTreeSet<String>,
}

impl Tree {
    fn parse(list: &[u8]) -> Option<Self> {
        let mut tree = Tree::default();
        for row in std::str::from_utf8(list).ok()?.split_terminator('\0') {
            let (info, path) = row.split_once('\t')?;
            let mut fields = info.split_ascii_whitespace();
            let mode = match fields.next()? {
                "100644" => 0o644,
                "100755" => 0o755,
                _ => return None, // no links, submodules or unknown modes
            };
            if fields.next()? != "blob"
                || facts::tracked_data(path)
                || path.split('/').any(|part| {
                    matches!(part, "" | "." | "..") || part.eq_ignore_ascii_case(".git")
                })
            {
                return None;
            }
            let oid = fields.next()?.to_owned();
            let size: usize = fields.next()?.parse().ok()?;
            if size > LIST_LIMIT || fields.next().is_some() {
                return None;
            }
            if tree
                .files
                .insert(path.to_owned(), Blob { oid, mode, size })
                .is_some()
            {
                return None;
            }
            let mut child = path;
            while let Some((parent, _)) = child.rsplit_once('/') {
                tree.dirs.insert(parent.to_owned());
                child = parent;
            }
        }
        Some(tree)
    }

    /// Compare raw blobs, including line endings. Git filters, attributes
    /// and assume-unchanged settings must not conceal local bytes.
    async fn matches(&self, git: &Git, primary: &str, seen: &Snapshot) -> Result<bool> {
        let mut entries = self.files.iter().peekable();
        while entries.peek().is_some() {
            let mut batch = Vec::new();
            let mut size = 0;
            let mut input = String::new();
            while size < BATCH
                && let Some((name, blob)) = entries.next()
            {
                batch.push((name, blob));
                input.push_str(&blob.oid);
                input.push('\n');
                size += blob.size + 128;
            }
            let out = git
                .run(
                    primary,
                    &["--no-replace-objects", "cat-file", "--batch"],
                    Opts {
                        input: Some(input.as_bytes()),
                        max_bytes: Some(size),
                        ..Default::default()
                    },
                )
                .await?;
            if out.code != 0 || out.truncated || !out.stderr.is_empty() {
                return Ok(false);
            }
            let mut bytes = out.stdout.as_slice();
            for (name, blob) in batch {
                let header = format!("{} blob {}\n", blob.oid, blob.size);
                let Some((body, rest)) = bytes
                    .strip_prefix(header.as_bytes())
                    .and_then(|s| s.split_at_checked(blob.size))
                else {
                    return Ok(false);
                };
                let digest: [u8; 32] = Sha256::digest(body).into();
                if seen.get(name).and_then(|entry| entry.digest) != Some(digest) {
                    return Ok(false);
                }
                let Some(next) = rest.strip_prefix(b"\n") else {
                    return Ok(false);
                };
                bytes = next;
            }
            if !bytes.is_empty() {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[derive(PartialEq)]
struct Entry {
    device: u64,
    inode: u64,
    allocated: u64,
    modified: SystemTime,
    changed: (i64, i64),
    digest: Option<[u8; 32]>,
}

type Snapshot = BTreeMap<String, Entry>;

fn inspect(
    dir: &std::os::fd::OwnedFd,
    name: &str,
    path: &str,
    tree: &Tree,
    cutoff: u64,
) -> io::Result<Entry> {
    if path != ".git" && !tree.files.contains_key(path) && !tree.dirs.contains(path) {
        return Err(changed());
    }
    let kind = if tree.dirs.contains(path) {
        OFlags::DIRECTORY
    } else {
        OFlags::NONBLOCK
    };
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | kind;
    let mut file = File::from(openat(dir, name, flags, Mode::empty())?);
    let m = file.metadata()?;
    if disk::mtime_ms(&m) >= cutoff as f64 {
        return Err(changed());
    }
    let digest = if tree.dirs.contains(path) {
        if !m.is_dir() {
            return Err(changed());
        }
        None
    } else {
        if !m.is_file() || m.nlink() != 1 {
            return Err(changed());
        }
        if path == ".git" {
            if m.len() > 32768 {
                return Err(changed());
            }
        } else {
            let blob = tree.files.get(path).ok_or_else(changed)?;
            if m.mode() & 0o7777 != blob.mode || m.len() != blob.size as u64 {
                return Err(changed());
            }
        }
        let mut body = Vec::new();
        Read::by_ref(&mut file)
            .take(m.len() + 1)
            .read_to_end(&mut body)?;
        if body.len() as u64 != m.len() {
            return Err(changed());
        }
        Some(Sha256::digest(&body).into())
    };
    let stamp = |m: &std::fs::Metadata| -> io::Result<Entry> {
        Ok(Entry {
            device: m.dev(),
            inode: m.ino(),
            allocated: m.blocks().saturating_mul(512),
            modified: m.modified()?,
            changed: (m.ctime(), m.ctime_nsec()),
            digest,
        })
    };
    let before = stamp(&m)?;
    // A file descriptor remains usable after its name has been replaced.
    // Look up the name again after reading, with no link traversal.
    let named = File::from(openat(dir, name, flags, Mode::empty())?);
    if before != stamp(&file.metadata()?)? || before != stamp(&named.metadata()?)? {
        return Err(changed());
    }
    Ok(before)
}

fn snapshot(root: &Path, tree: &Tree, cutoff: u64, scope: &Scope) -> io::Result<Snapshot> {
    let mut seen = BTreeMap::new();
    let mut pending = vec![String::new()];
    while let Some(relative) = pending.pop() {
        let dir = at::folder(&root.join(&relative))?;
        for item in Dir::read_from(&dir)? {
            if scope.cancelled() {
                return Err(changed());
            }
            let item = item?;
            let name = item.file_name().to_str().map_err(|_| changed())?;
            if matches!(name, "." | "..") {
                continue;
            }
            let path = if relative.is_empty() {
                name.to_owned()
            } else {
                format!("{relative}/{name}")
            };
            let entry = inspect(&dir, name, &path, tree, cutoff)?;
            if entry.digest.is_none() {
                pending.push(path.clone());
            }
            if seen.insert(path, entry).is_some() {
                return Err(changed());
            }
        }
    }
    if !seen.contains_key(".git")
        || (seen.len() != 1 && seen.len() != tree.files.len() + tree.dirs.len() + 1)
    {
        return Err(changed());
    }
    Ok(seen)
}

pub struct Verified {
    root: PathBuf,
    id: at::Id,
    tree: Tree,
    seen: Snapshot,
    cutoff: u64,
}

/// A stale .git pointer by itself is also a removable remnant. A partial
/// checkout or one with any untracked or ignored file is left intact.
pub async fn verify(
    git: &Git,
    orphan: &Orphan,
    tip: &str,
    cutoff: u64,
) -> Result<Option<Verified>> {
    if !orphan.pointer {
        return Ok(None);
    }
    let output = git
        .capped(
            &orphan.primary,
            &[
                "--no-replace-objects",
                "ls-tree",
                "--full-tree",
                "-rlz",
                tip,
            ],
            LIST_LIMIT,
        )
        .await?;
    if output.code != 0 || output.truncated || !output.stderr.is_empty() {
        return Ok(None);
    }
    let root = PathBuf::from(&orphan.path);
    let scope = git.scope().clone();
    let verified = blocking(move || {
        let tree = Tree::parse(&output.stdout)?;
        let id = at::id((root.parent()?, root.file_name()?.to_str()?)).ok()?;
        let seen = snapshot(&root, &tree, cutoff, &scope).ok()?;
        Some(Verified {
            root,
            id,
            tree,
            seen,
            cutoff,
        })
    })
    .await?;
    let Some(verified) = verified else {
        return Ok(None);
    };
    if verified.seen.len() > 1
        && !verified
            .tree
            .matches(git, &orphan.primary, &verified.seen)
            .await?
    {
        return Ok(None);
    }
    Ok(Some(verified))
}

pub struct Held {
    verified: Verified,
    path: PathBuf,
    removed: bool,
}

fn location(path: &Path) -> io::Result<(&Path, &str)> {
    path.parent()
        .zip(path.file_name().and_then(|name| name.to_str()))
        .ok_or_else(changed)
}

impl Verified {
    pub fn hold(self) -> Result<Held> {
        let name = format!(".momo-orphan-{}", super::super::random_token()?);
        let path = self.root.with_file_name(name);
        at::rename(
            location(&self.root).map_err(Fault::io)?,
            location(&path).map_err(Fault::io)?,
            self.id,
        )
        .map_err(Fault::io)?;
        Ok(Held {
            verified: self,
            path,
            removed: false,
        })
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if self.removed {
            return;
        }
        let restore = || {
            at::rename(
                location(&self.path)?,
                location(&self.verified.root)?,
                self.verified.id,
            )
        };
        if let Err(error) = restore() {
            eprintln!(
                "[disk-care] kept {} in {}: {error}",
                self.verified.root.display(),
                self.path.display()
            );
        }
    }
}

impl Held {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub async fn recheck(self, scope: &Scope) -> Result<Option<Self>> {
        let scope = scope.clone();
        blocking(move || {
            let v = &self.verified;
            if at::id(location(&self.path).ok()?).ok()? != v.id
                || snapshot(&self.path, &v.tree, v.cutoff, &scope).ok()? != v.seen
            {
                return None;
            }
            Some(self)
        })
        .await
    }

    /// Only the exact files already inspected may be unlinked. A new file
    /// keeps its containing directory, even if it arrives during removal.
    pub async fn remove(self, scope: &Scope) -> Result<u64> {
        let scope = scope.clone();
        blocking(move || self.remove_files(&scope))
            .await?
            .map_err(Fault::io)
    }

    fn remove_files(mut self, scope: &Scope) -> io::Result<u64> {
        let v = &self.verified;
        let mut bytes = 0_u64;
        if at::id(location(&self.path)?)? != v.id
            || snapshot(&self.path, &v.tree, v.cutoff, scope)? != v.seen
        {
            return Err(changed());
        }
        let remove = |relative: &str| -> io::Result<u64> {
            let file = self.path.join(relative);
            let (parent, name) = location(&file)?;
            let dir = at::folder(parent)?;
            let current = inspect(&dir, name, relative, &v.tree, v.cutoff)?;
            if v.seen.get(relative) != Some(&current) {
                return Err(changed());
            }
            unlinkat(&dir, name, AtFlags::empty())?;
            Ok(current.allocated)
        };
        for (name, entry) in &v.seen {
            if name != ".git" && entry.digest.is_some() {
                bytes = bytes.saturating_add(remove(name)?);
            }
        }
        for (name, entry) in v.seen.iter().rev() {
            if entry.digest.is_none() {
                let folder = self.path.join(name);
                let (parent, leaf) = location(&folder)?;
                let dir = at::folder(parent)?;
                let now = inspect(&dir, leaf, name, &v.tree, u64::MAX)?;
                if now.device != entry.device || now.inode != entry.inode {
                    return Err(changed());
                }
                unlinkat(&dir, leaf, AtFlags::REMOVEDIR)?;
            }
        }
        // Leave the pointer in place if another file arrived while
        // the already checked blobs were being released.
        for entry in Dir::read_from(&at::folder(&self.path)?)? {
            if !matches!(entry?.file_name().to_bytes(), b"." | b".." | b".git") {
                return Err(changed());
            }
        }
        bytes = bytes.saturating_add(remove(".git")?);
        let (project, name) = location(&self.path)?;
        let parent = at::folder(project)?;
        if at::id((project, name))? != v.id {
            return Err(changed());
        }
        unlinkat(&parent, name, AtFlags::REMOVEDIR)?;
        self.removed = true;
        drop(self);
        Ok(bytes)
    }
}
