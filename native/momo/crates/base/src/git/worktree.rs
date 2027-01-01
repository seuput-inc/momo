//! Worktrees (was the git side of `src/main/local/git/worktree.ts` and `session-worktree.ts`): a new worktree's base
//! and branch, its `worktree add` with the branch rolled back when the add fails, the checks before a removal and
//! the removal itself, and a session worktree's snapshot and removal. Each method is one whole step: main runs the
//! ones that change the repository under its lock (`withRepoLock`), so a stopped holder cancels the request and the
//! lock's next holder starts once its gits and disk work have ended. A new worktree goes to
//! `~/momo/workspaces/<repo>/<name>` (`paths.rs`; main names the root, this file the repository's folder in it), so no
//! omp is asked where; an older Momo's `~/.omp/wt/gui-<name>-<hash7>` ones are still removed like them. A refusal
//! carries the code the TypeScript caller exposes.

pub mod unregistered;

use crate::relock::Relock;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::parse;
use super::read::{self, blocking};
use super::run::{Git, failure};
use crate::disk::tree::live;
use crate::fs::disk;
use crate::fs::error::{Codes, NodeError};
use crate::fs::order::js_trim;
use crate::run::{Opts, Output, Runner};
use crate::server::{Fault, Scope};

fn refuse(code: &'static str, message: impl Into<String>) -> Fault {
    Fault::new(code, message)
}

/// `fs.realpath` as node spells the answer.
pub(super) fn real(path: &str) -> Result<String, NodeError> {
    disk::realpath(path).map(|resolved| disk::spelled(&resolved))
}

/// `rev-parse --verify --quiet <ref>`: the object it names, none when git says no.
async fn rev_parse(git: &Git, cwd: &str, reference: &str) -> Result<Option<String>, Fault> {
    let output = git
        .raw(cwd, &["rev-parse", "--verify", "--quiet", reference])
        .await?;
    let text = output.text();
    let sha = js_trim(&text);
    Ok((output.code == 0 && !sha.is_empty()).then(|| sha.to_owned()))
}

async fn branch_exists(git: &Git, cwd: &str, branch: &str) -> Result<bool, Fault> {
    let reference = format!("refs/heads/{branch}");
    let output = git
        .raw(cwd, &["show-ref", "--verify", "--quiet", &reference])
        .await?;
    Ok(output.code == 0)
}

/// `-c checkout.workers=4` unless the person set `checkout.workers` at any scope (Orca
/// `src/main/git/worktrees/creation/checkout-workers-git-args.ts:8-23`): git 2.32+ then checks out with four workers,
/// an older git ignores the key. `config --get` exits 1 only when the key is unset; any other answer keeps git's own.
async fn checkout_workers(git: &Git, cwd: &str) -> Result<&'static [&'static str], Fault> {
    let set = git
        .raw(cwd, &["config", "--get", "checkout.workers"])
        .await?;
    Ok(if set.code == 1 {
        &["-c", "checkout.workers=4"]
    } else {
        &[]
    })
}

/// `worktree add <add…>` with its own timeout (minutes on a large repository: it checks out the whole tree). With
/// `sparse` folders it checks out only those (Orca `worktree-sparse-add.ts:28-57`): `--no-checkout`, then in the new
/// worktree `sparse-checkout init --cone`, `set -- <folders>` and `checkout <branch>`; a failure there removes the
/// worktree again (the caller deletes a branch it made).
async fn add_worktree(
    git: &Git,
    primary: &str,
    add: &[&str],
    target: &str,
    branch: &str,
    sparse: &[String],
    timeout_ms: u64,
) -> Result<(), Fault> {
    let opts = || Opts {
        timeout_ms: Some(timeout_ms),
        ..Opts::default()
    };
    let workers = checkout_workers(git, primary).await?;
    let mut args: Vec<&str> = Vec::new();
    if sparse.is_empty() {
        args.extend_from_slice(workers);
    }
    args.extend(["worktree", "add"]);
    if !sparse.is_empty() {
        args.push("--no-checkout");
    }
    args.extend_from_slice(add);
    git.text_with(primary, &args, opts()).await?;
    if sparse.is_empty() {
        return Ok(());
    }
    let materialized = async {
        git.text(target, &["sparse-checkout", "init", "--cone"])
            .await?;
        let mut set: Vec<&str> = vec!["sparse-checkout", "set", "--"];
        set.extend(sparse.iter().map(String::as_str));
        git.text_with(target, &set, opts()).await?;
        let mut checkout: Vec<&str> = workers.to_vec();
        checkout.extend(["checkout", branch]);
        git.text_with(target, &checkout, opts()).await.map(drop)
    }
    .await;
    if let Err(error) = materialized {
        if error != Fault::cancelled() {
            let _ = git_remove(git, primary, &["--force"], target, Opts::default()).await;
        }
        return Err(error);
    }
    Ok(())
}

/// A fetch of the remote default branch younger than this is not repeated (the dialog's prefetch, then its create).
const FETCH_FRESH: Duration = Duration::from_secs(30);
const FETCH_TIMEOUT_MS: u64 = 60_000;
/// Each `ls-remote` of `rename_unpushed` (main's budget for the rename counts two per remote).
const LS_REMOTE_MS: u64 = 30_000;

/// Per main checkout and reference, when it was last fetched. One fetch at a time per key: a create that
/// follows a prefetch still running waits for it, then skips its own.
type LastFetch = Arc<tokio::sync::Mutex<Option<Instant>>>;
static FETCHES: LazyLock<Mutex<HashMap<(String, String), LastFetch>>> =
    LazyLock::new(Default::default);

/// Keep an active fetch (including its waiters) or a result that still suppresses another fetch.
/// Never wait for a per-ref lock while holding the registry lock.
fn keep_fetch(slot: &LastFetch) -> bool {
    Arc::strong_count(slot) > 1
        || slot
            .try_lock()
            .is_ok_and(|last| last.is_some_and(|at| at.elapsed() < FETCH_FRESH))
}

/// What fetching the remote default branch before a `default`-based worktree did: `behind` counts the commits the
/// fetch brought, `subjects` the newest three of them; `fetched` is false when a fetch under 30 s old was reused or
/// the fetch failed (`error`).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BaseFetch {
    #[serde(rename = "ref")]
    reference: String,
    fetched: bool,
    behind: u32,
    subjects: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// The remote's default branch as `origin/<name>`, none when `origin/HEAD` names none.
async fn default_branch(git: &Git, primary: &str) -> Result<Option<String>, Fault> {
    let output = git
        .raw(
            primary,
            &[
                "symbolic-ref",
                "--quiet",
                "--short",
                "refs/remotes/origin/HEAD",
            ],
        )
        .await?;
    let text = output.text();
    let name = js_trim(&text);
    Ok((output.code == 0 && !name.is_empty()).then(|| name.to_owned()))
}

/// `git fetch origin <branch>` for the remote-tracking `reference` (`origin/main`): only that ref moves, never a
/// local branch or a checkout. A failed or timed-out fetch is reported, never a fault.
async fn fetch_base(git: &Git, primary: &str, reference: &str) -> Result<BaseFetch, Fault> {
    let mut report = BaseFetch {
        reference: reference.to_owned(),
        fetched: false,
        behind: 0,
        subjects: Vec::new(),
        error: None,
    };
    let Some(branch) = reference.strip_prefix("origin/") else {
        return Ok(report);
    };
    let slot = {
        let mut fetches = FETCHES.relock();
        fetches.retain(|_, slot| keep_fetch(slot));
        fetches
            .entry((primary.to_owned(), reference.to_owned()))
            .or_default()
            .clone()
    };
    let mut last = slot.lock().await;
    if last.is_some_and(|at| at.elapsed() < FETCH_FRESH) {
        return Ok(report);
    }
    let before = rev_parse(git, primary, reference).await?;
    let args = ["fetch", "--quiet", "--no-tags", "origin", branch];
    let opts = Opts {
        timeout_ms: Some(FETCH_TIMEOUT_MS),
        ..Opts::default()
    };
    match git.run(primary, &args, opts).await {
        Ok(output) if output.code == 0 => {}
        Ok(output) => {
            report.error = Some(failure(&args, &output).message);
            return Ok(report);
        }
        Err(fault) if fault == Fault::cancelled() => return Err(fault),
        Err(fault) => {
            report.error = Some(fault.message);
            return Ok(report);
        }
    }
    *last = Some(Instant::now());
    drop(last);
    report.fetched = true;
    let after = rev_parse(git, primary, reference).await?;
    if let (Some(old), Some(new)) = (before, after)
        && old != new
    {
        let range = format!("{old}..{new}");
        let count = git.text(primary, &["rev-list", "--count", &range]).await?;
        report.behind = js_trim(&count).parse().unwrap_or(0);
        report.subjects = git
            .text(primary, &["log", "--format=%s", "-3", &range])
            .await?
            .lines()
            .map(str::to_owned)
            .collect();
    }
    Ok(report)
}

/// The worktree dialog's prefetch when it opens: the fetch `plan` makes for `default`, so the create that follows
/// within 30 s skips its own. None outside a repository or without a remote default branch.
pub async fn prefetch(git: &Git, cwd: &str) -> Result<Option<BaseFetch>, Fault> {
    if read::repo_root(git, cwd).await?.is_none() {
        return Ok(None);
    }
    let primary = read::primary_root(git, cwd).await?;
    match default_branch(git, &primary).await? {
        Some(reference) => fetch_base(git, &primary, &reference).await.map(Some),
        None => Ok(None),
    }
}

/// The main checkout a new worktree is cut from and the commit its branch starts at; `base` only for `default`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    primary: String,
    main_checkout: String,
    start_point: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    base: Option<BaseFetch>,
}

