//! Orphaned worktrees (was the git logic of `src/main/worktree-orphans.ts`): the linked worktrees Momo made
//! (`~/momo/workspaces/<repo>/<name>`, and an older Momo's `~/.omp/wt/gui-<name>-<hash7>`) that no open session uses,
//! each with what git says about its work, and the removal of one that holds nothing the user could lose. Main keeps
//! what is its own and passes it in: the real paths of both worktree folders (`Roots`), read on main's fenced files
//! under the repository lock; the folders open sessions use (`realFolder` of each); the removal claim, which states
//! are removable and the refusals' words. Nothing is saved before a removal: ignored files no other copy holds keep it.

use crate::relock::Relock;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};

use super::branches::{self, Removal, SafeRemoval, WorktreeRef};
use super::read::{blocking, primary_root, resolve};
use super::run::Git;
use crate::server::Fault;

/// How many independent checkout status reads may run together.
const INSPECT_CONCURRENCY: usize = 4;

/// The real paths of the folders Momo's worktrees are in; either may be missing (never made, unreadable).
#[derive(Deserialize, Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Roots {
    /// `~/momo/workspaces`: `<repo>/<name>` below it.
    pub workspaces: Option<String>,
    /// An older Momo's `~/.omp/wt`: `gui-<name>-<hash7>` below it.
    pub legacy: Option<String>,
}

/// Resolve the home first. Resolving a linked workspaces folder itself
/// would authorize its destination for automatic build cleanup.
pub async fn workspace_roots(home: &Path) -> Roots {
    let name = |path: PathBuf| path.to_string_lossy().into_owned();
    let Some(home) = crate::fs::disk::real(home).await else {
        return Roots::default();
    };
    Roots {
        workspaces: super::worktree::workspace_root(&home).map(name),
        legacy: super::worktree::real_workspace_root(crate::paths::legacy_worktrees_root(&home))
            .map(name),
    }
}

fn gui_name(name: &OsStr) -> bool {
    name.as_encoded_bytes()
        .starts_with(crate::paths::LEGACY_WORKTREE_PREFIX.as_bytes())
}

/// Whether the real folder `real` is one Momo made: `<workspaces>/<repo>/<name>`, or `gui-…` inside the legacy root.
fn momo_made(roots: &Roots, real: &str) -> bool {
    let in_workspace = roots.workspaces.as_deref().is_some_and(|workspaces| {
        Path::new(real)
            .parent()
            .and_then(Path::parent)
            .is_some_and(|repo_parent| {
                inside(workspaces, real)
                    && crate::paths::same_folder(repo_parent, Path::new(workspaces))
            })
    });
    in_workspace
        || roots.legacy.as_deref().is_some_and(|legacy| {
            inside(legacy, real) && Path::new(real).file_name().is_some_and(gui_name)
        })
}

/// Whether the worktree folder `folder` is one Momo made below `home` (`momo_made` on both real paths): what a
/// cleanup that knows only a session's folder may offer git's safe removal. A person's own linked worktree elsewhere,
/// and a folder or root that cannot be read, are not.
pub async fn momo_made_below(home: &Path, folder: &Path) -> bool {
    let Some(folder) = crate::fs::disk::real(folder).await else {
        return false;
    };
    momo_made(&workspace_roots(home).await, &folder.to_string_lossy())
}

// The old readdir checked names, not file types. An unreadable root contributed nothing.
fn visit_gui_entries(root: &str, mut visit: impl FnMut(OsString)) -> std::io::Result<()> {
    for entry in std::fs::read_dir(root)? {
        let name = entry?.file_name();
        if gui_name(&name) {
            visit(name);
        }
    }
    Ok(())
}

/// The worktree folders below `~/momo/workspaces`: every folder of every real repository folder in it.
fn workspace_entries(root: &str) -> Vec<PathBuf> {
    let folders = |at: &Path| -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(at) else {
            return Vec::new();
        };
        let mut found: Vec<PathBuf> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .collect();
        found.sort_unstable();
        found
    };
    folders(Path::new(root))
        .iter()
        .flat_map(|repo| folders(repo))
        .collect()
}

#[derive(Serialize)]
pub(super) struct Project {
    primary: String,
    real: String,
}

