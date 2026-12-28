//! Disk care can inspect a worker whose admin directory disappeared. No
//! command here repairs Git metadata, rewrites an index or follows a link
//! from the workspace into another folder.
use super::{Fault, Git, disk, parse, real, workspace_owner, workspace_root};
use crate::paths;
use std::io::ErrorKind;
use std::path::Path;

/// A possible orphan. Until the caller has checked a local creation record
/// (when the pointer is absent), the branch tip and Git's worktree list,
/// this is never permission to reclaim anything.
#[derive(PartialEq)]
pub struct Orphan {
    pub primary: String,
    pub path: String,
    pub branch: String,
    pub pointer: bool,
    identities: [String; 4],
}

pub(super) fn missing(path: &Path) -> bool {
    matches!(path.symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound)
}

fn old(path: &Path, cutoff: u64) -> bool {
    path.symlink_metadata().is_ok_and(|m| {
        !disk::linked(&m) && m.modified().is_ok() && disk::mtime_ms(&m) < cutoff as f64
    })
}

impl Orphan {
    fn inspect(home: &Path, folder: &Path) -> Option<Self> {
        Self::inspect_at(home, folder, folder)
    }

    fn inspect_at(home: &Path, original: &Path, folder: &Path) -> Option<Self> {
        let project = folder.parent()?;
        if original.parent()? != project || project.parent()? != workspace_root(home)? {
            return None;
        }
        let primary = workspace_owner(project).ok()?;
        let repo = Path::new(&primary);
        let common = repo.join(".git");
        let name = original.file_name()?.to_str()?;
        if !parse::valid_ref_name(name)
            || name.contains('/')
            || !paths::same_folder(repo, Path::new(&real(&primary).ok()?))
        {
            return None;
        }
        let identities = [
            disk::directory_identity(project).ok()?,
            disk::directory_identity(folder).ok()?,
            disk::directory_identity(repo).ok()?,
            disk::directory_identity(&common).ok()?,
        ];
        let worktrees = common.join("worktrees");
        let admin = worktrees.join(name);
        if (!missing(&worktrees) && !super::directory(&worktrees)) || !missing(&admin) {
            return None;
        }
        let git = folder.join(".git");
        let pointer = !missing(&git);
        if pointer {
            let meta = git.symlink_metadata().ok()?;
            if !meta.is_file() || disk::linked(&meta) || meta.len() > 32768 {
                return None;
            }
            let text = std::fs::read_to_string(&git).ok()?;
            let target = text
                .strip_prefix("gitdir: ")?
                .trim_end_matches(['\r', '\n']);
            if Path::new(target) != admin {
                return None;
            }
        }
        Some(Self {
            primary,
            path: original.to_str()?.to_owned(),
            branch: format!("momo/agent/{name}"),
            pointer,
            identities,
        })
    }

    pub fn unchanged(&self, home: &Path) -> bool {
        Self::inspect(home, Path::new(&self.path)).as_ref() == Some(self)
    }

    #[cfg(unix)]
    pub fn moved(&self, home: &Path, to: &Path) -> bool {
        let original = Path::new(&self.path);
        missing(original) && Self::inspect_at(home, original, to).as_ref() == Some(self)
    }

    pub fn idle(&self, cutoff: u64) -> bool {
        let folder = Path::new(&self.path);
        old(folder, cutoff) && (!self.pointer || old(&folder.join(".git"), cutoff))
    }

    /// A final non-recursive rmdir. Pin the parent on Unix, so a
    /// replacement symlink cannot redirect the removal.
    pub fn remove_empty(&self, home: &Path) -> std::io::Result<bool> {
        let folder = Path::new(&self.path);
        #[cfg(unix)]
        {
            use rustix::fs::{AtFlags, Mode, OFlags, open, openat, unlinkat};
            let Some((project, name)) = folder.parent().zip(folder.file_name()) else {
                return Ok(false);
            };
            let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::RDONLY;
            let parent = open(project, flags, Mode::empty())?;
            let leaf = std::fs::File::from(openat(&parent, name, flags, Mode::empty())?);
            if !self.unchanged(home)
                || !disk::same_entry(
                    &leaf.metadata()?,
                    &folder.symlink_metadata()?,
                    &self.path,
                    &self.path,
                )
            {
                return Ok(false);
            }
            unlinkat(&parent, name, AtFlags::REMOVEDIR)?;
        }
        #[cfg(not(unix))]
        {
            if !self.unchanged(home) {
                return Ok(false);
            }
            std::fs::remove_dir(folder)?;
        }
        Ok(true)
    }

