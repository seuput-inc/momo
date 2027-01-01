//! The registered worktree removal calls Git. An orphan has no index and
//! no entry Git can remove. Prove *every* file against the exact commit
//! before moving it aside. Never recursively delete what a directory holds.

use super::super::{aside::at, facts};
use crate::fs::disk;
use crate::git::{read::blocking, run::Git, worktree::unregistered::Orphan};
use crate::run::Opts;
use crate::server::{Fault, Scope};
use rustix::fs::{
    AtFlags, Dir, FileType, Mode, OFlags, fstat, openat, readlinkat, statat, unlinkat,
};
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
const LINK: u32 = 0o120000;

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
    with_links: BTreeSet<String>,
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
                "120000" => LINK,
                _ => return None, // no submodules or unknown modes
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
                if mode == LINK {
                    tree.with_links.insert(parent.to_owned());
                }
                child = parent;
            }
        }
        Some(tree)
    }

    /// Resolve only against names in the commit. Each intermediate step
    /// must be a real directory, even before a "..". Refuse chains and
    /// directory cycles by requiring a target subtree free of other links.
    fn internal_link(&self, path: &str, to: &str, root: Option<&Path>) -> bool {
        if to.is_empty() || to.starts_with('/') || to.contains('\\') {
            return false;
        }
        let mut at = PathBuf::from(path);
        at.pop();
        for part in to.split('/') {
            let Some(dir) = at.to_str() else { return false };
            if !dir.is_empty()
                && (!self.dirs.contains(dir) || root.is_some_and(|r| at::id((r, dir)).is_err()))
            {
                return false;
            }
            match part {
                "" | "." => {}
                ".." if at.pop() => {}
                ".." => return false,
                name => at.push(name),
            }
        }
        let Some(target) = at.to_str() else {
            return false;
        };
        if self.dirs.contains(target) && !self.with_links.contains(target) {
            return root.is_none_or(|r| at::id((r, target)).is_ok());
        }
        if self.files.get(target).is_none_or(|blob| blob.mode == LINK) {
            return false;
        }
        // An orphan's complete snapshot already checks every destination.
        // A registered checkout needs a separate check of the target.
        let Some(root) = root else { return true };
        let full = root.join(target);
        location(&full).is_ok_and(|(parent, leaf)| {
            at::folder(parent).is_ok_and(|dir| {
                statat(&dir, leaf, AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|m| {
                    FileType::from_raw_mode(m.st_mode) == FileType::RegularFile
                        && fstat(&dir).is_ok_and(|p| p.st_dev == m.st_dev)
                })
            })
        })
    }

    /// Compare raw blobs, including line endings. Git filters, attributes
    /// and assume-unchanged settings must not conceal local bytes.
    async fn matches(
        &self,
        git: &Git,
        primary: &str,
        seen: &Snapshot,
        links_only: bool,
    ) -> Result<bool> {
        let mut entries = self.files.iter().peekable();
        while entries.peek().is_some() {
            let mut batch = Vec::new();
            let mut size = 0;
            let mut input = String::new();
            while size < BATCH
                && let Some((name, blob)) = entries.next()
            {
                if links_only && blob.mode != LINK {
                    continue;
                }
                batch.push((name, blob));
                input.push_str(&blob.oid);
                input.push('\n');
                size += blob.size + 128;
            }
            if batch.is_empty() {
                break;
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

/// Git stores the link's raw target bytes in a blob. Inspect and stamp
/// those bytes through the held parent, never opening the target.
#[allow(
    clippy::unnecessary_cast,
    reason = "device and time fields differ between macOS and Linux"
)]
fn inspect_link(
    dir: &std::os::fd::OwnedFd,
    name: &str,
    path: &str,
    tree: &Tree,
    cutoff: u64,
    root: Option<&Path>,
) -> io::Result<Entry> {
    let stamp = || -> io::Result<Entry> {
        let m = statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(m.st_mode) != FileType::Symlink || m.st_nlink != 1 {
            return Err(changed());
        }
        let time = std::time::Duration::new(
            m.st_mtime.try_into().map_err(|_| changed())?,
            m.st_mtime_nsec.try_into().map_err(|_| changed())?,
        );
        if time.as_millis() >= u128::from(cutoff) {
            return Err(changed());
        }
        let modified = SystemTime::UNIX_EPOCH
            .checked_add(time)
            .ok_or_else(changed)?;
        Ok(Entry {
            device: m.st_dev as u64,
            inode: m.st_ino,
            allocated: (m.st_blocks as u64).saturating_mul(512),
            modified,
            changed: (m.st_ctime as i64, m.st_ctime_nsec as i64),
            digest: None,
        })
    };
    let mut entry = stamp()?;
    let target = readlinkat(dir, name, Vec::new())?;
    let bytes = target.to_bytes();
    if bytes.len() != tree.files[path].size
        || !tree.internal_link(
            path,
            std::str::from_utf8(bytes).map_err(|_| changed())?,
            root,
        )
        || stamp()? != entry
    {
        return Err(changed());
    }
    entry.digest = Some(Sha256::digest(bytes).into());
    Ok(entry)
}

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
    if tree.files.get(path).is_some_and(|blob| blob.mode == LINK) {
        return inspect_link(dir, name, path, tree, cutoff, None);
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
    let device = fstat(at::folder(root)?)?.st_dev;
    while let Some(relative) = pending.pop() {
        let dir = at::folder(&root.join(&relative))?;
        if fstat(&dir)?.st_dev != device {
            return Err(changed());
        }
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
            if statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW)?.st_dev != device {
                return Err(changed());
            }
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

/// Git removes a registered checkout itself. Only links need this
/// additional proof, without making Git follow them to hash a target.
pub(in crate::disk) struct Links {
    tree: Tree,
    root: PathBuf,
    seen: Snapshot,
    cutoff: u64,
}

impl Links {
    fn snapshot(&self) -> io::Result<Snapshot> {
        let mut links = Snapshot::new();
        let device = fstat(at::folder(&self.root)?)?.st_dev;
        for (path, blob) in &self.tree.files {
            if blob.mode != LINK {
                continue;
            }
            let full = self.root.join(path);
            let (parent, name) = location(&full)?;
            let dir = at::folder(parent)?;
            if fstat(&dir)?.st_dev != device {
                return Err(changed());
            }
            let entry = inspect_link(&dir, name, path, &self.tree, self.cutoff, Some(&self.root))?;
            links.insert(path.clone(), entry);
        }
        Ok(links)
    }

    pub(super) async fn unchanged(self) -> Result<bool> {
        blocking(move || self.snapshot().is_ok_and(|current| current == self.seen)).await
    }
}

pub(in crate::disk) async fn tracked_links(
    git: &Git,
    id: &super::Identity,
    cutoff: u64,
) -> Result<Option<Links>> {
    let Some(tree) = committed(git, &id.primary, &id.head).await? else {
        return Ok(None);
    };
    let mut links = Links {
        tree,
        root: PathBuf::from(&id.path),
        seen: Snapshot::new(),
        cutoff,
    };
    let Some(links) = blocking(move || {
        links.seen = links.snapshot().ok()?;
        Some(links)
    })
    .await?
    else {
        return Ok(None);
    };
    Ok(links
        .tree
        .matches(git, &id.primary, &links.seen, true)
        .await?
        .then_some(links))
}

async fn committed(git: &Git, repo: &str, tip: &str) -> Result<Option<Tree>> {
    let output = git
        .capped(
            repo,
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
    blocking(move || Tree::parse(&output.stdout)).await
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
    let Some(tree) = committed(git, &orphan.primary, tip).await? else {
        return Ok(None);
    };
    let root = PathBuf::from(&orphan.path);
    let scope = git.scope().clone();
    let verified = blocking(move || {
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
            .matches(git, &orphan.primary, &verified.seen, false)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{repo_at, run::test_support::git, sh, worktree::unregistered};
    use crate::paths;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn orphan(home: &Path, to: &str) -> Orphan {
        let repo = home.join("repo");
        repo_at(&repo);
        fs::create_dir_all(repo.join(".momo/rules")).unwrap();
        fs::write(repo.join(".momo/rules/file"), "original").unwrap();
        fs::create_dir(repo.join(".agents")).unwrap();
        symlink(to, repo.join(".agents/rules")).unwrap();
        sh(&repo, &["add", "-A"]);
        sh(&repo, &["commit", "-qm", "tracked link"]);
        let project = paths::workspaces_root(home).join("repo");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join(paths::REPO_MARK), repo.to_str().unwrap()).unwrap();
        let tree = project.join("agent-clean");
        sh(
            &repo,
            &[
                "worktree",
                "add",
                "-qb",
                "momo/agent/agent-clean",
                tree.to_str().unwrap(),
            ],
        );
        fs::rename(
            repo.join(".git/worktrees/agent-clean"),
            home.join("held-admin"),
        )
        .unwrap();
        unregistered::candidates(home).pop().unwrap().unwrap()
    }

    #[tokio::test]
    async fn clean_orphan_accepts_only_the_exact_committed_internal_link() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let tree = orphan(&home, "../.momo/rules");
        let git = git();
        let tip = tree.tip(&git).await.unwrap().unwrap();
        let check = async || verify(&git, &tree, &tip, u64::MAX).await.unwrap();
        let root = Path::new(&tree.path);
        let extra = root.join("alias");
        symlink(".momo/rules", &extra).unwrap();
        assert!(check().await.is_none(), "untracked link");
        fs::remove_file(extra).unwrap();
        let link = root.join(".agents/rules");
        fs::remove_file(&link).unwrap();
        symlink("../.momo/rules/file", &link).unwrap();
        assert!(check().await.is_none(), "different internal target");
        fs::remove_file(&link).unwrap();
        symlink("../.momo/rules", &link).unwrap();
        let held = check()
            .await
            .expect("tracked directory link")
            .hold()
            .unwrap();
        let moved = held.path().join(".agents/rules");
        fs::rename(&moved, home.join("old-link")).unwrap();
        symlink("../.momo/rules", &moved).unwrap();
        assert!(
            held.recheck(git.scope()).await.unwrap().is_none(),
            "replacement"
        );
        assert!(link.is_symlink());
        let held = check().await.unwrap().hold().unwrap();
        let held = held.recheck(git.scope()).await.unwrap().unwrap();
        held.remove(git.scope()).await.unwrap();
        assert!(!root.exists());
        assert_eq!(
            fs::read_to_string(home.join("repo/.agents/rules/file")).unwrap(),
            "original"
        );
    }

    #[tokio::test]
    async fn clean_orphan_rejects_unsafe_even_committed_links() {
        for target in [
            "/",
            "../../outside",
            ".",
            "../.git",
            "../missing",
            "rules",
            "rules/file",
            "../.momo/rules/file/..",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let home = temp.path().canonicalize().unwrap();
            let tree = orphan(&home, target);
            let git = git();
            let tip = tree.tip(&git).await.unwrap().unwrap();
            assert!(
                verify(&git, &tree, &tip, u64::MAX).await.unwrap().is_none(),
                "{target}"
            );
            assert!(Path::new(&tree.path).join(".agents/rules").is_symlink());
        }
    }
}