pub(super) async fn project(git: &Git, folder: &str) -> Result<Option<Project>, Fault> {
    let primary = match primary_root(git, folder).await {
        Ok(primary) if !primary.is_empty() => primary,
        Err(error) if error.code == "cancelled" => return Err(error),
        _ => return Ok(None),
    };
    blocking(move || {
        let real = super::worktree::real(&primary).unwrap_or_else(|_| primary.clone());
        Some(Project { primary, real })
    })
    .await
}

/// The main checkouts (real paths) of the repositories with a worktree folder Momo made: each repository folder of
/// `~/momo/workspaces` and each `gui-` folder of the legacy root, placed by git. A folder git cannot place holds
/// nothing a rule may judge.
pub(super) async fn repositories(git: &Git, roots: Roots) -> Result<Vec<String>, Fault> {
    let folders = blocking(move || {
        let mut folders: Vec<String> = Vec::new();
        if let Some(legacy) = &roots.legacy {
            let mut names = Vec::new();
            if visit_gui_entries(legacy, |name| names.push(name)).is_err() {
                names.clear();
            }
            // libuv's scandir sorts raw names on POSIX and keeps the system order on Windows.
            #[cfg(unix)]
            names.sort_unstable();
            folders.extend(
                names
                    .iter()
                    .map(|name| resolve(legacy, &name.to_string_lossy())),
            );
        }
        if let Some(workspaces) = &roots.workspaces {
            folders.extend(
                workspace_entries(workspaces)
                    .into_iter()
                    .map(|folder| folder.to_string_lossy().into_owned()),
            );
        }
        folders
            .into_iter()
            .map(|folder| {
                let root = crate::fs::linked_root(Path::new(&folder));
                (folder, root)
            })
            .collect::<Vec<_>>()
    })
    .await?;
    let mut repos = Vec::new();
    for (folder, root) in folders {
        // A .git pointer is only a hint. A previous Git read must have already
        // confirmed this exact primary, otherwise ask Git about the checkout.
        if root.as_ref().is_some_and(|root| repos.contains(root)) {
            continue;
        }
        if let Some(project) = project(git, &folder).await?
            && !repos.contains(&project.real)
        {
            repos.push(project.real);
        }
    }
    Ok(repos)
}

#[derive(Debug, PartialEq, Deserialize)]
pub(super) struct Listed {
    pub(super) path: String,
    branch: Option<String>,
    locked: bool,
}

/// `git worktree list --porcelain -z`: NUL-separated fields, a record per worktree starting at its `worktree` field.
pub(super) fn worktree_list(output: &str) -> Vec<Listed> {
    let mut records: Vec<Listed> = Vec::new();
    for field in output.split('\0') {
        if let Some(path) = field.strip_prefix("worktree ") {
            records.push(Listed {
                path: path.to_owned(),
                branch: None,
                locked: false,
            });
        } else if let Some(current) = records.last_mut() {
            if let Some(branch) = field.strip_prefix("branch ") {
                current.branch = Some(
                    branch
                        .strip_prefix("refs/heads/")
                        .unwrap_or(branch)
                        .to_owned(),
                );
            } else if field == "locked" || field.starts_with("locked ") {
                current.locked = true;
            }
        }
    }
    records
}

/// node's `isInside`: `child` is strictly inside `root` (both real paths), as `path.relative` reads it (on Windows
/// case-insensitively; a first part starting with `..` reads as outside).
pub(super) fn inside(root: &str, child: &str) -> bool {
    let (root, child) = if cfg!(windows) {
        (root.to_lowercase(), child.to_lowercase())
    } else {
        (root.to_owned(), child.to_owned())
    };
    Path::new(&child).strip_prefix(&root).is_ok_and(|rest| {
        let rest = rest.to_string_lossy();
        !rest.is_empty() && !rest.starts_with("..")
    })
}