    /// Git still has a direct, unchecked-out branch and does not name
    /// this folder under any branch (including a detached HEAD).
    pub async fn tip(&self, git: &Git) -> Result<Option<String>, Fault> {
        if crate::disk::in_progress(git, &self.primary)
            .await?
            .is_some()
        {
            return Ok(None);
        }
        let listing = git
            .raw(&self.primary, &["worktree", "list", "--porcelain", "-z"])
            .await?;
        if listing.code != 0 || listing.truncated || !listing.stderr.is_empty() {
            return Ok(None);
        }
        let Ok(text) = std::str::from_utf8(&listing.stdout) else {
            return Ok(None);
        };
        let roots = parse::worktree_paths(text);
        if roots.first() != Some(&self.primary.as_str())
            || roots.iter().any(|root| {
                let checkout = Path::new(&self.path);
                paths::same_folder(Path::new(root), checkout)
                    || real(root).is_ok_and(|path| paths::same_folder(Path::new(&path), checkout))
            })
        {
            return Ok(None);
        }
        let reference = format!("refs/heads/{}", self.branch);
        let info = git.raw(&self.primary, &["--no-replace-objects", "for-each-ref",
            "--format=%(refname)%00%(objecttype)%00%(objectname)%00%(symref)%00%(worktreepath)", &reference]).await?;
        if info.code != 0 || info.truncated || !info.stderr.is_empty() {
            return Ok(None);
        }
        let text = info.text();
        let tip = text
            .trim()
            .strip_prefix(&format!("{reference}\0commit\0"))
            .and_then(|s| s.strip_suffix("\0\0"))
            .filter(|oid| {
                matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| b.is_ascii_hexdigit())
            });
        Ok(tip.map(str::to_owned))
    }
}

pub fn candidates(home: &Path) -> Vec<Result<Orphan, &'static str>> {
    let Some(root) = workspace_root(home) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let Ok(projects) = std::fs::read_dir(root) else {
        return vec![Err("workspace_unreadable")];
    };
    for project in projects {
        let Ok(project) = project else {
            found.push(Err("workspace_unreadable"));
            continue;
        };
        let project = project.path();
        let Ok(owner) = workspace_owner(&project) else {
            found.push(Err("workspace_unverified"));
            continue;
        };
        let Ok(entries) = std::fs::read_dir(&project) else {
            found.push(Err("workspace_unreadable"));
            continue;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                found.push(Err("workspace_unreadable"));
                continue;
            };
            if entry.file_type().is_ok_and(|kind| kind.is_file()) {
                continue;
            }
            let path = entry.path();
            // Registered checkouts are handled by the ordinary sweeps.
            let common = Path::new(&owner).join(".git");
            let admins = common.join("worktrees");
            let admin = admins.join(entry.file_name());
            if super::directory(&common) && super::directory(&admins) && super::directory(&admin) {
                if !super::directory(&path)
                    || [path.join(".git"), admin.join("gitdir"), admin.join("HEAD")]
                        .iter()
                        .any(|file| {
                            !file
                                .symlink_metadata()
                                .is_ok_and(|m| m.is_file() && !disk::linked(&m))
                        })
                {
                    found.push(Err("orphan_admin_unverified"));
                }
                continue;
            }
            found.push(Orphan::inspect(home, &path).ok_or("orphan_unverified"));
        }
    }
    found
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::git::{repo_at, run::test_support::git, sh};
    use std::fs;

    #[tokio::test]
    async fn unregistered_worker_needs_the_exact_stale_pointer_and_direct_branch() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().canonicalize().unwrap();
        let repo = home.join("repo");
        repo_at(&repo);
        let project = paths::workspaces_root(&home).join("repo");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join(paths::REPO_MARK), repo.to_str().unwrap()).unwrap();
        let path = project.join("agent-test");
        let branch = "momo/agent/agent-test";
        sh(
            &repo,
            &["worktree", "add", "-qb", branch, path.to_str().unwrap()],
        );
        let expected = sh(&path, &["rev-parse", "HEAD"]);
        assert!(candidates(&home).is_empty());
        let admin = repo.join(".git/worktrees/agent-test");
        fs::rename(&admin, home.join("held")).unwrap();
        let mut candidates = candidates(&home);
        let tree = candidates.pop().expect("worker not found").unwrap();
        let git = git();
        assert_eq!(tree.tip(&git).await.unwrap(), Some(expected));
        fs::rename(home.join("held"), &admin).unwrap();
        assert!(!tree.unchanged(&home));
        assert!(tree.tip(&git).await.unwrap().is_none());
        fs::rename(&admin, home.join("held")).unwrap();
        fs::write(
            path.join(".git"),
            "gitdir: /unrelated/worktrees/agent-test\n",
        )
        .unwrap();
        assert!(!tree.unchanged(&home));
    }
}
