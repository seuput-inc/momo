//! Removing a workspace for real (Orca's workspace removal, `src/main/runtime/workspaces/removal/*` and
//! `src/main/workspaces/cleanup/workspace-cleanup-removal-step.ts` at d75eb51c, MIT; adapted): the linked worktree's
//! folder is deleted and git forgets it; a merged branch goes with it when the caller proved it merged, an unmerged
//! branch always stays. Nothing is saved: a removed workspace cannot be brought back (the owner's rule, 1 Dec 2026).
//! Momo's save and archive (`saves.rs`, `saved.rs`) stay their own explicit action and are never touched here.
//!
//! Never half a workspace. The folder is first renamed beside itself (`.<name>.momo-deleting-<ms>`: one rename on one
//! volume, so it either happens or not), then its admin entry under `<common>/worktrees` goes (git no longer lists
//! it), then the renamed folder is deleted. Each removal is written to a ledger before the rename and taken off it
//! after; `disk.finishRemovals` (at every start and before every cleanup run) finishes any the app ended in the middle
//! of: a removal that renamed nothing is dropped, one that renamed is completed. So a crash leaves the workspace
//! either whole and listed, or gone and unlisted; a renamed folder is never a workspace git lists.
//!
//! Unless the person approved a forced removal, `git status` must be empty right before the rename (git's own
//! dirty-checkout refusal, which Orca keeps as the last guard).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::tree::{live, remove, write_atomic};
use crate::git::read::blocking;
use crate::git::run::Git;
use crate::run::Runner;
use crate::server::{Call, Fault, Registry, Reply, Scope};

const DELETING: &str = ".momo-deleting-";
/// Branch names never deleted with a workspace, whatever proved them merged.
const BASE_NAMES: [&str; 5] = ["main", "master", "dev", "develop", "trunk"];
/// Branches an earlier Momo's disk care saved work to: the person's to restore or delete, never a cleanup's.
const SAVED_PREFIXES: [&str; 2] = ["momo/saved/", "omp/saved/"];

/// One removal in flight, as the ledger keeps it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub path: String,
    pub trash: String,
    pub admin: String,
    pub primary: String,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub delete_branch: bool,
}

#[derive(Serialize, Deserialize, Default)]
struct Ledger {
    pending: Vec<Pending>,
}

