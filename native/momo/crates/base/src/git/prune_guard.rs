//! `git worktree prune` never drops another system's worktree (Orca's worktree prune guard,
//! `src/main/git/worktrees/removal/worktree-prune-guard.ts` at d75eb51c, MIT; adapted). Windows git cannot resolve a
//! worktree WSL's git made (its `gitdir` is a POSIX path) and WSL's git cannot resolve a Windows one (`C:/…`,
//! `//server/share/…`): to the other, each looks gone, and a prune would delete its admin entry, leaving a worktree
//! git no longer knows. Around a prune, every such entry that is not locked already is locked with
//! `PRUNE_GUARD_LOCK_REASON`; afterwards exactly those locks go, so a person's own lock is never touched. One guarded
//! prune per repository at a time: an overlapping one would outlive the other's unlock. A relative `gitdir`
//! (`worktree.useRelativePaths`) resolves for both and is left alone.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use super::run::Git;

/// Marks only the locks this module writes.
pub const PRUNE_GUARD_LOCK_REASON: &str =
    "momo: held while git worktree prune runs from the other system (Windows or WSL)";

static REPOS: LazyLock<Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(Mutex::default);

/// A `gitdir` this system's git cannot resolve because the other system wrote it.
pub fn foreign(gitdir: &str, windows: bool) -> bool {
    let gitdir = gitdir.trim();
    if windows {
        // A POSIX absolute path; `//server/share` is a Windows UNC path.
        gitdir.starts_with('/') && !gitdir.starts_with("//")
    } else {
        let bytes = gitdir.as_bytes();
        (bytes.len() > 2
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'/' | b'\\'))
            || gitdir.starts_with("//")
            || gitdir.starts_with("\\\\")
    }
}

/// Locks every foreign entry under `<common>/worktrees` that no lock holds; answers the lock files it wrote. None (and
/// nothing left locked) when an entry cannot be read or a lock cannot be written: the prune must not run then, since
/// an entry it could not protect may be another system's worktree.
pub fn lock_foreign(common: &Path, windows: bool) -> Option<Vec<PathBuf>> {
    let mut written = Vec::new();
    let entries = match std::fs::read_dir(common.join("worktrees")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(written),
        Err(_) => return None,
    };
    for entry in entries {
        let Ok(entry) = entry else {
            unlock(&written);
            return None;
        };
        let admin = entry.path();
        let lock = admin.join("locked");
        if std::fs::symlink_metadata(&lock).is_ok() {
            continue;
        }
        let Ok(gitdir) = std::fs::read_to_string(admin.join("gitdir")) else {
            unlock(&written);
            return None;
        };
        if foreign(&gitdir, windows) {
            if std::fs::write(&lock, PRUNE_GUARD_LOCK_REASON).is_err() {
                unlock(&written);
                return None;
            }
            written.push(lock);
        }
    }
    Some(written)
}

/// Removes the locks `lock_foreign` wrote, each only while it still holds its reason.
pub fn unlock(written: &[PathBuf]) {
    for lock in written {
        if std::fs::read_to_string(lock).is_ok_and(|text| text.trim() == PRUNE_GUARD_LOCK_REASON) {
            let _ = std::fs::remove_file(lock);
        }
    }
}