/// Before a worktree is made: `cwd` is in a repository, its main checkout, and the start point `base_ref` names:
/// `HEAD` (the default), `default` (the remote's default branch, fetched first, else HEAD), or any branch, tag or
/// commit the repository resolves. A ref that resolves to no commit, or reads as a git option, is refused.
pub async fn plan(
    git: &Git,
    cwd: &str,
    checkout_spelling: String,
    base_ref: Option<&str>,
) -> Result<Plan, Fault> {
    if read::repo_root(git, cwd).await?.is_none() {
        return Err(refuse("not_a_repo", format!("Not a git repository: {cwd}")));
    }
    let primary = read::primary_root(git, cwd).await?;
    let mut fetch = None;
    let start_point = match base_ref {
        None if super::momo_origin(git, &primary).await? => {
            let report = fetch_base(git, &primary, "origin/dev").await?;
            if let Some(error) = report.error {
                return Err(refuse("invalid_base", error));
            }
            fetch = Some(report);
            "origin/dev".to_owned()
        }
        None | Some("HEAD") => "HEAD".to_owned(),
        Some("default") => match default_branch(git, &primary).await? {
            Some(name) => {
                fetch = Some(fetch_base(git, &primary, &name).await?);
                name
            }
            None => "HEAD".to_owned(),
        },
        Some(base) => {
            let resolves = !base.starts_with('-')
                && rev_parse(git, cwd, &format!("{base}^{{commit}}"))
                    .await?
                    .is_some();
            if !resolves {
                return Err(refuse(
                    "invalid_base",
                    format!(
                        "The base \"{base}\" is not a branch, tag or commit of {cwd}. Use \"HEAD\" (default), \"default\" (the remote's default branch) or a ref the repository has."
                    ),
                ));
            }
            base.to_owned()
        }
    };
    // Node's path.resolve spelling is the identity held by tabs (notably a Windows 8.3 path).
    let (given, main) = tokio::join!(disk::real(cwd), disk::real(&primary));
    let same = match (given, main) {
        (Some(a), Some(b)) if cfg!(windows) => {
            a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
        }
        (Some(a), Some(b)) => a == b,
        _ => false,
    };
    Ok(Plan {
        main_checkout: if same {
            checkout_spelling
        } else {
            primary.clone()
        },
        primary,
        start_point,
        base: fetch,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AddParams {
    pub(super) git: Runner,
    pub(super) primary: String,
    pub(super) base_cwd: String,
    /// `~/momo/workspaces`: the repository's folder in it holds the new worktree (`repo_workspace`).
    pub(super) root: String,
    slug: String,
    branch_prefix: String,
    start_point: String,
    source: Option<Source>,
    add_timeout_ms: u64,
    /// A preset of the main checkout's `.momo/sparse` (`sparse.rs`): only its folders are checked out.
    #[serde(default)]
    sparse: Option<String>,
    /// Folders saved sessions recorded as their working folder: never a new worktree's (`taken`).
    #[serde(default)]
    taken: Vec<String>,
}

impl AddParams {
    pub(super) async fn source_ref(&self, git: &Git) -> Result<String, Fault> {
        if let Some(source) = &self.source {
            match source.mode {
                Mode::Remote => {
                    return Ok(format!(
                        "refs/remotes/{}/{}",
                        source.remote.as_deref().unwrap_or_default(),
                        source.name
                    ));
                }
                Mode::Local => return Ok(format!("refs/heads/{}", source.name)),
                Mode::Reuse if branch_exists(git, &self.primary, &source.name).await? => {
                    return Ok(format!("refs/heads/{}", source.name));
                }
                _ => return Ok(source.from.as_ref().unwrap_or(&self.start_point).clone()),
            }
        }
        Ok(self.start_point.clone())
    }
}

/// How a worktree is checked out: the sparse folders (none: the whole tree) and `worktree add`'s timeout.
struct Checkout<'a> {
    sparse: &'a [String],
    timeout_ms: u64,
}

/// Whether a saved session recorded `path` as its folder (FX22; Orca `retired-name-registry.ts` keeps retired names
/// for the same reason): stock keys a session's history by its folder, so a new worktree in a removed one's folder
/// would show that history as its own, and the removed session would open in it.
fn taken(taken: &[String], path: &Path) -> bool {
    let spelled = path.to_string_lossy();
    taken.iter().any(|folder| {
        let folder = read::native(folder);
        if cfg!(windows) {
            folder.to_lowercase() == spelled.to_lowercase()
        } else {
            folder == spelled
        }
    })
}

fn directory(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|meta| meta.is_dir() && !disk::linked(&meta))
}

/// The actual workspaces folder, never a link to another root.
pub fn workspace_root(home: &Path) -> Option<PathBuf> {
    real_workspace_root(crate::paths::checked_workspaces_root(home).ok()?)
}

pub(super) fn real_workspace_root(root: PathBuf) -> Option<PathBuf> {
    (directory(root.parent()?) && directory(&root)).then_some(root)
}

fn read_marker(project: &Path) -> std::io::Result<String> {
    let file = project.join(crate::paths::REPO_MARK);
    let meta = file.symlink_metadata()?;
    if !meta.is_file() || disk::linked(&meta) || meta.len() > 32768 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    std::fs::read_to_string(file)
}

/// Validate a surviving Momo repository marker before looking for leftover branches.
pub fn workspace_owner(project: &Path) -> std::io::Result<String> {
    if !directory(project) {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let text = read_marker(project)?;
    let repo = text.trim();
    if !Path::new(repo).is_absolute()
        || !crate::paths::repo_workspace_names(repo)
            .iter()
            .any(|name| project.file_name() == Some(name.as_ref()))
    {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(repo.to_owned())
}

/// Git's replacement switch alone leaves info/grafts active. An empty path
/// disables the graft file, including a path inherited from the login shell.
pub(super) const IGNORE_GRAFTS: (&str, &str) = ("GIT_GRAFT_FILE", "");

/// Even a missing object in a partial clone must never cause unattended
/// disk care to contact a remote. Older Git also needs the protocol fence.
pub fn local_runner(mut runner: Runner) -> Runner {
    runner.env = crate::run::without_selectors(runner.env);
    for (key, value) in [
        IGNORE_GRAFTS,
        ("GIT_NO_REPLACE_OBJECTS", "1"),
        ("GIT_NO_LAZY_FETCH", "1"),
        ("GIT_ALLOW_PROTOCOL", ""),
        ("GIT_OPTIONAL_LOCKS", "0"),
    ] {
        runner.env.retain(|name, _| !name.eq_ignore_ascii_case(key));
        runner.env.insert(key.to_owned(), value.to_owned());
    }
    runner
}

/// Losing Git's registration does not mean the worker's files have gone.
/// Its exact ref may be the only remaining index of tracked files.
pub fn worker_folder_remains(home: &Path, repo: &str, branch: &str) -> bool {
    let Some(slug) = branch
        .strip_prefix("momo/agent/")
        .filter(|name| !name.contains('/') && parse::valid_ref_name(name))
    else {
        return true;
    };
    let Some(root) = workspace_root(home) else {
        return true;
    };
    crate::paths::repo_workspace_names(repo).iter().any(|name| {
        let project = root.join(name);
        if unregistered::missing(&project) {
            return false;
        }
        if !directory(&project) {
            return true;
        }
        // A lost marker weakens the evidence for deleting the branch.
        match workspace_owner(&project) {
            Ok(owner) if !crate::paths::same_folder(Path::new(&owner), Path::new(repo)) => false,
            _ => !unregistered::missing(&project.join(slug)),
        }
    })
}

/// Check the spelling before resolving anything. A symlink at the root,
/// repository folder or checkout cannot grant access to its destination.
pub fn managed_worker(home: &Path, repo: &str, path: &Path) -> Option<String> {
    // Path::components normalizes an interior "." before we can reject it.
    if path
        .to_str()?
        .split(std::path::is_separator)
        .any(|part| matches!(part, "." | ".."))
    {
        return None;
    }
    let workspaces = workspace_root(home)?;
    let project = path.parent()?;
    if !crate::paths::same_folder(project.parent()?, &workspaces)
        || !crate::paths::repo_workspace_names(repo)
            .iter()
            .any(|name| project.file_name() == Some(name.as_ref()))
    {
        return None;
    }
    if !directory(project) || !directory(path) {
        return None;
    }
    let git = path.join(".git").symlink_metadata().ok()?;
    if !git.is_file() || disk::linked(&git) {
        return None;
    }
    match workspace_owner(project) {
        Ok(owner) if crate::paths::same_folder(Path::new(&owner), Path::new(repo)) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        _ => return None,
    }
    disk::directory_identity(path).ok()
}

/// What a folder below `~/momo/workspaces` is to a repository (`repo_workspace`).
#[derive(Debug, PartialEq)]
enum Held {
    /// Its `REPO_MARK` names the repository.
    Ours,
    /// Not there, or an empty real folder nobody marked (a claim cut off before its mark).
    Free,
    /// Another repository's, a link, a file, unreadable, or holding something unmarked.
    Other,
}

fn held(folder: &Path, primary: &str) -> Held {
    match std::fs::symlink_metadata(folder) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Held::Free,
        Ok(meta) if meta.is_dir() && !disk::linked(&meta) => match read_marker(folder) {
            Ok(text) if crate::paths::same_folder(Path::new(text.trim()), Path::new(primary)) => {
                Held::Ours
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let empty =
                    std::fs::read_dir(folder).is_ok_and(|mut entries| entries.next().is_none());
                if empty { Held::Free } else { Held::Other }
            }
            _ => Held::Other,
        },
        _ => Held::Other,
    }
}

/// The folder below `root` (`~/momo/workspaces`) holding the worktrees of the repository whose main checkout is
/// `primary` (its real path): of `<repo>` and `<repo>-<hash7>` (`paths::repo_workspace_names`), the one whose
/// `REPO_MARK` names it. With `claim` and neither, the first no other repository holds becomes its own (one real
/// folder, then the mark), so `<repo>-<hash7>` is used only when another repository holds `<repo>`. None when neither
/// is, or may become, its folder (both held by others, or links).
fn repo_workspace(root: &Path, primary: &str, claim: bool) -> std::io::Result<Option<PathBuf>> {
    // The volume or a parent can change during checkout admission.
    momo_checks::development::validate_directory(root)?;
    let folders = crate::paths::repo_workspace_names(primary).map(|name| root.join(name));
    let states = folders.each_ref().map(|folder| held(folder, primary));
    if let Some(at) = states.iter().position(|state| *state == Held::Ours) {
        return Ok(Some(folders[at].clone()));
    }
    let Some(at) = states.iter().position(|state| *state == Held::Free) else {
        return Ok(None);
    };
    if !claim {
        return Ok(None);
    }
    let folder = &folders[at];
    momo_checks::development::ensure_directory(root)?;
    match std::fs::create_dir(folder) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    // Made meanwhile by someone else (a link, another repository's claim): not ours to mark.
    match held(folder, primary) {
        Held::Ours => return Ok(Some(folder.clone())),
        Held::Free => {}
        Held::Other => return Ok(None),
    }
    let marked = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(folder.join(crate::paths::REPO_MARK))
        .and_then(|mut file| {
            std::io::Write::write_all(&mut file, format!("{primary}\n").as_bytes())
        });
    match marked {
        Ok(()) => Ok(Some(folder.clone())),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Ok((held(folder, primary) == Held::Ours).then(|| folder.clone()))
        }
        Err(error) => Err(error),
    }
}

#[derive(Serialize)]
pub(super) struct Added {
    pub(super) path: String,
    branch: String,
}

/// An existing folder (even empty) is occupied. Never start a mkdir or git after a cancelled disk wait.
fn free_folder(scope: Scope, path: PathBuf) -> Result<Option<String>, Fault> {
    live(&scope)?;
    if path.exists() {
        return Ok(None);
    }
    let path = path.into_os_string().into_string().map_err(|_| {
        refuse(
            "worktree_create_failed",
            "The worktree path is not valid UTF-8",
        )
    })?;
    let parent = Path::new(&path).parent().ok_or_else(|| {
        refuse(
            "worktree_create_failed",
            "The worktree path has no parent folder",
        )
    })?;
    live(&scope)?;
    let parent_text = parent.to_string_lossy();
    if parent_text.contains('\0') {
        return Err(NodeError::nul_in_path("path", &parent_text).fault(Codes::None));
    }
    // repo_workspace already claimed this directory. Do not recreate a lost
    // project, its ownership marker or the external mount during a retry.
    momo_checks::development::validate_directory(parent).map_err(Fault::io)?;
    if !directory(parent) {
        return Err(refuse(
            "worktree_create_failed",
            "Worktree directory is unavailable",
        ));
    }
    live(&scope)?;
    Ok(Some(path))
}

pub(super) async fn add(params: AddParams, scope: Scope) -> Result<Added, Fault> {
    let git = Git::new(params.git, scope.clone());
    let root = PathBuf::from(read::native(&params.root));
    let sparse = match &params.sparse {
        None => Vec::new(),
        Some(name) => super::sparse::of_primary(&params.primary)
            .await?
            .into_iter()
            .find(|preset| preset.name == *name)
            .map(|preset| preset.folders)
            .ok_or_else(|| {
                refuse(
                    "worktree_create_failed",
                    format!(
                        "No sparse checkout preset \"{name}\" in {}.",
                        super::sparse::PRESETS_FILE
                    ),
                )
            })?,
    };
    let checkout = Checkout {
        sparse: &sparse,
        timeout_ms: params.add_timeout_ms,
    };
    // After every refusal that makes nothing: the repository's folder is made only for a worktree.
    let workspace = {
        let (held_root, primary) = (root.clone(), params.primary.clone());
        blocking(move || {
            let primary = real(&primary).unwrap_or(primary);
            repo_workspace(&held_root, &primary, true)
        })
        .await?
        .map_err(|error| {
            refuse(
                "worktree_create_failed",
                format!(
                    "Could not make this repository's worktrees folder in {}: {error}",
                    root.display()
                ),
            )
        })?
        .ok_or_else(|| {
            refuse(
                "worktree_create_failed",
                format!(
                    "Both worktree folder names this repository may take in {} are another repository's or a link.",
                    root.display()
                ),
            )
        })?
    };
    // Git refs can be files or directories. A suffix on the leaf cannot clear a blocked ancestor.
    let heads = if params.source.is_none() {
        git.text(
            &params.primary,
            &["for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads"],
        )
        .await?
    } else {
        String::new()
    };
    let mut prefix = params.branch_prefix.clone();
    for (at, _) in params.branch_prefix.match_indices('/') {
        if heads.lines().any(|head| head == &prefix[..at]) {
            prefix.replace_range(at..=at, "-");
        }
    }
    for suffix in 1..=100 {
        let suffixed;
        let candidate = if suffix == 1 {
            &params.slug
        } else {
            suffixed = format!("{}-{suffix}", params.slug);
            &suffixed
        };
        let path = workspace.join(candidate);
        if taken(&params.taken, &path) {
            continue;
        }
        let held = scope.clone();
        let Some(path) = blocking(move || free_folder(held, path)).await?? else {
            continue;
        };
        let branch = if let Some(source) = params.source {
            add_named(
                &git,
                &params.primary,
                &params.base_cwd,
                &path,
                &source,
                &params.start_point,
                &checkout,
            )
            .await?;
            source.name
        } else {
            let branch = format!("{prefix}{candidate}");
            if super::AGENT_BRANCH_PREFIXES.contains(&format!("{branch}/").as_str())
                || heads.lines().any(|head| {
                    head == branch
                        || head
                            .strip_prefix(&branch)
                            .is_some_and(|rest| rest.starts_with('/'))
                })
            {
                continue;
            }
            add_new(
                &git,
                &params.primary,
                &params.base_cwd,
                &path,
                &branch,
                &params.start_point,
                &checkout,
            )
            .await?;
            branch
        };
        return Ok(Added { path, branch });
    }
    Err(refuse(
        "worktree_create_failed",
        "No available worktree name after 100 attempts",
    ))
}

async fn add_new(
    git: &Git,
    primary: &str,
    base_cwd: &str,
    target: &str,
    branch: &str,
    start_point: &str,
    checkout: &Checkout<'_>,
) -> Result<(), Fault> {
    git.text(base_cwd, &["branch", "--no-track", branch, start_point])
        .await?;
    if let Err(error) = add_worktree(
        git,
        primary,
        &[target, branch],
        target,
        branch,
        checkout.sparse,
        checkout.timeout_ms,
    )
    .await
    {
        if !super::permanent_branch(git, primary, branch).await? {
            let _ = git.raw(primary, &["branch", "-D", branch]).await;
        }
        return Err(error);
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    New,
    Local,
    Remote,
    /// The local branch when it exists (a work item started again), else a new one as `New` makes it.
    Reuse,
}

/// The branch a caller names (main checked its shape: `worktreeBranchSource`).
#[derive(Deserialize)]
struct Source {
    name: String,
    mode: Mode,
    remote: Option<String>,
    from: Option<String>,
}

/// A worktree at `target` on exactly the branch the caller names: a new one (from `from`, else the create's start
/// point), an existing local one, either of those as the branch exists (`reuse`), or a new local one tracking
/// `<remote>/<name>`. The name is never changed: a taken, missing or invalid one is refused, and a new branch whose
/// `worktree add` failed is deleted again.
async fn add_named(
    git: &Git,
    primary: &str,
    base_cwd: &str,
    target: &str,
    source: &Source,
    start_point: &str,
    checkout: &Checkout<'_>,
) -> Result<(), Fault> {
    let name = source.name.as_str();
    let valid = !name.starts_with('-')
        && git
            .raw(primary, &["check-ref-format", "--branch", name])
            .await?
            .code
            == 0;
    if !valid {
        return Err(refuse(
            "invalid_name",
            format!("\"{name}\" is not a valid branch name."),
        ));
    }
    let exists = branch_exists(git, primary, name).await?;
    let failed = |message: String| refuse("worktree_create_failed", message);
    match source.mode {
        Mode::New | Mode::Reuse if !exists => {
            // Without its own `from`, a named branch starts where the create's base points (HEAD, the fetched
            // default branch or the ref), as a generated one does.
            let from = source.from.as_deref().unwrap_or(start_point);
            add_new(git, primary, base_cwd, target, name, from, checkout).await
        }
        Mode::New => Err(failed(format!("The branch {name} already exists."))),
        Mode::Local | Mode::Reuse => {
            if !exists {
                return Err(failed(format!("The branch {name} does not exist.")));
            }
            add_worktree(
                git,
                primary,
                &[target, name],
                target,
                name,
                checkout.sparse,
                checkout.timeout_ms,
            )
            .await
        }
        Mode::Remote => {
            if exists {
                return Err(failed(format!("The branch {name} already exists locally.")));
            }
            let upstream = format!("{}/{name}", source.remote.as_deref().unwrap_or_default());
            let tracked = format!("refs/remotes/{upstream}");
            let found = git
                .raw(primary, &["show-ref", "--verify", "--quiet", &tracked])
                .await?;
            if found.code != 0 {
                return Err(failed(format!(
                    "The remote branch {upstream} does not exist."
                )));
            }
            let added = add_worktree(
                git,
                primary,
                &["--track", "-b", name, target, &upstream],
                target,
                name,
                checkout.sparse,
                checkout.timeout_ms,
            )
            .await;
            // A sparse checkout that failed after `-b` made the branch takes it back; it did not exist before.
            if added.is_err()
                && !super::permanent_branch(git, primary, name).await?
                && branch_exists(git, primary, name).await.unwrap_or(false)
            {
                let _ = git.raw(primary, &["branch", "-D", name]).await;
            }
            added
        }
    }
}

/// The branch a new task's worktree got its name for (FS91; Orca `first-work-branch-rename.ts:185-271`): the checkout
/// at `cwd` renamed from `from` to `to` (else `to-2`… while those are taken), only while `from` is still what the
/// checkout has out and it was never published: no upstream, no remote-tracking ref of that name, and no remote that
/// `ls-remote` finds holding it (a remote that cannot be read counts as holding it). Main runs it under the lock its
/// pushes take; an agent's own `git push` takes none, so the same test runs again after `git branch -m`, and a push
/// that landed in between puts the old name back. None when any of that does not hold; nothing stays renamed then.
pub async fn rename_unpushed(
    git: &Git,
    cwd: &str,
    from: &str,
    to: &str,
) -> Result<Option<String>, Fault> {
    rename_unpushed_around(git, cwd, from, to, || {}).await
}

/// `rename_unpushed` with `between` run after the last check and before `git branch -m` (a test's push lands there).
async fn rename_unpushed_around(
    git: &Git,
    cwd: &str,
    from: &str,
    to: &str,
    between: impl FnOnce(),
) -> Result<Option<String>, Fault> {
    if super::permanent_branch(git, cwd, from).await? {
        return Ok(None);
    }
    let head = git
        .raw(cwd, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .await?;
    if head.code != 0 || js_trim(&head.text()) != from {
        return Ok(None);
    }
    let valid = !to.starts_with('-')
        && git
            .raw(cwd, &["check-ref-format", "--branch", to])
            .await?
            .code
            == 0;
    if !valid || to == from {
        return Ok(None);
    }
    let mut candidate = None;
    for suffix in 1..=100 {
        let name = if suffix == 1 {
            to.to_owned()
        } else {
            format!("{to}-{suffix}")
        };
        if name == from {
            return Ok(None);
        }
        if !branch_exists(git, cwd, &name).await? {
            candidate = Some(name);
            break;
        }
    }
    let Some(candidate) = candidate else {
        return Ok(None);
    };
    if published(git, cwd, from, from).await? {
        return Ok(None);
    }
    between();
    git.text(cwd, &["branch", "-m", from, &candidate]).await?;
    // `branch -m` carries a `push -u`'s upstream over to the new name.
    if published(git, cwd, &candidate, from).await? {
        git.text(cwd, &["branch", "-m", &candidate, from]).await?;
        return Ok(None);
    }
    Ok(Some(candidate))
}

/// Whether the branch `local` (its upstream) or the name `name` (a remote-tracking ref, or a remote's branch by
/// `ls-remote`) was published. The network read goes last, so the local reads stay next to the rename.
async fn published(git: &Git, cwd: &str, local: &str, name: &str) -> Result<bool, Fault> {
    let remotes = git.text(cwd, &["remote"]).await?;
    let head = format!("refs/heads/{name}");
    for remote in remotes.split('\n').map(js_trim).filter(|r| !r.is_empty()) {
        let opts = Opts {
            timeout_ms: Some(LS_REMOTE_MS),
            ..Opts::default()
        };
        match git
            .run(cwd, &["ls-remote", "--heads", remote, &head], opts)
            .await
        {
            Ok(found) if found.code == 0 && js_trim(&found.text()).is_empty() => {}
            Ok(_) => return Ok(true),
            Err(fault) if fault.code == "cancelled" => return Err(fault),
            Err(_) => return Ok(true),
        }
    }
    let upstream = format!("{local}@{{upstream}}");
    let tracked = git
        .raw(cwd, &["rev-parse", "--verify", "--quiet", &upstream])
        .await?;
    if tracked.code == 0 {
        return Ok(true);
    }
    let pattern = format!("refs/remotes/*/{name}");
    let tracking = git
        .text(cwd, &["for-each-ref", "--format=%(refname)", &pattern])
        .await?;
    Ok(!js_trim(&tracking).is_empty())
}

/// A tab close's checked removal: the target, who it is now and what removing it would lose (`disk::removal::work`),
/// which `remove` goes by.
#[derive(Serialize)]
pub struct Removal {
    primary: String,
    path: String,
    expect: crate::disk::removal::Identity,
    work: crate::disk::removal::Work,
}

/// `path` strictly inside one of `roots`, both resolved; a symlink in a root may not authorize removal of another
/// checkout.
async fn removable_path(roots: &[String], path: &str) -> Option<String> {
    if !read::is_absolute(path) {
        return None;
    }
    let path = disk::real(path)
        .await?
        .into_os_string()
        .into_string()
        .ok()?;
    for root in roots {
        let spelling = PathBuf::from(root);
        if blocking(move || momo_checks::development::validate_directory(&spelling).is_ok())
            .await
            .ok()?
            && let Some(root) = disk::real(root).await
            && root
                .to_str()
                .is_some_and(|root| super::orphans::inside(root, &path))
        {
            return Some(path);
        }
    }
    None
}

/// git's output kept for a checkout's index listing.
const INDEX_MAX_BYTES: usize = 64 * 1024 * 1024;

/// Tracked files git is told not to look at (`update-index --assume-unchanged`, `--skip-worktree`) whose bytes on disk
/// differ from what git keeps: `git status` hides them, `git worktree remove` deletes them. A file a sparse checkout
/// left out (skip-worktree, not on disk) is no change. One that cannot be compared counts as changed.
pub async fn hidden_changes(git: &Git, path: &str) -> Result<Vec<String>, Fault> {
    let tags = git
        .capped(path, &["ls-files", "-v", "-z"], INDEX_MAX_BYTES)
        .await?;
    if tags.code != 0 || tags.truncated {
        return Ok(vec!["(the index could not be read whole)".to_owned()]);
    }
    let listed = tags.text();
    let hidden: Vec<String> = listed
        .split_terminator('\0')
        .filter_map(|entry| entry.split_once(' '))
        .filter(|(tag, _)| {
            let tag = tag.chars().next().unwrap_or('H');
            tag.is_ascii_lowercase() || tag == 'S'
        })
        .map(|(_, file)| file.to_owned())
        .collect();
    if hidden.is_empty() {
        return Ok(hidden);
    }
    let base = PathBuf::from(path);
    let names = hidden.clone();
    let present: Vec<String> = blocking(move || {
        names
            .into_iter()
            .filter(|name| std::fs::symlink_metadata(base.join(name)).is_ok())
            .collect()
    })
    .await?;
    if present.is_empty() {
        return Ok(present);
    }
    let mut args = vec!["ls-files", "-s", "-z", "--"];
    args.extend(present.iter().map(String::as_str));
    let staged = git.capped(path, &args, INDEX_MAX_BYTES).await?;
    let input = present.join("\n");
    let hashed = git
        .run(
            path,
            &["hash-object", "--stdin-paths"],
            crate::run::Opts {
                input: Some(input.as_bytes()),
                ..crate::run::Opts::default()
            },
        )
        .await?;
    if staged.code != 0 || staged.truncated || hashed.code != 0 {
        return Ok(present);
    }
    let kept: std::collections::HashMap<String, String> = staged
        .text()
        .split_terminator('\0')
        .filter_map(|entry| entry.split_once('\t'))
        .filter_map(|(meta, file)| Some((file.to_owned(), meta.split(' ').nth(1)?.to_owned())))
        .collect();
    let on_disk = hashed.text();
    let hashes: Vec<&str> = on_disk.lines().collect();
    if hashes.len() != present.len() {
        return Ok(present);
    }
    Ok(present
        .into_iter()
        .zip(hashes)
        .filter(|(file, hash)| kept.get(file).map(String::as_str) != Some(*hash))
        .map(|(file, _)| file)
        .collect())
}

/// The registered linked worktree at `path`: its real path, and the main checkout it belongs to. Refused when `path`
/// is not the root of a checkout, is the main checkout, or is not in the repository's own list of linked worktrees
/// (`git worktree list`), compared by real path: a folder swapped for another checkout or a link is refused.
pub async fn registered_linked(git: &Git, path: &str) -> Result<(String, String), Fault> {
    let not_a_worktree = |what: &str| refuse("not_a_worktree", format!("{what}: {path}"));
    let checkout_root = read::repo_root(git, path).await.ok().flatten();
    let Some(checkout_root) = checkout_root else {
        return Err(not_a_worktree("Not a git checkout root"));
    };
    let wanted = path.to_owned();
    let (own, root) = blocking(move || (real(&wanted), real(&checkout_root))).await?;
    let own = own.map_err(|error| error.fault(Codes::None))?;
    if root.map_err(|error| error.fault(Codes::None))? != own {
        return Err(not_a_worktree("Not a git checkout root"));
    }
    let primary = read::primary_root(git, path).await?;
    let list = git
        .text(&primary, &["worktree", "list", "--porcelain", "-z"])
        .await?;
    let linked: Vec<String> = parse::worktree_paths(&list)
        .into_iter()
        .skip(1)
        .map(str::to_owned)
        .collect();
    let main = primary.clone();
    let (main, linked) = blocking(move || {
        let linked: Vec<Option<String>> = linked.iter().map(|file| real(file).ok()).collect();
        (real(&main), linked)
    })
    .await?;
    if main.map_err(|error| error.fault(Codes::None))? == own
        || !linked.iter().flatten().any(|file| *file == own)
    {
        return Err(not_a_worktree("Not a registered linked worktree"));
    }
    Ok((primary, own))
}

/// Whether the checkout holds a submodule: a submodule repository under its git dir, or any gitlink (`160000`) in its
/// index, checked out or not. An uninitialized one is a commit only the submodule's own repository may hold, which this
/// checkout cannot vouch for; the one removal keeps both kinds, by hand too. An index git cannot list whole counts as
/// holding one.
pub async fn holds_submodules(git: &Git, path: &str) -> Result<bool, Fault> {
    let admin = git.text(path, &["rev-parse", "--absolute-git-dir"]).await?;
    let modules = PathBuf::from(js_trim(&admin)).join("modules");
    let index = git
        .capped(path, &["ls-files", "--stage", "-z"], INDEX_MAX_BYTES)
        .await?;
    if index.code != 0 || index.truncated {
        return Ok(true);
    }
    if index
        .text()
        .split_terminator('\0')
        .any(|entry| entry.starts_with("160000 "))
    {
        return Ok(true);
    }
    blocking(move || std::fs::symlink_metadata(&modules).is_ok()).await
}

/// What of `work` a tab close may never remove, in one clause: what keeps it however the person confirms (the one
/// removal's absolute refusals, and ignored files, which the close dialog does not list: Resources › Storage does).
fn never_by_close(work: &crate::disk::removal::Work) -> Option<String> {
    if work.submodules {
        return Some("it holds submodules, whose own work goes with it".into());
    }
    if let Some(operation) = &work.operation {
        return Some(format!("a git {operation} is half done in it"));
    }
    if work.locked {
        return Some("git lists it as locked".into());
    }
    if !work.ignored.is_empty() || !work.ignored_complete {
        let named: Vec<&str> = work
            .ignored
            .iter()
            .take(3)
            .map(|mark| mark.path.as_str())
            .collect();
        return Some(if work.ignored.is_empty() {
            "some files git ignores could not be checked for a copy".into()
        } else {
            format!(
                "{} local file(s) git ignores exist nowhere else ({}); Resources › Storage lists them all",
                work.ignored.len(),
                named.join(", ")
            )
        });
    }
    None
}

/// The checked target of a tab close: a registered linked checkout under one of `roots` (`~/momo/workspaces`, an older
/// Momo's `~/.omp/wt`), still on `branch` (the tab's) when
/// one is named, and not on a branch an earlier Momo saved work to; who it is now and what removing it would lose.
/// Unforced, anything it would lose refuses it (`worktree_dirty`, for the close dialog's second choice). Forced, only
/// its uncommitted changes and commits of its own may go (`remove` approves exactly those, read here); ignored files
/// no other copy holds, submodules, a half-done operation or a lock refuse it either way.
pub async fn removal(
    git: &Git,
    path: &str,
    roots: &[String],
    force: bool,
    branch: Option<&str>,
) -> Result<Removal, Fault> {
    let target = removable_path(roots, path).await.ok_or_else(|| {
        let name = if path.is_empty() { "(no path)" } else { path };
        refuse(
            "worktree_outside_root",
            format!(
                "Refusing to remove {name}: only registered linked worktrees under {} can be removed.",
                roots.join(" or ")
            ),
        )
    })?;
    let path = target.as_str();
    let (primary, _) = registered_linked(git, path).await?;
    let expect = crate::disk::removal::identity(git, path).await?;
    if let Some(branch) = branch
        && expect.branch.as_deref() != Some(branch)
    {
        return Err(refuse(
            "worktree_remove_failed",
            format!(
                "The worktree was kept: {path} is no longer on {branch} ({}).",
                expect.branch.as_deref().unwrap_or("detached")
            ),
        ));
    }
    if expect
        .branch
        .as_deref()
        .is_some_and(crate::disk::saved_branch)
    {
        return Err(refuse(
            "worktree_remove_failed",
            "The worktree was kept: it is on a branch an earlier Momo saved work to.",
        ));
    }
    let work = crate::disk::removal::work(git, &expect, true).await?;
    if let Some(never) = never_by_close(&work) {
        return Err(refuse(
            if force {
                "worktree_remove_failed"
            } else {
                "worktree_dirty"
            },
            format!("Removing this worktree would lose work: {never}."),
        ));
    }
    if !force {
        if !work.dirty.is_empty() {
            let named: Vec<&str> = work
                .dirty
                .iter()
                .take(5)
                .map(|mark| mark.path.as_str())
                .collect();
            return Err(refuse(
                "worktree_dirty",
                format!(
                    "Worktree has {} uncommitted or untracked file(s) ({}).",
                    work.dirty.len(),
                    named.join(", ")
                ),
            ));
        }
        if !work.commits.is_empty() {
            return Err(refuse(
                "worktree_dirty",
                format!(
                    "Removing this worktree would lose work: {} commit(s) no branch, tag or remote holds.",
                    work.commits.len()
                ),
            ));
        }
    }
    Ok(Removal {
        primary,
        path: target,
        expect,
        work,
    })
}

/// omp's service broker keeps its project's folder as its working folder for 3 s after the project's last omp exits
/// (stock launch/broker.ts `DEFAULT_IDLE_GRACE_MS`); a removal right after a tab closed waits that out, with room.
#[cfg(windows)]
const HELD_FOLDER_MS: u64 = 10_000;

/// `git worktree remove <flags> <target>`, every removal of a session's checkout. On Windows git cannot delete a folder
/// some process still has as its working folder (omp's service broker in the moments after its tab closed; omp 19's
/// per-user daemon, which takes the folder of the session that first needed it, for as long as any omp is connected):
/// it empties the folder, drops the worktree from its list ("there's no going back from here", builtin/worktree.c)
/// and fails with `failed to delete '<folder>': Permission denied` after well under a second. The folder left behind,
/// no longer a worktree, is then removed once its holder lets go (within `HELD_FOLDER_MS`), and the answer is git's
/// success. A holder that stays past that leaves only an empty folder, written down for disk care's later pass
/// (`left_behind.rs`), and the answer is success too; a folder with anything still in it, or one the core cannot
/// write down, keeps git's failure: nothing here deletes a file. A worktree git still lists is never touched here.
pub async fn git_remove(
    git: &Git,
    primary: &str,
    flags: &[&str],
    target: &str,
    opts: Opts<'_>,
) -> Result<Output, Fault> {
    let mut args = vec!["worktree", "remove"];
    args.extend_from_slice(flags);
    args.push(target);
    let output = git.run(primary, &args, opts).await?;
    #[cfg(windows)]
    if output.code != 0 && left_behind(git, primary, target).await? {
        let succeeded = || Output {
            code: 0,
            stdout: Vec::new(),
            stderr: String::new(),
            truncated: false,
        };
        let folder = std::path::PathBuf::from(target);
        let held = folder.clone();
        if blocking(move || remove_when_free(&folder, HELD_FOLDER_MS)).await? {
            return Ok(succeeded());
        }
        if let Some(file) = super::left_behind::file()
            && blocking(move || super::left_behind::is_empty_folder(&held)).await?
        {
            let entry = super::left_behind::Entry {
                path: target.to_owned(),
                primary: primary.to_owned(),
            };
            match super::left_behind::record(&file, entry) {
                Ok(()) => {
                    eprintln!(
                        "[left-behind] {target}: removed for git; its empty folder is still some process's working folder and is left for disk care"
                    );
                    return Ok(succeeded());
                }
                Err(error) => eprintln!("[left-behind] {target} not written down: {error}"),
            }
        }
    }
    Ok(output)
}

/// `target` is still there and git no longer lists it as a worktree of `primary`.
#[cfg(windows)]
async fn left_behind(git: &Git, primary: &str, target: &str) -> Result<bool, Fault> {
    let list = git
        .raw(primary, &["worktree", "list", "--porcelain", "-z"])
        .await?;
    if list.code != 0 {
        return Ok(false);
    }
    let listed: Vec<String> = parse::worktree_paths(&list.text())
        .into_iter()
        .map(str::to_owned)
        .collect();
    let target = target.to_owned();
    blocking(move || {
        let Ok(own) = real(&target) else {
            return false;
        };
        !listed
            .iter()
            .any(|path| real(path).is_ok_and(|path| path == own))
    })
    .await
}

/// Removes the folder git emptied once no process holds it, trying until `held_ms` ran out: the holder's exit has no
/// event to wait on. Only an empty folder goes (a plain `remove_dir`, never a walk): anything in it, left by git's
/// failure or written since, stays, and the answer is git's failure.
#[cfg(any(windows, test))]
fn remove_when_free(folder: &Path, held_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(held_ms);
    loop {
        if std::fs::remove_dir(folder).is_ok() {
            return true;
        }
        if !super::left_behind::is_empty_folder(folder) || Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[derive(Serialize)]
pub struct Removed {
    removed: bool,
}

/// The work a confirm may approve: uncommitted changes and commits of its own, never an ignored file.
fn approval_of(work: &crate::disk::removal::Work) -> crate::disk::removal::Approval {
    crate::disk::removal::Approval {
        dirty: work.dirty.clone(),
        ignored: Vec::new(),
        commits: work.commits.clone(),
    }
}

/// One removal through the one strict removal (`disk::removal::remove_workspace`): the worktree still `expect`, its
/// agent branch eligible for retirement only on an ordinary close, never on the
/// session exit path which separately checks its original base commit.
async fn remove_strictly(
    git: &Git,
    path: &str,
    expect: crate::disk::removal::Identity,
    approved: Option<crate::disk::removal::Approval>,
    retire_agent: bool,
) -> Result<(), Fault> {
    let request = crate::disk::removal::Request {
        delete_branch: retire_agent && expect.branch.as_deref().is_some_and(super::agent_branch),
        expect,
        ignored_ok: false,
        approved,
        saved_dir: None,
        maker_token: None,
    };
    match crate::disk::removal::remove_workspace(git, &request).await {
        Ok(_) => Ok(()),
        // The approved work changed: the close dialog reads it again.
        Err(fault) if fault.code == "cancelled" || fault.code == "approval_changed" => Err(fault),
        Err(fault) => Err(refuse(
            "worktree_remove_failed",
            format!("The worktree {path} was kept: {}", fault.message),
        )),
    }
}

/// Keep the other system's registrations and existing locks during every prune.
async fn prune(git: &Git, primary: &str) -> Result<(), Fault> {
    if let Some(pruned) =
        super::prune_guard::guarded(git, primary, git.raw(primary, &["worktree", "prune"])).await
    {
        pruned?;
    }
    Ok(())
}

/// Git removes the worker's own registration with its checkout. A further
/// repository-wide prune must spare any unrelated, temporarily missing tree.
pub async fn prune_retired(git: &Git, primary: &str) -> Result<(), Fault> {
    let pending = git
        .raw(primary, &["worktree", "prune", "--dry-run"])
        .await?;
    if pending.code == 0
        && !pending.truncated
        && pending.stdout.is_empty()
        && pending.stderr.is_empty()
    {
        prune(git, primary).await?;
    }
    Ok(())
}

/// The removal `removal` cleared, by the one strict removal: the checkout goes only while it is still `expect`, with
/// `force` exactly the uncommitted changes and own commits `removal` read (`work`); personal branches stay; git's list is
/// pruned.
pub async fn remove(
    git: &Git,
    primary: &str,
    path: &str,
    expect: crate::disk::removal::Identity,
    work: Option<&crate::disk::removal::Work>,
) -> Result<Removed, Fault> {
    remove_strictly(git, path, expect, work.map(approval_of), true).await?;
    prune(git, primary).await?;
    Ok(Removed { removed: true })
}

/// A worktree omp's `worktree.onStart` made for a session (main's `LifecycleWorktree`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lifecycle {
    path: String,
    branch: String,
    source_cwd: String,
    base_commit: String,
    root: String,
}

/// Whether `dir` is itself a checkout root (a parent repository does not count).
async fn is_checkout_root(git: &Git, dir: &str) -> Result<bool, Fault> {
    let top = read::repo_root(git, dir).await.ok().flatten();
    let dir = dir.to_owned();
    blocking(move || {
        let (Some(top), Ok(own)) = (top, real(&dir)) else {
            return false;
        };
        real(&top).unwrap_or(top) == own
    })
    .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    dirty: bool,
    moved: bool,
    off_branch: bool,
    /// The checkout at the path is not the one the session made: another branch (at the same commit, too), or another
    /// repository's worktree. Never removed, whatever the policy.
    #[serde(skip)]
    not_its: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExitPolicy {
    Keep,
    Ask,
    Remove,
}

impl ExitPolicy {
    fn action(self, state: &State) -> &'static str {
        match self {
            Self::Keep => "keep",
            _ if state.not_its => "keep",
            Self::Remove if !state.dirty && !state.moved && !state.off_branch => "remove",
            Self::Ask | Self::Remove => "prompt",
        }
    }
}

#[derive(Serialize)]
pub struct Snapshot {
    action: &'static str,
    state: State,
    fingerprint: String,
    present: bool,
    /// Who the present worktree is and what removing it would lose (`disk::removal`): the removal goes by these.
    #[serde(skip_serializing_if = "Option::is_none")]
    expect: Option<crate::disk::removal::Identity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    work: Option<crate::disk::removal::Work>,
}

/// One value per part, each followed by a NUL; only ever compared with this process's own answers.
fn hash_parts(parts: &[String]) -> String {
    let mut hasher = DefaultHasher::new();
    for part in parts {
        hasher.write(part.as_bytes());
        hasher.write_u8(0);
    }
    format!("{:016x}", hasher.finish())
}

/// The worktree's state at a session's exit (stock `snapshotSessionWorktree`) and a fingerprint that changes whenever
/// any file, ref or `HEAD` in it does. A missing worktree is not dirty and not off its branch; a deleted branch has
/// not moved; a missing source repository counts as moved, so the branch is never deleted.
pub async fn snapshot(
    git: &Git,
    worktree: &Lifecycle,
    policy: ExitPolicy,
) -> Result<Snapshot, Fault> {
    let mut moved = true;
    let mut tip = None;
    if read::repo_root(git, &worktree.source_cwd)
        .await
        .ok()
        .flatten()
        .is_some()
    {
        let reference = format!("refs/heads/{}", worktree.branch);
        tip = rev_parse(git, &worktree.source_cwd, &reference).await?;
        moved = tip.as_ref().is_some_and(|tip| *tip != worktree.base_commit);
    }
    let tip = tip.unwrap_or_default();
    if !is_checkout_root(git, &worktree.path).await? {
        let state = State {
            dirty: false,
            moved,
            off_branch: false,
            not_its: false,
        };
        return Ok(Snapshot {
            action: policy.action(&state),
            state,
            fingerprint: format!("missing\0{tip}"),
            present: false,
            expect: None,
            work: None,
        });
    }
    let status = git
        .raw(
            &worktree.path,
            &["status", "--porcelain", "-z", "--untracked-files=all"],
        )
        .await?;
    if status.code != 0 {
        let reason = js_trim(&status.stderr);
        let reason = if reason.is_empty() {
            String::new()
        } else {
            format!(": {reason}")
        };
        return Err(Fault::new(
            "git_exit",
            format!("git status failed in {}{reason}", worktree.path),
        ));
    }
    let status = status.text();
    let head = rev_parse(git, &worktree.path, "HEAD").await?;
    // Who it is: a checkout that is no registered linked worktree has no identity, and the removal then keeps it.
    let expect = crate::disk::removal::identity(git, &worktree.path)
        .await
        .ok();
    let not_its = match &expect {
        Some(expect) => {
            !is_the_sessions(git, expect, &worktree.branch, &worktree.source_cwd).await?
        }
        None => false,
    };
    let state = State {
        dirty: !status.is_empty(),
        moved,
        off_branch: not_its || head.as_ref().is_some_and(|head| *head != tip),
        not_its,
    };
    let mut parts = vec![head.unwrap_or_default(), tip, status];
    let root = worktree.path.clone();
    // Porcelain codes do not change when an already-modified file is edited again, so each changed path's size and
    // mtime count too.
    let parts = blocking(move || {
        let stated: Vec<String> = parse::status_v1_paths(&parts[2])
            .into_iter()
            .map(|file| {
                let at = Path::new(&root).join(file.as_ref());
                match disk::stat(&at.to_string_lossy()) {
                    Ok(meta) => format!(
                        "{file}:{}:{}",
                        meta.len(),
                        parse::js_number(disk::mtime_ms(&meta))
                    ),
                    Err(_) => format!("{file}:-"),
                }
            })
            .collect();
        parts.extend(stated);
        parts
    })
    .await?;
    // Its work, for the removal; none for a checkout that is not the session's, so nothing can remove it.
    let expect = expect.filter(|_| !not_its);
    let work = match &expect {
        Some(expect) => Some(crate::disk::removal::work(git, expect, true).await?),
        None => None,
    };
    Ok(Snapshot {
        action: policy.action(&state),
        state,
        fingerprint: hash_parts(&parts),
        present: true,
        expect,
        work,
    })
}

/// Whether `expect` is the worktree a session made: on the session's own `branch` (another branch at the same commit
/// is the person's), in the repository at `repo` by its common git dir (another clone's worktree at the same path and
/// commit is not it).
async fn is_the_sessions(
    git: &Git,
    expect: &crate::disk::removal::Identity,
    branch: &str,
    repo: &str,
) -> Result<bool, Fault> {
    if expect.branch.as_deref() != Some(branch) {
        return Ok(false);
    }
    let theirs = crate::disk::removal::common_dir(git, repo).await?;
    let ours = crate::disk::removal::common_dir(git, &expect.primary).await?;
    Ok(theirs.is_some() && theirs == ours)
}

#[derive(Serialize)]
pub struct SessionRemoval {
    primary: String,
    target: Option<String>,
}

/// A present checkout must pass the same confinement check as a manual removal. A vanished one is only pruned.
pub async fn session_removal(git: &Git, worktree: &Lifecycle) -> Result<SessionRemoval, Fault> {
    let primary = read::primary_root(git, &worktree.source_cwd).await?;
    let target = if is_checkout_root(git, &worktree.path).await? {
        let Some(target) =
            removable_path(std::slice::from_ref(&worktree.root), &worktree.path).await
        else {
            return Err(refuse(
                "worktree_outside_root",
                format!(
                    "Refusing to remove {}: only worktrees under {} can be removed.",
                    worktree.path, worktree.root
                ),
            ));
        };
        Some(target)
    } else {
        None
    };
    Ok(SessionRemoval { primary, target })
}

/// What the exit's removal goes by: who the worktree was at the snapshot the decision used, and, when the person
/// accepted the exit prompt, the work that snapshot read (its uncommitted changes and own commits are approved;
/// ignored files never are).
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ExitPin {
    #[serde(default)]
    pub expect: Option<crate::disk::removal::Identity>,
    #[serde(default)]
    pub approved: Option<crate::disk::removal::Work>,
}

/// Removes the session worktree at `target` (stock `removeSessionWorktree`) through the one strict removal: only
/// while it is still `pin.expect`, and past uncommitted work only when the person accepted it (`pin.approved`, exactly
/// that work). An ignored file no other copy holds, a submodule, a branch an earlier Momo saved work to or anything
/// new keeps it, with the reason. None `target`: it already vanished, git's list is only pruned. Its branch goes only
/// unless it `moved`, at the very commit it was made at (`base_commit`), and only when another branch, tag or remote
/// still holds that commit; never a permanent or saved branch. `path` and `branch` name it in a refusal.
#[allow(clippy::too_many_arguments)]
pub async fn session_remove(
    git: &Git,
    primary: &str,
    path: &str,
    branch: &str,
    base_commit: &str,
    target: Option<&str>,
    moved: bool,
    pin: ExitPin,
) -> Result<(), Fault> {
    let failed = |message: String| refuse("worktree_remove_failed", message);
    if target.is_some() {
        let Some(expect) = pin.expect else {
            return Err(failed(format!(
                "Kept worktree {path}: who it is could not be read; branch '{branch}' kept."
            )));
        };
        if !is_the_sessions(git, &expect, branch, primary).await? {
            return Err(failed(format!(
                "Kept worktree {path}: it is no longer the session's checkout of '{branch}' (another branch or another repository's worktree); branch '{branch}' kept."
            )));
        }
        let approved = pin.approved.as_ref().map(approval_of);
        if let Err(fault) = remove_strictly(git, path, expect, approved, false).await {
            return Err(failed(format!(
                "{}; branch '{branch}' kept.",
                fault.message
            )));
        }
    }
    prune(git, primary).await?;
    if moved || base_commit.is_empty() {
        return Ok(());
    }
    // Its commit is held nowhere else: the branch stays, so nothing is lost.
    if !crate::disk::removal::held_elsewhere(git, primary, branch, base_commit).await? {
        return Ok(());
    }
    // `update-ref -d` at the base commit: a branch that moved since stays; a permanent or saved one is never deleted.
    let reference = format!("refs/heads/{branch}");
    super::branches::delete_at(git, primary, &reference, base_commit).await?;
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::git::run::test_support::git;
    use crate::git::scm::test_support::{repo, sh};

    /// omp's service broker takes its omp's working folder and stays about 3 s after the tab's omp exits, so a worktree
    /// removed right after its tab closed is still some process's working folder. The holder here is that process:
    /// its lifetime (`ping` for about 2 s) is the clock being modelled, nothing the test waits out on its own.
    #[tokio::test]
    async fn removes_a_worktree_a_process_still_holds_as_its_working_folder() {
        let primary = repo("held-worktree");
        let tree = primary.with_file_name(format!(
            "{}-tree",
            primary.file_name().unwrap().to_string_lossy()
        ));
        let _ = std::fs::remove_dir_all(&tree);
        sh(
            &primary,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "held",
                tree.to_str().unwrap(),
            ],
        );
        let expect = crate::disk::removal::identity(&git(), tree.to_str().unwrap())
            .await
            .unwrap();
        let mut holder = std::process::Command::new("cmd")
            .args(["/c", "ping -n 3 127.0.0.1 >NUL"])
            .current_dir(&tree)
            .spawn()
            .unwrap();
        let path = expect.path.clone();
        let removed = remove(&git(), primary.to_str().unwrap(), &path, expect, None).await;
        let _ = holder.wait();
        let listed = sh(&primary, &["worktree", "list", "--porcelain"]);
        assert!(
            removed.is_ok(),
            "{:?}; folder left: {}; listed: {listed}",
            removed.as_ref().err().map(|fault| &fault.message),
            tree.exists()
        );
        assert!(!tree.exists());
        assert!(!listed.contains("refs/heads/held"), "{listed}");
        let _ = std::fs::remove_dir_all(&primary);
    }
}

/// Re-review B1: a session's exit and a tab's close remove a worktree through the one strict removal: an ignored file
/// no other copy holds, a branch an earlier Momo saved work to and a submodule's own work all keep it.
#[cfg(test)]
mod exit_and_close_tests {
    use super::*;
    use crate::disk::removal_tests_support::{real, repo_with, run};
    use crate::git::run::test_support::git;
    use std::path::PathBuf;

    fn temp(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("momo-exit-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        real(&root)
    }

    fn s(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    fn lifecycle(root: &Path, repo: &Path, wt: &Path, branch: &str) -> Lifecycle {
        Lifecycle {
            path: s(wt),
            branch: branch.to_owned(),
            source_cwd: s(repo),
            base_commit: run(repo, &["rev-parse", "main"]).trim().to_owned(),
            root: s(root),
        }
    }

    /// Exits as main does: snapshot, the person accepts a prompt, then the removal by what the snapshot read.
    async fn exit(worktree: &Lifecycle) -> Result<(), Fault> {
        let snapshot = snapshot(&git(), worktree, ExitPolicy::Remove).await?;
        let removal = session_removal(&git(), worktree).await?;
        let approved = if snapshot.action == "prompt" {
            snapshot.work.clone()
        } else {
            None
        };
        session_remove(
            &git(),
            &removal.primary,
            &worktree.path,
            &worktree.branch,
            &worktree.base_commit,
            removal.target.as_deref(),
            snapshot.state.moved,
            ExitPin {
                expect: snapshot.expect,
                approved,
            },
        )
        .await
    }

    #[tokio::test]
    async fn a_session_exit_removes_a_clean_worktree_and_its_unmoved_branch_and_an_accepted_draft()
    {
        let root = temp("clean");
        let (repo, wt) = repo_with(&root, "wt", "session-clean");
        exit(&lifecycle(&root, &repo, &wt, "session-clean"))
            .await
            .unwrap();
        assert!(!wt.exists());
        assert!(
            run(&repo, &["branch", "--list", "session-clean"])
                .trim()
                .is_empty()
        );
        // A draft the exit prompt named and the person accepted goes; something written after it keeps the worktree.
        let (_, drafted) = repo_with(&root, "drafted", "session-draft");
        std::fs::write(drafted.join("draft.md"), "draft\n").unwrap();
        let worktree = lifecycle(&root, &repo, &drafted, "session-draft");
        let snapshot = snapshot(&git(), &worktree, ExitPolicy::Remove)
            .await
            .unwrap();
        assert_eq!(snapshot.action, "prompt");
        std::fs::write(drafted.join("late.md"), "late\n").unwrap();
        let removal = session_removal(&git(), &worktree).await.unwrap();
        let pin = || ExitPin {
            expect: snapshot.expect.clone(),
            approved: snapshot.work.clone(),
        };
        let kept = session_remove(
            &git(),
            &removal.primary,
            &worktree.path,
            &worktree.branch,
            &worktree.base_commit,
            removal.target.as_deref(),
            false,
            pin(),
        )
        .await;
        assert!(kept.is_err() && drafted.join("late.md").exists());
        std::fs::remove_file(drafted.join("late.md")).unwrap();
        session_remove(
            &git(),
            &removal.primary,
            &worktree.path,
            &worktree.branch,
            &worktree.base_commit,
            removal.target.as_deref(),
            false,
            pin(),
        )
        .await
        .unwrap();
        assert!(!drafted.exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn a_session_exit_keeps_an_ignored_file_no_other_copy_holds() {
        let root = temp("env");
        let (repo, wt) = repo_with(&root, "wt", "session");
        std::fs::write(wt.join(".env"), "TOKEN=only-here\n").unwrap();
        let _ = exit(&lifecycle(&root, &repo, &wt, "session")).await;
        assert_eq!(
            std::fs::read_to_string(wt.join(".env")).unwrap(),
            "TOKEN=only-here\n"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn a_session_exit_never_deletes_a_saved_branch() {
        let root = temp("saved");
        let (repo, wt) = repo_with(&root, "wt", "omp/saved/demo");
        let _ = exit(&lifecycle(&root, &repo, &wt, "omp/saved/demo")).await;
        assert!(
            !run(&repo, &["branch", "--list", "omp/saved/demo"])
                .trim()
                .is_empty()
        );
        assert!(wt.exists());
        std::fs::remove_dir_all(&root).ok();
    }

    /// Delta review blocker 1: the session's checkout switched to a branch of the person's own at the same commit, or
    /// its path now holds another clone's worktree at a commit both share. Neither is the worktree the session made:
    /// the exit removes neither, and both branches stay.
    #[tokio::test]
    async fn a_session_exit_keeps_another_branch_or_another_clones_worktree_at_the_same_commit() {
        let root = temp("identity");
        let (repo, wt) = repo_with(&root, "wt", "session-a");
        run(&wt, &["switch", "-q", "-c", "personal-new"]);
        let _ = exit(&lifecycle(&root, &repo, &wt, "session-a")).await;
        assert!(wt.exists());
        for branch in ["personal-new", "session-a"] {
            assert!(
                !run(&repo, &["branch", "--list", branch]).trim().is_empty(),
                "{branch} was deleted"
            );
        }
        let (_, other) = repo_with(&root, "other", "session-b");
        let session = lifecycle(&root, &repo, &other, "session-b");
        run(&repo, &["worktree", "remove", other.to_str().unwrap()]);
        let clone = root.join("clone");
        run(
            &root,
            &[
                "clone",
                "-q",
                repo.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        run(
            &clone,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "session-b",
                other.to_str().unwrap(),
                "origin/main",
            ],
        );
        let _ = exit(&session).await;
        assert!(other.exists(), "the other clone's worktree was removed");
        assert!(
            !run(&clone, &["branch", "--list", "session-b"])
                .trim()
                .is_empty()
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn a_forced_tab_close_never_deletes_a_submodule_draft() {
        let root = temp("submodule");
        let lib = root.join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        run(&lib, &["init", "-q", "-b", "main"]);
        std::fs::write(lib.join("lib.txt"), "lib\n").unwrap();
        run(&lib, &["add", "lib.txt"]);
        run(&lib, &["commit", "-q", "-m", "lib"]);
        let (_, wt) = repo_with(&root, "wt", "with-sub");
        run(
            &wt,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                lib.to_str().unwrap(),
                "lib",
            ],
        );
        run(&wt, &["commit", "-q", "-m", "submodule"]);
        std::fs::write(wt.join("lib/draft.md"), "only in the submodule\n").unwrap();
        if let Ok(cleared) = removal(&git(), &s(&wt), &[s(&root)], true, None).await {
            let _ = remove(
                &git(),
                &cleared.primary,
                &cleared.path,
                cleared.expect,
                Some(&cleared.work),
            )
            .await;
        }
        assert!(wt.join("lib/draft.md").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn a_tab_close_removes_what_it_read_keeps_an_ignored_file_and_a_switched_branch() {
        let root = temp("close");
        let (_, wt) = repo_with(&root, "wt", "tab");
        std::fs::write(wt.join("draft.md"), "draft\n").unwrap();
        let dirty = removal(&git(), &s(&wt), &[s(&root)], false, Some("tab")).await;
        assert_eq!(
            dirty.err().map(|fault| fault.code),
            Some("worktree_dirty".into())
        );
        // The tab's branch is no longer checked out there: kept.
        run(&wt, &["switch", "-q", "-c", "other"]);
        assert!(
            removal(&git(), &s(&wt), &[s(&root)], true, Some("tab"))
                .await
                .is_err()
        );
        run(&wt, &["switch", "-q", "tab"]);
        // An ignored file no other copy holds keeps it, forced too.
        std::fs::write(wt.join(".env"), "TOKEN=only-here\n").unwrap();
        assert!(
            removal(&git(), &s(&wt), &[s(&root)], true, Some("tab"))
                .await
                .is_err()
        );
        std::fs::remove_file(wt.join(".env")).unwrap();
        let cleared = removal(&git(), &s(&wt), &[s(&root)], true, Some("tab"))
            .await
            .unwrap();
        remove(
            &git(),
            &cleared.primary,
            &cleared.path,
            cleared.expect,
            Some(&cleared.work),
        )
        .await
        .unwrap();
        assert!(!wt.exists());
        std::fs::remove_dir_all(&root).ok();
    }
}

/// Review row 34: what git's failed removal leaves behind on Windows goes only as an empty folder; a file in it, left by
/// git or written since, is never deleted by the core.
#[cfg(test)]
mod left_folder_tests {
    use super::remove_when_free;

    #[test]
    fn removes_only_an_empty_folder_and_never_a_file_in_it() {
        let root = std::env::temp_dir().join(format!("momo-left-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let held = root.join("worktree");
        std::fs::create_dir_all(held.join("src")).unwrap();
        std::fs::write(held.join("src/.env"), "TOKEN=written-after-git-checked\n").unwrap();
        assert!(!remove_when_free(&held, 300));
        assert!(held.join("src/.env").exists());
        let empty = root.join("emptied");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(remove_when_free(&empty, 300));
        assert!(!empty.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(test)]
mod fetch_tests {
    use super::*;
    use crate::git::run::test_support::git;
    use crate::git::scm::test_support::{repo_at, sh};
    use std::path::PathBuf;

    #[test]
    fn fetch_cache_releases_idle_keys_but_keeps_waiters_and_recent_successes() {
        let slot = LastFetch::default();
        assert!(!keep_fetch(&slot));
        let waiting = Arc::clone(&slot);
        assert!(keep_fetch(&slot));
        drop(waiting);
        *slot.try_lock().unwrap() = Some(Instant::now());
        assert!(keep_fetch(&slot));
        *slot.try_lock().unwrap() = Some(Instant::now() - FETCH_FRESH);
        assert!(!keep_fetch(&slot));
    }

    /// A bare `origin`, a clone of it (so `origin/HEAD` names `origin/main`), and the repository that pushes to it.
    fn remote_and_clone(name: &str) -> (PathBuf, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("momo-core-wt-fetch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pusher = dir.join("pusher");
        repo_at(&pusher);
        sh(&dir, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        sh(&pusher, &["remote", "add", "origin", "../origin.git"]);
        sh(&pusher, &["push", "-q", "origin", "main"]);
        sh(&dir, &["clone", "-q", "origin.git", "clone"]);
        (pusher, dir.join("clone"))
    }

    fn push_commit(pusher: &Path, subject: &str) -> String {
        sh(pusher, &["commit", "-q", "--allow-empty", "-m", subject]);
        sh(pusher, &["push", "-q", "origin", "main"]);
        sh(pusher, &["rev-parse", "HEAD"])
    }

    fn s(path: &Path) -> &str {
        path.to_str().unwrap()
    }

    #[tokio::test]
    async fn only_an_implicit_momo_worker_starts_at_dev() {
        let (pusher, clone) = remote_and_clone("momo-dev");
        assert_eq!(
            plan(&git(), s(&clone), s(&clone).to_owned(), None)
                .await
                .unwrap()
                .start_point,
            "HEAD"
        );
        let canonical = "https://github.com/seuput-inc/momo.git";
        let bare = pusher.parent().unwrap().join("origin.git");
        sh(
            &clone,
            &[
                "config",
                &format!("url.{}.insteadOf", bare.display()),
                canonical,
            ],
        );
        sh(&clone, &["remote", "set-url", "origin", canonical]);
        sh(
            &pusher,
            &["commit", "-q", "--allow-empty", "-m", "dev work"],
        );
        sh(&pusher, &["push", "-q", "origin", "HEAD:dev"]);
        prefetch(&git(), s(&clone)).await.unwrap();
        let made = plan(&git(), s(&clone), s(&clone).to_owned(), None)
            .await
            .unwrap();
        assert_eq!(
            sh(&clone, &["rev-parse", &made.start_point]),
            sh(&pusher, &["rev-parse", "HEAD"])
        );
        assert_eq!(
            plan(&git(), s(&clone), s(&clone).to_owned(), Some("HEAD"))
                .await
                .unwrap()
                .start_point,
            "HEAD"
        );
        sh(&clone, &["branch", "dev", "origin/dev"]);
        let before = sh(&clone, &["rev-parse", "dev"]);
        session_remove(
            &git(),
            s(&clone),
            "unused",
            "dev",
            &before,
            None,
            false,
            ExitPin::default(),
        )
        .await
        .unwrap();
        assert_eq!(sh(&clone, &["rev-parse", "dev"]), before);
        super::super::branches::drop_landed_remote(&git(), s(&clone), "dev", &before)
            .await
            .unwrap();
        assert_eq!(sh(&bare, &["rev-parse", "dev"]), before);
    }

    #[tokio::test]
    async fn a_default_base_starts_at_the_freshly_fetched_tip_and_a_second_plan_reuses_the_fetch() {
        let (pusher, clone) = remote_and_clone("default");
        let fresh = push_commit(&pusher, "fresh work");
        let made = plan(&git(), s(&clone), s(&clone).to_owned(), Some("default"))
            .await
            .unwrap();
        assert_eq!(made.start_point, "origin/main");
        assert_eq!(sh(&clone, &["rev-parse", "origin/main"]), fresh);
        let base = made.base.unwrap();
        assert_eq!(
            (base.reference.as_str(), base.fetched, base.behind),
            ("origin/main", true, 1)
        );
        assert_eq!(base.subjects, ["fresh work"]);
        assert!(base.error.is_none());
        assert_ne!(
            sh(&clone, &["rev-parse", "main"]),
            fresh,
            "the local branch stays where it was"
        );

        push_commit(&pusher, "later work");
        let again = plan(&git(), s(&clone), s(&clone).to_owned(), Some("default"))
            .await
            .unwrap();
        let base = again.base.unwrap();
        assert_eq!((base.fetched, base.behind), (false, 0));
        assert_eq!(sh(&clone, &["rev-parse", "origin/main"]), fresh);
    }

    #[tokio::test]
    async fn a_prefetch_spares_the_create_that_follows_its_fetch() {
        let (pusher, clone) = remote_and_clone("prefetch");
        let fresh = push_commit(&pusher, "fresh work");
        let fetched = prefetch(&git(), s(&clone)).await.unwrap().unwrap();
        assert_eq!((fetched.fetched, fetched.behind), (true, 1));
        let made = plan(&git(), s(&clone), s(&clone).to_owned(), Some("default"))
            .await
            .unwrap();
        let base = made.base.unwrap();
        assert_eq!((base.fetched, base.behind), (false, 0));
        assert_eq!(sh(&clone, &["rev-parse", made.start_point.as_str()]), fresh);
    }

    #[tokio::test]
    async fn a_head_base_never_fetches() {
        let (pusher, clone) = remote_and_clone("head");
        let before = sh(&clone, &["rev-parse", "origin/main"]);
        push_commit(&pusher, "fresh work");
        let made = plan(&git(), s(&clone), s(&clone).to_owned(), None)
            .await
            .unwrap();
        assert_eq!(made.start_point, "HEAD");
        assert!(made.base.is_none());
        assert_eq!(sh(&clone, &["rev-parse", "origin/main"]), before);
    }

    #[tokio::test]
    async fn an_unreachable_origin_is_reported_and_the_plan_goes_on_from_the_local_ref() {
        let (_pusher, clone) = remote_and_clone("unreachable");
        let before = sh(&clone, &["rev-parse", "origin/main"]);
        sh(
            &clone,
            &["remote", "set-url", "origin", "../no-such-origin.git"],
        );
        let made = plan(&git(), s(&clone), s(&clone).to_owned(), Some("default"))
            .await
            .unwrap();
        assert_eq!(made.start_point, "origin/main");
        let base = made.base.unwrap();
        assert!(!base.fetched);
        assert!(base.error.is_some_and(|error| !error.is_empty()));
        assert_eq!(sh(&clone, &["rev-parse", "origin/main"]), before);
    }
}

#[cfg(test)]
mod add_tests {
    use super::*;
    use crate::git::run::test_support::runner;
    use crate::git::scm::test_support::{repo_at, sh};

    #[test]
    fn worker_retirement_runner_disables_network_and_inherited_selectors() {
        let mut original = Runner::default();
        original.env.insert("GIT_DIR".into(), "elsewhere".into());
        original.env.insert("GIT_INDEX_FILE".into(), "index".into());
        original
            .env
            .insert("GIT_ALLOW_PROTOCOL".into(), "https".into());
        original
            .env
            .insert("GIT_GRAFT_FILE".into(), "elsewhere".into());
        let local = local_runner(original.clone());
        assert_eq!(
            local.env.get("GIT_GRAFT_FILE").map(String::as_str),
            Some("")
        );
        assert!(!local.env.contains_key("GIT_DIR"));
        assert!(!local.env.contains_key("GIT_INDEX_FILE"));
        assert_eq!(local.env["GIT_ALLOW_PROTOCOL"], "");
        assert_eq!(local.env["GIT_NO_LAZY_FETCH"], "1");
        assert_eq!(local.env["GIT_OPTIONAL_LOCKS"], "0");
        assert_eq!(original.env["GIT_ALLOW_PROTOCOL"], "https");
    }

    #[test]
    fn worker_folder_outlives_registration_and_keeps_its_branch() {
        let home = tempfile::tempdir().unwrap();
        let repo = home.path().join("repo");
        let project = crate::paths::workspaces_root(home.path()).join("repo");
        let folder = project.join("agent-a");
        std::fs::create_dir_all(&folder).unwrap();
        let repo = repo.to_str().unwrap();
        std::fs::write(project.join(crate::paths::REPO_MARK), repo).unwrap();
        let remains = |branch| worker_folder_remains(home.path(), repo, branch);
        assert!(remains("momo/agent/agent-a"));
        assert!(remains("momo/agent/../other"));
        assert!(!remains("momo/agent/agent-b"));
        std::fs::remove_file(project.join(crate::paths::REPO_MARK)).unwrap();
        assert!(remains("momo/agent/agent-a"));
        std::fs::remove_dir(&folder).unwrap();
        assert!(!remains("momo/agent/agent-a"));
    }

    #[test]
    fn managed_workers_reject_dot_steps_in_the_original_path() {
        let home = tempfile::tempdir().unwrap();
        let repo = home.path().join("repo");
        let root = crate::paths::workspaces_root(home.path());
        let project = root.join("repo");
        let worker = project.join("worker");
        std::fs::create_dir_all(&worker).unwrap();
        // Even a linked checkout at the workspace root must not pass as "repo/..".
        for folder in [&worker, &root] {
            std::fs::write(folder.join(".git"), "gitdir: admin").unwrap();
        }
        let managed = |path: &Path| managed_worker(home.path(), repo.to_str().unwrap(), path);
        assert!(managed(&worker).is_some());
        assert!(managed(&project.join("./worker")).is_none());
        assert!(managed(&worker.join(".")).is_none());
        assert!(managed(&project.join("..")).is_none());
    }

    #[test]
    fn malformed_worktree_locations_fail_before_mkdir() {
        let invalid = |path| {
            assert_eq!(
                free_folder(Scope::detached(), path).unwrap_err().code,
                "worktree_create_failed"
            );
        };
        invalid(PathBuf::new());
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            invalid(PathBuf::from(std::ffi::OsString::from_vec(vec![0xff])));
        }
    }

    /// A repository with `apps/web`, `docs` and a root file, and its `.momo/sparse` naming `web`.
    fn monorepo(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("momo-core-wt-add-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let primary = dir.join("repo");
        repo_at(&primary);
        for file in ["apps/web/a.txt", "docs/b.txt"] {
            let at = primary.join(file);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, "x\n").unwrap();
        }
        sh(&primary, &["add", "-A"]);
        sh(&primary, &["commit", "-qm", "tree"]);
        std::fs::create_dir_all(primary.join(".momo")).unwrap();
        std::fs::write(primary.join(".momo/sparse"), "[web]\napps/web\n").unwrap();
        primary
    }

    fn params(primary: &Path, sparse: Option<&str>, taken: Vec<String>) -> AddParams {
        let primary = primary.to_str().unwrap().to_owned();
        AddParams {
            git: runner(),
            base_cwd: primary.clone(),
            root: Path::new(&primary)
                .with_file_name("workspaces")
                .to_str()
                .unwrap()
                .into(),
            primary,
            slug: "task".into(),
            branch_prefix: "momo/".into(),
            start_point: "HEAD".into(),
            source: None,
            add_timeout_ms: 60_000,
            sparse: sparse.map(str::to_owned),
            taken,
        }
    }

    #[tokio::test]
    async fn standalone_git_creates_a_workspace_and_removes_a_legacy_checkout() {
        let primary = monorepo("standalone");
        let made = add(params(&primary, None, vec![]), Scope::detached())
            .await
            .unwrap();
        assert_eq!(made.branch, "momo/task");
        assert!(Path::new(&made.path).is_dir());
        let legacy_root = primary.with_file_name(".omp").join("wt");
        let legacy = legacy_root.join("gui-legacy-1234567");
        std::fs::create_dir_all(&legacy_root).unwrap();
        let path = legacy.to_str().unwrap();
        sh(
            &primary,
            &["worktree", "add", "-qb", "gui/legacy", path, "HEAD"],
        );
        let git = crate::git::run::test_support::git();
        let cleared = removal(
            &git,
            path,
            &[legacy_root.to_str().unwrap().into()],
            false,
            Some("gui/legacy"),
        )
        .await
        .unwrap();
        remove(&git, &cleared.primary, &cleared.path, cleared.expect, None)
            .await
            .unwrap();
        assert!(!legacy.exists());
        assert!(Path::new(&made.path).is_dir());
    }

    #[tokio::test]
    async fn allocates_worktrees_around_ref_files_and_directories() {
        for first_agent in [false, true] {
            let primary = monorepo(if first_agent {
                "agent-first"
            } else {
                "gui-first"
            });
            for agent in [first_agent, !first_agent] {
                let mut request = params(&primary, None, vec![]);
                if agent {
                    request.branch_prefix = "momo/agent/".into();
                } else {
                    request.slug = "agent".into();
                }
                let result = add(request, Scope::detached()).await.unwrap();
                assert_eq!(
                    result.branch,
                    if agent {
                        "momo/agent/task"
                    } else {
                        "momo/agent-2"
                    }
                );
            }
        }
        let primary = monorepo("existing-agent");
        sh(&primary, &["branch", "momo/agent"]);
        let mut request = params(&primary, None, vec![]);
        request.branch_prefix = "momo/agent/".into();
        assert_eq!(
            add(request, Scope::detached()).await.unwrap().branch,
            "momo/agent-task"
        );
        let primary = monorepo("blocked-prefix");
        sh(&primary, &["branch", "momo"]);
        let result = add(params(&primary, None, vec![]), Scope::detached())
            .await
            .unwrap();
        assert_eq!(result.branch, "momo-task");
    }

    #[tokio::test]
    async fn a_sparse_preset_checks_out_its_folders_and_a_recorded_folder_is_passed_over() {
        let primary = monorepo("sparse");
        let used = primary
            .with_file_name("workspaces")
            .join("repo")
            .join("task");
        let taken = vec![used.to_str().unwrap().to_owned()];
        let added = add(params(&primary, Some("web"), taken), Scope::detached())
            .await
            .unwrap();
        let path = PathBuf::from(&added.path);
        assert_eq!(
            path,
            primary
                .with_file_name("workspaces")
                .join("repo")
                .join("task-2")
        );
        assert_eq!(added.branch, "momo/task-2");
        assert!(path.join("apps/web/a.txt").exists());
        assert!(
            path.join("README.md").exists(),
            "cone mode keeps root files"
        );
        assert!(!path.join("docs").exists());
        assert!(!used.exists());
    }

    /// Worktrees go to `<root>/<repo>/<name>` with no omp asked; a second repository with the same folder name gets
    /// `<repo>-<hash7>`, and each keeps its own folder from then on.
    #[tokio::test]
    async fn two_repositories_with_one_folder_name_get_a_folder_each() {
        let first = monorepo("same-a");
        let base = first.with_file_name("other");
        let second = base.join("repo");
        repo_at(&second);
        let root = first.with_file_name("workspaces");
        let added = add(params(&first, None, Vec::new()), Scope::detached())
            .await
            .unwrap();
        assert_eq!(PathBuf::from(&added.path), root.join("repo").join("task"));
        assert_eq!(added.branch, "momo/task");
        let real_first = super::real(first.to_str().unwrap()).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("repo").join(crate::paths::REPO_MARK))
                .unwrap()
                .trim(),
            real_first
        );
        let mut other = params(&second, None, Vec::new());
        other.root = root.to_str().unwrap().to_owned();
        let added = add(other, Scope::detached()).await.unwrap();
        let real_second = super::real(second.to_str().unwrap()).unwrap();
        let hashed = root.join(format!("repo-{}", crate::paths::repo_hash(&real_second)));
        assert_eq!(PathBuf::from(&added.path), hashed.join("task"));
        // Each repository finds its own folder again, and a lookup makes nothing.
        assert_eq!(
            repo_workspace(&root, &real_first, false).unwrap(),
            Some(root.join("repo"))
        );
        assert_eq!(
            repo_workspace(&root, &real_second, false).unwrap(),
            Some(hashed)
        );
        let third = base.join("unknown");
        assert_eq!(
            repo_workspace(&root, third.to_str().unwrap(), false).unwrap(),
            None
        );
        assert!(!root.join("unknown").exists());
        let again = add(params(&first, None, Vec::new()), Scope::detached())
            .await
            .unwrap();
        assert_eq!(PathBuf::from(&again.path), root.join("repo").join("task-2"));
    }

    /// A folder of that name with someone else's files, or a link, is never taken over.
    #[test]
    fn a_folder_with_unmarked_files_or_a_link_is_passed_over() {
        let dir = std::env::temp_dir().join(format!("momo-core-wt-held-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("workspaces");
        std::fs::create_dir_all(root.join("app")).unwrap();
        std::fs::write(root.join("app").join("notes.txt"), "mine").unwrap();
        let primary = dir.join("work").join("app");
        let primary = primary.to_str().unwrap();
        let hashed = root.join(format!("app-{}", crate::paths::repo_hash(primary)));
        assert_eq!(
            repo_workspace(&root, primary, true).unwrap(),
            Some(hashed.clone())
        );
        assert_eq!(
            std::fs::read_to_string(root.join("app").join("notes.txt")).unwrap(),
            "mine"
        );
        assert!(!root.join("app").join(crate::paths::REPO_MARK).exists());
        let elsewhere = dir.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let linked = dir.join("linked-root");
        std::fs::create_dir_all(&linked).unwrap();
        let other = dir.join("work").join("lib");
        let other = other.to_str().unwrap();
        if crate::fs::disk::test_symlink(&elsewhere, &linked.join("lib")) {
            let hashed = linked.join(format!("lib-{}", crate::paths::repo_hash(other)));
            assert_eq!(repo_workspace(&linked, other, true).unwrap(), Some(hashed));
            assert!(!elsewhere.join(crate::paths::REPO_MARK).exists());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_unknown_preset_is_refused_before_any_branch_or_folder() {
        let primary = monorepo("unknown");
        let fault = add(params(&primary, Some("api"), Vec::new()), Scope::detached())
            .await
            .err()
            .unwrap();
        assert_eq!(fault.code, "worktree_create_failed");
        assert!(!primary.with_file_name("workspaces").exists());
        let branches = sh(&primary, &["branch", "--list", "momo/*"]);
        assert!(branches.is_empty(), "{branches}");
    }

    #[tokio::test]
    async fn an_unpublished_branch_takes_its_name_and_a_published_one_keeps_it() {
        let primary = monorepo("rename");
        let tree = primary.with_file_name("tree");
        let tree_path = tree.to_str().unwrap();
        sh(
            &primary,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "omp/gui/task-ab12",
                tree_path,
            ],
        );
        sh(&primary, &["branch", "omp/gui/fix-login"]);
        let git = crate::git::run::test_support::git();
        let renamed = rename_unpushed(&git, tree_path, "omp/gui/task-ab12", "omp/gui/fix-login")
            .await
            .unwrap();
        assert_eq!(renamed.as_deref(), Some("omp/gui/fix-login-2"));
        assert_eq!(
            sh(&tree, &["symbolic-ref", "--short", "HEAD"]),
            "omp/gui/fix-login-2"
        );
        let stale = rename_unpushed(&git, tree_path, "omp/gui/task-ab12", "omp/gui/other")
            .await
            .unwrap();
        assert_eq!(stale, None, "a branch no longer out is not renamed");

        sh(
            &primary,
            &[
                "update-ref",
                "refs/remotes/origin/omp/gui/fix-login-2",
                "HEAD",
            ],
        );
        let published = rename_unpushed(&git, tree_path, "omp/gui/fix-login-2", "omp/gui/later")
            .await
            .unwrap();
        assert_eq!(published, None);
        assert_eq!(
            sh(&tree, &["symbolic-ref", "--short", "HEAD"]),
            "omp/gui/fix-login-2"
        );
    }

    #[tokio::test]
    async fn a_named_branch_without_its_own_start_takes_the_create_base() {
        let primary = monorepo("named");
        let older = sh(&primary, &["rev-parse", "HEAD~1"]);
        let mut named = params(&primary, None, Vec::new());
        named.start_point = "HEAD~1".into();
        named.source = Some(Source {
            name: "jinseo/eng-12-fix-login".into(),
            mode: Mode::New,
            remote: None,
            from: None,
        });
        let added = add(named, Scope::detached()).await.unwrap();
        assert_eq!(added.branch, "jinseo/eng-12-fix-login");
        assert_eq!(
            sh(&primary, &["rev-parse", "jinseo/eng-12-fix-login"]),
            older
        );
    }

    #[tokio::test]
    async fn a_push_that_lands_between_the_check_and_the_rename_keeps_the_old_name() {
        let primary = monorepo("rename-race");
        let bare = primary.with_file_name("origin.git");
        sh(&primary, &["init", "-q", "--bare", bare.to_str().unwrap()]);
        sh(
            &primary,
            &["remote", "add", "origin", bare.to_str().unwrap()],
        );
        let tree = primary.with_file_name("tree");
        let tree_path = tree.to_str().unwrap();
        let from = "omp/gui/task-cd34";
        sh(&primary, &["worktree", "add", "-q", "-b", from, tree_path]);
        let git = crate::git::run::test_support::git();

        let raced = rename_unpushed_around(&git, tree_path, from, "omp/gui/fix-race", || {
            sh(&tree, &["push", "-q", "-u", "origin", from]);
        })
        .await
        .unwrap();
        assert_eq!(raced, None);
        assert_eq!(sh(&tree, &["symbolic-ref", "--short", "HEAD"]), from);
        assert!(sh(&primary, &["branch", "--list", "omp/gui/fix-race*"]).is_empty());
        assert_eq!(
            sh(&tree, &["rev-parse", "--abbrev-ref", "@{upstream}"]),
            format!("origin/{from}"),
            "the upstream the push set stays with its branch"
        );

        // Published from elsewhere: no upstream and no remote-tracking ref here, only the remote's own branch.
        let other = "omp/gui/task-ef56";
        let other_tree = primary.with_file_name("tree-2");
        let other_path = other_tree.to_str().unwrap();
        sh(
            &primary,
            &["worktree", "add", "-q", "-b", other, other_path],
        );
        sh(
            &primary,
            &["push", "-q", "origin", &format!("{other}:{other}")],
        );
        sh(
            &primary,
            &["update-ref", "-d", &format!("refs/remotes/origin/{other}")],
        );
        let elsewhere = rename_unpushed(&git, other_path, other, "omp/gui/fix-else")
            .await
            .unwrap();
        assert_eq!(elsewhere, None, "ls-remote finds the branch on origin");

        let fresh = "omp/gui/task-gh78";
        let fresh_tree = primary.with_file_name("tree-3");
        let fresh_path = fresh_tree.to_str().unwrap();
        sh(
            &primary,
            &["worktree", "add", "-q", "-b", fresh, fresh_path],
        );
        let renamed = rename_unpushed(&git, fresh_path, fresh, "omp/gui/fix-fresh")
            .await
            .unwrap();
        assert_eq!(renamed.as_deref(), Some("omp/gui/fix-fresh"));
    }

    #[tokio::test]
    async fn a_work_item_started_again_reuses_its_branch_where_a_new_one_is_refused() {
        let primary = monorepo("reuse");
        let named = |mode| {
            let mut params = params(&primary, None, Vec::new());
            params.source = Some(Source {
                name: "jin/lin-12-fix-login".into(),
                mode,
                remote: None,
                from: None,
            });
            params
        };
        let first = add(named(Mode::Reuse), Scope::detached()).await.unwrap();
        let tree = PathBuf::from(&first.path);
        sh(&tree, &["commit", "-q", "--allow-empty", "-m", "work"]);
        let worked = sh(&tree, &["rev-parse", "HEAD"]);
        sh(&primary, &["worktree", "remove", first.path.as_str()]);

        let refused = add(named(Mode::New), Scope::detached())
            .await
            .err()
            .unwrap();
        assert_eq!(refused.code, "worktree_create_failed");
        let again = add(named(Mode::Reuse), Scope::detached()).await.unwrap();
        assert_eq!(again.branch, "jin/lin-12-fix-login");
        assert_eq!(sh(Path::new(&again.path), &["rev-parse", "HEAD"]), worked);
    }
}