fn read_ledger(file: &Path) -> Ledger {
    std::fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn write_ledger(file: &Path, ledger: &Ledger, scope: &Scope) -> Result<(), Fault> {
    let bytes = serde_json::to_vec(ledger).map_err(|e| Fault::new("internal", e.to_string()))?;
    write_atomic(file, &bytes, 0o600, 0o700, scope).map(|_| ())
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Removed {
    pub path: String,
    pub branch: Option<String>,
    pub branch_deleted: bool,
}

/// The worktree's admin folder (`<common>/worktrees/<name>`); a main checkout has none.
async fn admin_of(git: &Git, path: &str) -> Result<PathBuf, Fault> {
    let text = git
        .text(
            path,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-dir",
                "--git-common-dir",
            ],
        )
        .await?;
    let mut lines = text.lines().map(str::trim);
    let (Some(dir), Some(common)) = (lines.next(), lines.next()) else {
        return Err(Fault::new(
            "not_worktree",
            format!("{path} is not a git worktree"),
        ));
    };
    if Path::new(dir) == Path::new(common) {
        return Err(Fault::new(
            "main_worktree",
            format!("{path} is a main checkout"),
        ));
    }
    Ok(PathBuf::from(dir))
}

/// Deletes the branch when asked and it is no base branch and not the main checkout's own.
async fn drop_branch(git: &Git, primary: &str, branch: &str) -> bool {
    if BASE_NAMES.contains(&branch)
        || SAVED_PREFIXES
            .iter()
            .any(|prefix| branch.starts_with(prefix))
    {
        return false;
    }
    let head = git
        .text(primary, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .await
        .unwrap_or_default();
    if head.trim() == branch {
        return false;
    }
    git.raw(primary, &["branch", "-D", "--", branch])
        .await
        .is_ok_and(|output| output.code == 0)
}

/// The rename and the unregistering: after it the workspace is gone from git and from its folder's place.
fn take_away(pending: &Pending, scope: &Scope) -> Result<(), Fault> {
    live(scope)?;
    std::fs::rename(&pending.path, &pending.trash).map_err(|error| {
        Fault::new(
            "busy",
            format!(
                "{} could not be moved aside (a program may hold it): {error}",
                pending.path
            ),
        )
    })?;
    if let Err(error) = std::fs::remove_dir_all(&pending.admin)
        && Path::new(&pending.admin).exists()
    {
        // Put it back whole rather than leave a folder git still lists under another name.
        let _ = std::fs::rename(&pending.trash, &pending.path);
        return Err(Fault::new(
            "io",
            format!("git's entry could not be removed: {error}"),
        ));
    }
    Ok(())
}

/// Removes one workspace; see the module's documentation for the order.
#[allow(clippy::too_many_arguments)]
pub async fn remove_workspace(
    git: &Git,
    ledger: &Path,
    path: &str,
    primary: &str,
    branch: Option<String>,
    delete_branch: bool,
    force: bool,
    scope: &Scope,
) -> Result<Removed, Fault> {
    let admin = admin_of(git, path).await?;
    if !force {
        let status = git
            .text(path, &["status", "--porcelain", "--untracked-files=all"])
            .await?;
        if !status.trim().is_empty() {
            return Err(Fault::new(
                "dirty",
                format!("{path} holds uncommitted or untracked files"),
            ));
        }
    }
    let folder = Path::new(path);
    let name = folder
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let trash = folder
        .with_file_name(format!(".{name}{DELETING}{}", crate::clock::now_ms()))
        .to_string_lossy()
        .into_owned();
    let pending = Pending {
        path: path.to_owned(),
        trash,
        admin: admin.to_string_lossy().into_owned(),
        primary: primary.to_owned(),
        branch: branch.clone(),
        delete_branch,
    };
    let ledger_file = ledger.to_owned();
    let scope_for_disk = scope.clone();
    let step = pending.clone();
    blocking(move || {
        let mut kept = read_ledger(&ledger_file);
        kept.pending.push(step.clone());
        write_ledger(&ledger_file, &kept, &scope_for_disk)?;
        if let Err(fault) = take_away(&step, &scope_for_disk) {
            let mut kept = read_ledger(&ledger_file);
            kept.pending.retain(|entry| *entry != step);
            let _ = write_ledger(&ledger_file, &kept, &Scope::detached());
            return Err(fault);
        }
        Ok(())
    })
    .await??;
    let finished = finish_one(git, ledger, &pending).await;
    Ok(Removed {
        path: path.to_owned(),
        branch,
        branch_deleted: finished,
    })
}

/// What is left of a removal once its folder was moved aside: the folder deleted, the branch when asked, the ledger
/// entry dropped. Answers whether the branch went.
async fn finish_one(git: &Git, ledger: &Path, pending: &Pending) -> bool {
    let trash = PathBuf::from(&pending.trash);
    let admin = PathBuf::from(&pending.admin);
    let _ = blocking(move || {
        let _ = std::fs::remove_dir_all(&admin);
        remove(&trash, true, &Scope::detached())
    })
    .await;
    let branch_deleted = match (&pending.branch, pending.delete_branch) {
        (Some(branch), true) => drop_branch(git, &pending.primary, branch).await,
        _ => false,
    };
    let ledger_file = ledger.to_owned();
    let done = pending.clone();
    let _ = blocking(move || {
        let mut kept = read_ledger(&ledger_file);
        kept.pending.retain(|entry| *entry != done);
        write_ledger(&ledger_file, &kept, &Scope::detached())
    })
    .await;
    branch_deleted
}

/// Finishes what an ended app left half done: a removal that moved its folder aside is completed; one that did not is
/// dropped (its workspace is whole). Answers how many were completed.
pub async fn finish_removals(git: &Git, ledger: &Path) -> usize {
    let pending = read_ledger(ledger).pending;
    let mut completed = 0;
    for entry in pending {
        let moved = Path::new(&entry.trash).exists() || !Path::new(&entry.path).exists();
        if moved {
            finish_one(git, ledger, &entry).await;
            completed += 1;
        } else {
            let ledger_file = ledger.to_owned();
            let _ = blocking(move || {
                let mut kept = read_ledger(&ledger_file);
                kept.pending.retain(|kept| *kept != entry);
                write_ledger(&ledger_file, &kept, &Scope::detached())
            })
            .await;
        }
    }
    completed
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveParams {
    git: Runner,
    ledger: String,
    path: String,
    primary: String,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    delete_branch: bool,
    #[serde(default)]
    force: bool,
}

#[derive(Deserialize)]
struct FinishParams {
    git: Runner,
    ledger: String,
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("disk.removeWorkspace", |call| Box::pin(remove_call(call)));
    registry.add("disk.finishRemovals", |call| Box::pin(finish_call(call)));
}

async fn remove_call(call: Call) -> Result<Reply, Fault> {
    let params: RemoveParams = call.params()?;
    let git = Git::new(params.git, call.scope.clone());
    Reply::json(
        &remove_workspace(
            &git,
            Path::new(&params.ledger),
            &params.path,
            &params.primary,
            params.branch,
            params.delete_branch,
            params.force,
            &call.scope,
        )
        .await?,
    )
}

async fn finish_call(call: Call) -> Result<Reply, Fault> {
    let params: FinishParams = call.params()?;
    let git = Git::new(params.git, call.scope.clone());
    Reply::json(&finish_removals(&git, Path::new(&params.ledger)).await)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::git::run::tests::git;
    use std::process::Command;

    pub(crate) fn run(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// The real path, without Windows' verbatim-path prefix, which git refuses.
    pub(crate) fn real(path: &Path) -> PathBuf {
        let real = path.canonicalize().unwrap();
        let text = real.to_string_lossy();
        PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned())
    }

    /// A repository with a commit on `main` and a linked worktree on `branch` at `<root>/<name>`.
    pub(crate) fn repo_with(root: &Path, name: &str, branch: &str) -> (PathBuf, PathBuf) {
        let repo = root.join("repo");
        if !repo.exists() {
            std::fs::create_dir_all(&repo).unwrap();
            run(&repo, &["init", "-q", "-b", "main"]);
            run(&repo, &["config", "core.autocrlf", "false"]);
            std::fs::write(repo.join("a.txt"), "a\n").unwrap();
            run(&repo, &["add", "."]);
            run(&repo, &["commit", "-q", "-m", "base"]);
        }
        let path = root.join(name);
        run(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                path.to_str().unwrap(),
                "main",
            ],
        );
        (real(&repo), real(&path))
    }

    fn listed(repo: &Path) -> String {
        run(repo, &["worktree", "list", "--porcelain"])
    }

    fn temp(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("momo-removal-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        real(&root)
    }

    fn s(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    fn leftovers(root: &Path) -> Vec<String> {
        std::fs::read_dir(root)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(DELETING))
            .collect()
    }

    #[tokio::test]
    async fn deletes_the_folder_for_real_keeps_an_unmerged_branch_and_saves_nothing() {
        let root = temp("real");
        let (repo, wt) = repo_with(&root, "wt", "feature");
        let ledger = root.join("removals.json");
        let removed = remove_workspace(
            &git(),
            &ledger,
            &s(&wt),
            &s(&repo),
            Some("feature".into()),
            false,
            false,
            &Scope::detached(),
        )
        .await
        .unwrap();
        assert!(!wt.exists());
        assert!(!listed(&repo).contains(&s(&wt).replace('\\', "/")));
        assert!(!removed.branch_deleted);
        assert!(run(&repo, &["branch", "--list", "feature"]).contains("feature"));
        assert!(
            run(&repo, &["for-each-ref", "refs/heads/momo/saved"])
                .trim()
                .is_empty()
        );
        assert!(leftovers(&root).is_empty());
        assert!(read_ledger(&ledger).pending.is_empty());
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn deletes_a_merged_branch_when_asked_but_never_a_base_or_saved_branch() {
        let root = temp("merged");
        let (repo, wt) = repo_with(&root, "wt", "done");
        let ledger = root.join("removals.json");
        let removed = remove_workspace(
            &git(),
            &ledger,
            &s(&wt),
            &s(&repo),
            Some("done".into()),
            true,
            false,
            &Scope::detached(),
        )
        .await
        .unwrap();
        assert!(removed.branch_deleted);
        assert!(run(&repo, &["branch", "--list", "done"]).trim().is_empty());
        assert!(!drop_branch(&git(), &s(&repo), "main").await);
        // A branch an earlier Momo saved work to is never a cleanup's to delete.
        run(&repo, &["branch", "momo/saved/wt-2026-11-30"]);
        assert!(!drop_branch(&git(), &s(&repo), "momo/saved/wt-2026-11-30").await);
        assert!(
            !run(&repo, &["branch", "--list", "momo/saved/*"])
                .trim()
                .is_empty()
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn refuses_uncommitted_or_untracked_work_unless_forced_and_never_a_main_checkout() {
        let root = temp("dirty");
        let (repo, wt) = repo_with(&root, "wt", "busy");
        std::fs::write(wt.join("new.txt"), "untracked\n").unwrap();
        let ledger = root.join("removals.json");
        let fault = remove_workspace(
            &git(),
            &ledger,
            &s(&wt),
            &s(&repo),
            None,
            false,
            false,
            &Scope::detached(),
        )
        .await
        .unwrap_err();
        assert_eq!(fault.code, "dirty");
        assert!(wt.join("new.txt").exists());
        let main = remove_workspace(
            &git(),
            &ledger,
            &s(&repo),
            &s(&repo),
            None,
            false,
            true,
            &Scope::detached(),
        )
        .await
        .unwrap_err();
        assert_eq!(main.code, "main_worktree");
        assert!(repo.join("a.txt").exists());
        // The person approved it: forced, it goes.
        remove_workspace(
            &git(),
            &ledger,
            &s(&wt),
            &s(&repo),
            None,
            false,
            true,
            &Scope::detached(),
        )
        .await
        .unwrap();
        assert!(!wt.exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn a_removal_the_app_ended_in_the_middle_of_is_finished_or_dropped_never_half() {
        let root = temp("crash");
        let (repo, moved) = repo_with(&root, "moved", "a");
        let (_, untouched) = repo_with(&root, "untouched", "b");
        let ledger = root.join("removals.json");
        let admin = |path: &Path| {
            PathBuf::from(run(path, &["rev-parse", "--path-format=absolute", "--git-dir"]).trim())
        };
        // Ended right after the rename: the folder moved aside, git's entry still there.
        let moved_entry = Pending {
            path: s(&moved),
            trash: s(&root.join(format!(".moved{DELETING}1"))),
            admin: s(&admin(&moved)),
            primary: s(&repo),
            branch: Some("a".into()),
            delete_branch: false,
        };
        std::fs::rename(&moved, &moved_entry.trash).unwrap();
        // Ended before the rename: nothing moved.
        let untouched_entry = Pending {
            path: s(&untouched),
            trash: s(&root.join(format!(".untouched{DELETING}1"))),
            admin: s(&admin(&untouched)),
            primary: s(&repo),
            branch: Some("b".into()),
            delete_branch: false,
        };
        write_ledger(
            &ledger,
            &Ledger {
                pending: vec![moved_entry, untouched_entry],
            },
            &Scope::detached(),
        )
        .unwrap();
        assert_eq!(finish_removals(&git(), &ledger).await, 1);
        let list = listed(&repo).replace('\\', "/");
        assert!(!list.contains(&s(&moved).replace('\\', "/")), "{list}");
        assert!(list.contains(&s(&untouched).replace('\\', "/")), "{list}");
        assert!(untouched.join("a.txt").exists());
        assert!(leftovers(&root).is_empty());
        assert!(read_ledger(&ledger).pending.is_empty());
        std::fs::remove_dir_all(&root).ok();
    }
}