/// Runs `prune` (a `git worktree prune` of the repository at `cwd`) with the other system's entries locked. None, and
/// no prune, when the guard could not be set (the common dir unknown, an entry unreadable, a lock not written).
pub async fn guarded<T>(git: &Git, cwd: &str, prune: impl Future<Output = T>) -> Option<T> {
    let common = git
        .text(
            cwd,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .await
        .ok()
        .map(|text| PathBuf::from(text.trim()));
    let common = common?;
    let gate = Arc::clone(
        REPOS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(common.clone())
            .or_default(),
    );
    let _held = gate.lock().await;
    let written = lock_foreign(&common, cfg!(windows))?;
    let result = prune.await;
    unlock(&written);
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::run::test_support::git;
    use std::process::Command;

    #[test]
    fn tells_the_other_system_s_paths() {
        assert!(foreign("/home/me/repo-wt/a/.git", true));
        assert!(!foreign("//server/share/repo/.git", true));
        assert!(!foreign("C:/work/wt/.git", true));
        assert!(!foreign("../wt/.git", true));
        assert!(foreign("C:/work/wt/.git", false));
        assert!(foreign("D:\\work\\wt\\.git", false));
        assert!(foreign("//server/share/wt/.git", false));
        assert!(!foreign("/home/me/wt/.git", false));
        assert!(!foreign("../wt/.git", false));
    }

    #[tokio::test]
    async fn keeps_the_other_system_s_entry_through_a_prune_and_never_unlocks_a_person_s_lock() {
        let root = std::env::temp_dir().join(format!("momo-prune-guard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .args(args)
                    .current_dir(&repo)
                    .env("GIT_AUTHOR_NAME", "t")
                    .env("GIT_AUTHOR_EMAIL", "t@t")
                    .env("GIT_COMMITTER_NAME", "t")
                    .env("GIT_COMMITTER_EMAIL", "t@t")
                    .status()
                    .unwrap()
                    .success()
            );
        };
        run(&["init", "-q", "-b", "main"]);
        // git's own background maintenance after a commit (`maintenance run --auto`, whose `worktree-prune` task runs
        // `git worktree prune`) would prune the entries made below before the guard locks them: it is not Momo's prune.
        run(&["config", "maintenance.auto", "false"]);
        run(&["config", "gc.auto", "0"]);
        run(&["commit", "-q", "--allow-empty", "-m", "base"]);
        let admin = repo.join(".git").join("worktrees");
        // The other system's worktree, which this git cannot resolve.
        let other = if cfg!(windows) {
            "/home/me/repo-wt/other/.git"
        } else {
            "C:/Users/me/repo-wt/other/.git"
        };
        let make = |name: &str, gitdir: &str| {
            let dir = admin.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("gitdir"), format!("{gitdir}\n")).unwrap();
            std::fs::write(dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
            std::fs::write(dir.join("commondir"), "../..\n").unwrap();
        };
        make("other", other);
        // This system's worktree whose folder is gone: a prune takes it.
        let gone = root.join("gone").join(".git");
        make("gone", &gone.to_string_lossy().replace('\\', "/"));
        // A person's own lock on another foreign entry stays theirs.
        make("mine", other);
        std::fs::write(admin.join("mine").join("locked"), "my reason").unwrap();

        let git = git();
        let cwd = repo.to_string_lossy().into_owned();
        let other_lock = admin.join("other").join("locked");
        let (locked, pruned) = guarded(&git, &cwd, async {
            let locked = other_lock.exists();
            (locked, git.raw(&cwd, &["worktree", "prune", "-v"]).await)
        })
        .await
        .expect("the guard was set");
        let pruned = pruned.unwrap();
        assert!(
            locked,
            "the guard did not lock the other system's entry before the prune"
        );
        assert!(
            admin.join("other").exists(),
            "the other system's entry was pruned: {} {}",
            pruned.text(),
            pruned.stderr
        );
        assert!(
            !admin.join("other").join("locked").exists(),
            "the guard's lock stayed"
        );
        assert!(
            !admin.join("gone").exists(),
            "this system's stale entry was kept"
        );
        assert_eq!(
            std::fs::read_to_string(admin.join("mine").join("locked")).unwrap(),
            "my reason"
        );
        // Review row 29: an entry whose gitdir cannot be read means the guard cannot be set, so no prune runs and the
        // other system's entry stays.
        make("other2", other);
        make("unreadable", other);
        std::fs::remove_file(admin.join("unreadable").join("gitdir")).unwrap();
        assert!(
            guarded(&git, &cwd, git.raw(&cwd, &["worktree", "prune"]))
                .await
                .is_none()
        );
        assert!(admin.join("other2").exists() && !admin.join("other2").join("locked").exists());
        std::fs::remove_dir_all(&root).ok();
    }
}