#[derive(Serialize, Deserialize)]
pub struct Candidate {
    path: String,
    branch: Option<String>,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Candidates {
    candidates: Vec<Candidate>,
    /// Momo's worktrees an open session uses.
    in_use: Vec<String>,
}

/// The pressure pass must see the path as Git registered it. Resolving
/// it first could hide a symlink replacing a linked checkout.
pub async fn linked_build_folders(
    git: &Git,
    primary: &str,
) -> Result<Vec<(String, Option<String>)>, Fault> {
    let list = git
        .text(primary, &["worktree", "list", "--porcelain", "-z"])
        .await?;
    Ok(worktree_list(&list)
        .into_iter()
        .skip(1)
        .filter(|row| !row.locked)
        .map(|row| (row.path, row.branch))
        .collect())
}

/// Momo's linked worktrees of the repository at `primary`, unread (one `git worktree list`): not locked, a real
/// folder Momo made (`momo_made`: `<workspaces>/<repo>/<name>` or a legacy `gui-…`), `only` that one when asked, and
/// none an open folder is or is inside (those are `inUse`). Without `roots`, every linked worktree of the repository
/// wherever its folder is and whoever made it (disk care drops build output there and removes none); the main
/// checkout is never one.
pub async fn candidates(
    git: &Git,
    primary: &str,
    roots: Option<Roots>,
    open: Vec<String>,
    only: Option<String>,
    include_locked: bool,
) -> Result<Candidates, Fault> {
    let list = git
        .text(primary, &["worktree", "list", "--porcelain", "-z"])
        .await?;
    let linked: Vec<Listed> = worktree_list(&list).into_iter().skip(1).collect();
    blocking(move || {
        let mut found = Candidates::default();
        for entry in linked
            .into_iter()
            .filter(|entry| include_locked || !entry.locked)
        {
            let Ok(real) = super::worktree::real(&entry.path) else {
                continue;
            };
            let ours = roots.as_ref().is_none_or(|roots| momo_made(roots, &real));
            if !ours || only.as_ref().is_some_and(|only| *only != real) {
                continue;
            }
            if open
                .iter()
                .any(|folder| *folder == real || inside(&real, folder))
            {
                found.in_use.push(real);
                continue;
            }
            found.candidates.push(Candidate {
                path: real,
                branch: entry.branch,
            });
        }
        found
    })
    .await
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Landed,
    Untouched,
    Unlanded,
    Dirty,
}

/// What `classify` reads of one worktree.
#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct Facts {
    /// HEAD is detached: the worktree has no branch.
    detached: bool,
    /// Tracked changes plus untracked files.
    dirty_files: usize,
    /// The branch has a commit of its own (its tip differs from where it was created).
    has_work: bool,
    /// The HEAD's work is in the base's HEAD or upstream, by ancestry or by content.
    landed: bool,
    /// `landed` by content (squash merge, rebase, cherry-pick).
    squashed: bool,
    /// Commits of its own against the base (0 once landed).
    commits_ahead: u64,
}

#[derive(Deserialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Verdict {
    state: State,
    commits_ahead: u64,
    #[serde(default)]
    squashed: bool,
}

/// The state of an orphan, first matching row wins: dirty wins over every other state. A detached HEAD never counts
/// commits and has no creation point, so it is never `untouched`; `untouched` needs the base to hold the tip too, so
/// a branch whose reflog is gone (it then reads as no work) cannot hide unmerged commits.
fn classify(facts: &Facts) -> Verdict {
    let verdict = |state, commits_ahead| Verdict {
        state,
        commits_ahead,
        squashed: false,
    };
    if facts.dirty_files > 0 {
        verdict(
            State::Dirty,
            if facts.detached {
                0
            } else {
                facts.commits_ahead
            },
        )
    } else if facts.detached && !facts.landed {
        verdict(State::Unlanded, 0)
    } else if !facts.detached && !facts.has_work && facts.landed {
        verdict(State::Untouched, 0)
    } else if facts.landed {
        Verdict {
            state: State::Landed,
            commits_ahead: 0,
            squashed: facts.squashed,
        }
    } else {
        verdict(State::Unlanded, facts.commits_ahead)
    }
}

/// `RpcOrphanWorktree`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Orphan {
    path: String,
    branch: Option<String>,
    repo: String,
    state: State,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    squashed: bool,
    commits_ahead: u64,
    dirty_files: usize,
    modified_at: u64,
}

impl Orphan {
    pub(super) fn untouched(path: String, repo: String, branch: String) -> Self {
        Self {
            path,
            repo,
            branch: Some(branch),
            state: State::Untouched,
            squashed: false,
            commits_ahead: 0,
            dirty_files: 0,
            modified_at: crate::clock::wall_ms(),
        }
    }
}

async fn inspect_one(
    git: &Git,
    primary: &str,
    candidate: &Candidate,
    pass: &branches::OrphanPass,
) -> Result<Orphan, Fault> {
    let branch = candidate.branch.as_deref();
    let standing = pass.standing(git, &candidate.path, branch, primary).await?;
    let verdict = classify(&Facts {
        detached: branch.is_none(),
        dirty_files: standing.dirty_files,
        has_work: standing.has_work,
        landed: standing.landed,
        squashed: standing.squashed,
        commits_ahead: standing.commits_ahead,
    });
    Ok(Orphan {
        path: candidate.path.clone(),
        branch: candidate.branch.clone(),
        repo: primary.to_owned(),
        state: verdict.state,
        squashed: verdict.squashed,
        commits_ahead: verdict.commits_ahead,
        dirty_files: standing.dirty_files,
        modified_at: standing.committed * 1000,
    })
}

/// The shared work of `inspect`'s readers: the next candidate to read, what each read gave, whether one was
/// cancelled.
struct Pool<'a> {
    pass: branches::OrphanPass,
    candidates: &'a [Candidate],
    next: AtomicUsize,
    read: Mutex<Vec<Option<Orphan>>>,
    cancelled: AtomicBool,
}

async fn reader(git: &Git, primary: &str, pool: &Pool<'_>) {
    loop {
        let index = pool.next.fetch_add(1, Ordering::Relaxed);
        let Some(candidate) = pool.candidates.get(index) else {
            return;
        };
        match inspect_one(git, primary, candidate, &pool.pass).await {
            Ok(orphan) => {
                pool.read.relock()[index] = Some(orphan);
            }
            Err(fault) if fault.code == "cancelled" => {
                pool.cancelled.store(true, Ordering::Relaxed)
            }
            // A worktree git cannot read (a broken checkout) is left out: nothing about it is known to be safe.
            Err(_) => {}
        }
    }
}

/// Each candidate's state (`INSPECT_CONCURRENCY` read at once), newest commit first.
pub async fn inspect(
    git: &Git,
    primary: &str,
    candidates: &[Candidate],
) -> Result<Vec<Orphan>, Fault> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let names = candidates
        .iter()
        .filter_map(|c| c.branch.as_deref())
        .collect::<Vec<_>>();
    let pass = match branches::OrphanPass::read(git, primary, &names).await {
        Ok(pass) => pass,
        Err(e) if e.code == "cancelled" => return Err(e),
        Err(_) => return Ok(Vec::new()),
    };
    let pool = Pool {
        pass,
        candidates,
        next: AtomicUsize::new(0),
        read: Mutex::new(candidates.iter().map(|_| None).collect()),
        cancelled: AtomicBool::new(false),
    };
    const _: () = assert!(INSPECT_CONCURRENCY == 4, "one reader per join! arm");
    tokio::join!(
        reader(git, primary, &pool),
        reader(git, primary, &pool),
        reader(git, primary, &pool),
        reader(git, primary, &pool),
    );
    if pool.cancelled.load(Ordering::Relaxed) {
        return Err(Fault::cancelled());
    }
    let mut orphans: Vec<Orphan> = pool
        .read
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .into_iter()
        .flatten()
        .collect();
    orphans.sort_by_key(|orphan| std::cmp::Reverse(orphan.modified_at));
    Ok(orphans)
}

/// Removes the orphan at `path` of the repository at `primary`, never forced: a detached one when git lists it as
/// linked, one on a branch by `remove_safe` (landed and clean once more, the branch and its landed copy on `origin` at
/// the tip it judged unless `keep_branch`, and what became of that copy). None when it stayed.
pub async fn remove(
    git: &Git,
    primary: &str,
    path: &str,
    branch: Option<String>,
    keep_branch: bool,
    saved_dir: Option<&str>,
) -> Result<Option<SafeRemoval>, Fault> {
    match branch {
        None => Ok(branches::remove_linked(git, primary, path, None, saved_dir)
            .await?
            .map(|_| SafeRemoval {
                removal: Removal::Removed,
                remote: None,
            })),
        Some(branch) => {
            let worktree = WorktreeRef {
                path: path.to_owned(),
                branch,
                base_cwd: primary.to_owned(),
            };
            branches::remove_safe(git, &worktree, keep_branch, saved_dir).await
        }
    }
}

#[cfg(test)]
mod tests {

    /// Review row 14: the orphan list's removal is the one removal, so an old `momo/saved` or `omp/saved` branch an
    /// orphan sits on stays, and so does the worktree.
    #[tokio::test]
    async fn an_orphan_on_a_saved_branch_keeps_its_branch_and_its_folder() {
        use crate::disk::removal_tests_support::{real, repo_with, run};
        let root = std::env::temp_dir().join(format!("momo-orphan-saved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let root = real(&root);
        for branch in ["momo/saved/gui-a-2026-11-01", "omp/saved/gui-b"] {
            let name = branch.rsplit('/').next().unwrap();
            let (repo, wt) = repo_with(&root, name, branch);
            let removed = remove(
                &crate::git::run::test_support::git(),
                &repo.to_string_lossy(),
                &wt.to_string_lossy(),
                Some(branch.to_owned()),
                false,
                None,
            )
            .await
            .unwrap();
            assert!(removed.is_none(), "{branch}");
            assert!(wt.exists());
            assert!(
                !run(&repo, &["branch", "--list", branch]).trim().is_empty(),
                "{branch}"
            );
        }
        std::fs::remove_dir_all(&root).ok();
    }
    use super::*;
    use crate::git::branches::tests::captured;

    #[tokio::test]
    async fn orphan_scan_shares_repository_reflogs_and_checks_each_checkout_live() {
        use crate::git::{repo_at, run::test_support, sh};
        let temp = tempfile::tempdir().unwrap();
        let main = temp.path().join("base");
        repo_at(&main);
        let workspaces = temp.path().join("workspaces");
        let group = workspaces.join("base");
        std::fs::create_dir_all(&group).unwrap();
        for i in 0..24 {
            let branch = format!("momo/agent/{i}");
            let path = group.join(i.to_string());
            sh(
                &main,
                &["worktree", "add", "-qb", &branch, path.to_str().unwrap()],
            );
        }
        let landed = group.join("1");
        sh(&landed, &["commit", "-q", "--allow-empty", "-m", "own"]);
        sh(&main, &["merge", "-q", "--ff-only", "momo/agent/1"]);
        let trace = temp.path().join("trace.json");
        let mut runner = test_support::runner();
        runner.env.insert(
            "GIT_TRACE2_EVENT".into(),
            trace.to_string_lossy().into_owned(),
        );
        let git = Git::new(runner, crate::server::Scope::detached());
        let roots = Roots {
            workspaces: Some(super::super::worktree::real(workspaces.to_str().unwrap()).unwrap()),
            legacy: None,
        };
        let repos = repositories(&git, roots.clone()).await.unwrap();
        assert_eq!(repos.len(), 1);
        let primary = &repos[0];
        let list = candidates(&git, primary, Some(roots), vec![], None, false)
            .await
            .unwrap();
        let rows = inspect(&git, primary, &list.candidates).await.unwrap();
        assert_eq!(rows.len(), 24);
        for row in &rows {
            assert!(row.modified_at > 0);
            assert_eq!(
                row.state,
                if row.branch.as_deref() == Some("momo/agent/1") {
                    State::Landed
                } else {
                    State::Untouched
                }
            );
        }
        let trace = std::fs::read_to_string(trace).unwrap();
        let starts = trace
            .lines()
            .filter(|line| line.contains(r#""event":"start""#))
            .collect::<Vec<_>>();
        // One primary, one worktree list, four base refs, one merged listing and one reflog walk.
        assert_eq!(starts.len(), rows.len() + 8, "{starts:?}");
        assert_eq!(
            starts
                .iter()
                .filter(|line| line.contains(r#""status""#))
                .count(),
            rows.len()
        );
        std::fs::write(landed.join("untracked"), "new").unwrap();
        let rows = inspect(&git, primary, &list.candidates).await.unwrap();
        assert_eq!(
            rows.iter().filter(|row| row.state == State::Dirty).count(),
            1
        );
    }

    /// `worktree-orphans.test.ts`'s cases: a base with three commits of its own, patched.
    #[test]
    fn classifies_the_typescript_test_s_cases() {
        let base = serde_json::json!({
            "detached": false, "dirtyFiles": 0, "hasWork": true, "landed": false, "squashed": false, "commitsAhead": 3
        });
        let cases = [
            (
                "dirty wins over landed",
                serde_json::json!({ "dirtyFiles": 2, "landed": true, "commitsAhead": 0 }),
                (State::Dirty, 0, false),
            ),
            (
                "dirty keeps its own commits",
                serde_json::json!({ "dirtyFiles": 1 }),
                (State::Dirty, 3, false),
            ),
            (
                "no commit of its own and in the base is untouched",
                serde_json::json!({ "hasWork": false, "landed": true, "commitsAhead": 0 }),
                (State::Untouched, 0, false),
            ),
            (
                "no reflog but unmerged commits is unlanded, not untouched",
                serde_json::json!({ "hasWork": false }),
                (State::Unlanded, 3, false),
            ),
            (
                "landed by ancestry",
                serde_json::json!({ "landed": true, "commitsAhead": 0 }),
                (State::Landed, 0, false),
            ),
            (
                "landed by content says so",
                serde_json::json!({ "landed": true, "squashed": true, "commitsAhead": 0 }),
                (State::Landed, 0, true),
            ),
            (
                "commits nothing holds",
                serde_json::json!({}),
                (State::Unlanded, 3, false),
            ),
            (
                "detached outside the base never counts commits",
                serde_json::json!({ "detached": true, "hasWork": false }),
                (State::Unlanded, 0, false),
            ),
            (
                "detached inside the base is landed",
                serde_json::json!({ "detached": true, "hasWork": false, "landed": true, "commitsAhead": 0 }),
                (State::Landed, 0, false),
            ),
        ];
        for (name, patch, (state, commits_ahead, squashed)) in cases {
            let mut facts = base.clone();
            for (key, value) in patch.as_object().unwrap() {
                facts[key] = value.clone();
            }
            let facts: Facts = serde_json::from_value(facts).unwrap();
            let expected = Verdict {
                state,
                commits_ahead,
                squashed,
            };
            assert_eq!(classify(&facts), expected, "{name}");
        }
    }

    #[test]
    fn classifies_as_the_typescript_did() {
        let rows = captured("classify");
        assert_eq!(rows.len(), 64);
        for row in rows {
            let facts: Facts = serde_json::from_value(row[0].clone()).unwrap();
            let expected: Verdict = serde_json::from_value(row[1].clone()).unwrap();
            assert_eq!(classify(&facts), expected, "{facts:?}");
        }
    }

    #[test]
    fn reads_the_worktree_list_as_the_typescript_did() {
        for row in captured("worktreeList") {
            let expected: Vec<Listed> = serde_json::from_value(row[1].clone()).unwrap();
            assert_eq!(
                worktree_list(row[0].as_str().unwrap()),
                expected,
                "{}",
                row[0]
            );
        }
    }

    #[test]
    fn matches_the_names_from_gui_folders() {
        for (name, expected) in [
            ("gui-", true),
            ("gui-root", true),
            ("gui-한", true),
            ("GUI-other", false),
            (".gui-root", false),
            ("gui_root", false),
            ("xgui-", false),
            ("gui", false),
        ] {
            assert_eq!(gui_name(OsStr::new(name)), expected, "{name}");
        }
    }

    /// Momo's worktrees are `<workspaces>/<repo>/<name>` and an older Momo's `gui-…` in `~/.omp/wt`; nothing else in
    /// either folder (a repository folder itself, a deeper folder, a hand-made legacy folder) is one.
    #[test]
    fn knows_momo_worktrees_in_both_folders() {
        let home = std::env::temp_dir().join("momo-orphans-home");
        let at = |path: PathBuf| path.to_string_lossy().into_owned();
        let workspaces = crate::paths::workspaces_root(&home);
        let legacy = crate::paths::legacy_worktrees_root(&home);
        let roots = Roots {
            workspaces: Some(at(workspaces.clone())),
            legacy: Some(at(legacy.clone())),
        };
        assert!(momo_made(&roots, &at(workspaces.join("app").join("fix"))));
        assert!(momo_made(
            &roots,
            &at(workspaces.join("app-1a2b3c4").join("fix"))
        ));
        assert!(momo_made(&roots, &at(legacy.join("gui-fix-1234567"))));
        assert!(!momo_made(&roots, &at(workspaces.join("app"))));
        assert!(!momo_made(
            &roots,
            &at(workspaces.join("app").join("fix").join("src"))
        ));
        assert!(!momo_made(&roots, &at(legacy.join("fix"))));
        assert!(!momo_made(&roots, &at(home.join("work").join("app"))));
        // Without the legacy root only the new folder counts, and the other way round.
        let new_only = Roots {
            legacy: None,
            ..roots.clone()
        };
        assert!(!momo_made(&new_only, &at(legacy.join("gui-fix-1234567"))));
        let legacy_only = Roots {
            workspaces: None,
            ..roots
        };
        assert!(!momo_made(
            &legacy_only,
            &at(workspaces.join("app").join("fix"))
        ));
        #[cfg(windows)]
        assert!(momo_made(
            &Roots {
                workspaces: Some(at(workspaces.clone())),
                legacy: None
            },
            &at(home.join("Momo").join("Workspaces").join("app").join("fix"))
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn legacy_workspace_rejects_links_at_both_directory_levels() {
        use std::os::unix::fs::symlink;
        for parent_link in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let home = root.path().join("home");
            let legacy = crate::paths::legacy_worktrees_root(&home);
            let worker = legacy.join("gui-work-1234567");
            std::fs::create_dir_all(&worker).unwrap();
            assert!(momo_made_below(&home, &worker).await);
            let linked = if parent_link {
                legacy.parent().unwrap()
            } else {
                &legacy
            };
            let outside = root.path().join("outside");
            std::fs::rename(linked, &outside).unwrap();
            symlink(&outside, linked).unwrap();
            assert!(workspace_roots(&home).await.legacy.is_none());
            assert!(!momo_made_below(&home, &worker).await);
        }
    }

    /// #602: a retired worker's folder is Momo's only below the home's own worktree folders, read on real paths (a
    /// link to it counts, a person's worktree elsewhere and a missing folder do not).
    #[tokio::test]
    async fn knows_a_momo_worktree_folder_below_the_home_on_real_paths() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let made = crate::paths::workspaces_root(&home).join("app").join("fix");
        let legacy = crate::paths::legacy_worktrees_root(&home).join("gui-fix-1234567");
        let mine = root.path().join("work").join("fix");
        for folder in [&made, &legacy, &mine] {
            std::fs::create_dir_all(folder).unwrap();
        }
        assert!(momo_made_below(&home, &made).await);
        assert!(momo_made_below(&home, &legacy).await);
        assert!(!momo_made_below(&home, &mine).await);
        assert!(!momo_made_below(&home, &made.join("src")).await);
        assert!(!momo_made_below(&home, &made.with_file_name("gone")).await);
        #[cfg(unix)]
        {
            let link = root.path().join("link");
            std::os::unix::fs::symlink(&made, &link).unwrap();
            assert!(momo_made_below(&home, &link).await);
            let workspaces = crate::paths::workspaces_root(&home);
            let other = root.path().join("outside");
            std::fs::rename(&workspaces, &other).unwrap();
            std::os::unix::fs::symlink(&other, &workspaces).unwrap();
            assert!(workspace_roots(&home).await.workspaces.is_none());
            assert!(!momo_made_below(&home, &made).await);
            assert!(momo_made_below(&home, &legacy).await);
        }
    }

    #[cfg(unix)]
    #[test]
    fn reads_inside_as_path_relative_does() {
        let rows = [
            ("/wt", "/wt/gui-a", true),
            ("/wt", "/wt", false),
            ("/wt", "/wt/", false),
            ("/wt", "/wtx/gui-a", false),
            ("/wt", "/wt/..x", false),
            ("/wt", "/other", false),
            ("/", "/a", true),
            ("/wt/gui-a", "/wt/gui-a/src/deeper", true),
        ];
        for (root, child, expected) in rows {
            assert_eq!(inside(root, child), expected, "{root} {child}");
        }
    }
}
