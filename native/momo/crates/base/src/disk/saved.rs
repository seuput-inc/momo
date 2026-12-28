//! The build output disk care drops, and the worktrees an earlier Momo saved, put back on request (was the disk and
//! git work of `src/main/disk/saved-worktrees.ts`). Main supplies the repository's seeding and setup hook between
//! checkout and restore.
//!
//! - `drop`: the regenerable entries go, each measured first.
//! - `checkout`, `restore`, `forget`: a restore of a saved worktree (its `momo/saved/…` branch and private archive).
//!
//! Nothing saves or archives a worktree any more: a removal is a real deletion (the owner's rule, 1 Dec 2026). The
//! save steps were taken out; the records, branches and archives an earlier Momo made stay until restored.

pub(super) mod entry;
pub(super) mod recovery;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::sizes;
#[cfg(test)]
use super::tree::make_dirs;
use super::tree::{self, fault, relative_entries, remove, under};
use crate::fs::order::js_trim;
use crate::git::read::blocking;
use crate::git::run::Git;
use crate::run::Opts;
use crate::server::{Fault, Scope};

/// A worktree whose private archive would be this big is kept, not saved.
const ARCHIVE_MAX_BYTES: u64 = 512 * 1024 * 1024;
/// The slow gits of a save and a restore (`add -A` of a big tree, `worktree add`, `worktree remove`).
const SLOW_MS: u64 = 300_000;
/// Why a worktree is left in place (`KeepWorktree`); main logs it.
pub fn keep(reason: impl Into<String>) -> Fault {
    Fault::new("keep_worktree", reason)
}

/// One archived file, as `manifest.json` lists it.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Archived {
    path: String,
    mode: u32,
    size: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    link: bool,
    /// A tracked file whose change was kept out of the saved commit (a secret): a restore writes it over HEAD's copy.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    overwrite: bool,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    worktree: String,
    files: Vec<Archived>,
}

// The archive writer an earlier Momo's save used; tests seed the archives a restore reads with it.

/// `lstat`'s permission bits; on Windows what libuv makes of the read-only attribute.
#[cfg(test)]
fn mode_of(meta: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o777
    }
    #[cfg(not(unix))]
    {
        if meta.permissions().readonly() {
            0o444
        } else {
            0o666
        }
    }
}

/// The files under `relative` (a file itself, or every file of a folder, names in JavaScript's sort order), as node
/// named them: a name that is not UTF-8 reads lossily and then cannot be found, which fails the walk.
#[cfg(test)]
fn walk_files(root: &str, relative: &str, out: &mut Vec<Archived>) -> Result<(), Fault> {
    let path = under(root, relative);
    let meta = std::fs::symlink_metadata(&path).map_err(|error| fault(&error, "lstat", &path))?;
    if meta.is_dir() {
        let mut names: Vec<String> = crate::fs::disk::entries(&path)
            .map_err(|error| fault(&error, "scandir", &path))?
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        for name in names {
            walk_files(root, &format!("{relative}/{name}"), out)?;
        }
        return Ok(());
    }
    out.push(Archived {
        path: relative.to_owned(),
        mode: mode_of(&meta),
        size: tree::entry_size(&path, &meta)?,
        link: meta.file_type().is_symlink(),
        overwrite: false,
    });
    Ok(())
}

/// Copies `entries` (relative to `worktree`; a directory ends in `/`) into the archive folder `dir`: clones where the
/// volume allows, links as links, then 0600 in 0700 folders with the original modes kept in `manifest.json`. Verified
/// by walking both sides; a mismatch or a failure removes the half archive (not after a cancel) and fails.
#[cfg(test)]
pub fn write_archive(
    worktree: &str,
    entries: &[String],
    dir: &str,
    overwrite: &[String],
    scope: &Scope,
) -> Result<(usize, u64), Fault> {
    relative_entries(entries.iter().chain(overwrite).map(String::as_str))?;
    let mut source = Vec::new();
    for entry in entries {
        tree::live(scope)?;
        walk_files(worktree, entry.trim_end_matches('/'), &mut source)?;
    }
    for file in &mut source {
        file.overwrite = overwrite.contains(&file.path);
    }
    let bytes: u64 = source.iter().map(|file| file.size).sum();
    if bytes > ARCHIVE_MAX_BYTES {
        return Err(keep(format!(
            "files no tool makes again take {bytes} bytes, more than the archive takes"
        )));
    }
    if source.is_empty() {
        return Ok((0, 0));
    }
    let files = Path::new(dir).join("files");
    let written = (|| {
        make_dirs(&files, 0o700)?;
        for file in &source {
            tree::live(scope)?;
            let target = under(&files.to_string_lossy(), &file.path);
            if let Some(parent) = target.parent() {
                make_dirs(parent, 0o700)?;
            }
            let from = under(worktree, &file.path);
            if file.link {
                tree::symlink(&tree::read_link(&from)?, &target)?;
            } else {
                tree::copy(&from, &target)?;
                tree::chmod(&target, 0o600)?;
            }
        }
        let mut copied = Vec::new();
        for file in &source {
            walk_files(&files.to_string_lossy(), &file.path, &mut copied)?;
        }
        let same = copied.len() == source.len()
            && copied
                .iter()
                .zip(&source)
                .all(|(copy, file)| copy.path == file.path && copy.size == file.size);
        if !same {
            return Err(Fault::new(
                "archive_mismatch",
                format!("the archive of {worktree} does not match its files"),
            ));
        }
        tree::live(scope)?;
        let manifest = Manifest {
            worktree: worktree.to_owned(),
            files: source.clone(),
        };
        let mut text = serde_json::to_string_pretty(&manifest).map_err(Fault::internal)?;
        text.push('\n');
        write_private(&Path::new(dir).join("manifest.json"), text.as_bytes())
    })();
    if let Err(error) = written {
        if !scope.cancelled() {
            let _ = remove(Path::new(dir), false, scope);
        }
        return Err(error);
    }
    Ok((source.len(), bytes))
}

/// `writeFile(path, bytes, { mode: 0o600 })`.
#[cfg(test)]
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), Fault> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options
        .open(path)
        .map_err(|error| fault(&error, "open", path))?;
    std::io::Write::write_all(&mut file, bytes).map_err(|error| fault(&error, "write", path))
}

/// The regenerable entries of a worktree to drop, each with the rule that proved it.
#[derive(Deserialize)]
pub struct Droppable {
    pub(super) path: String,
    pub(super) reason: String,
}

#[derive(Serialize)]
pub struct Dropped {
    path: String,
    pub(super) bytes: u64,
    reason: String,
}

/// How long after the install's receipt a file in a package may have been written and still count as the install's:
/// an extraction writes a package's files within moments of each other.
const INSTALLED_WITHIN: std::time::Duration = std::time::Duration::from_secs(60);
/// What a package manager writes at the top of `node_modules` when an install ends (npm, yarn 1, pnpm, yarn berry).
pub(super) const INSTALL_MARKERS: [&str; 4] = [
    ".package-lock.json",
    ".yarn-integrity",
    ".modules.yaml",
    ".yarn-state.yml",
];

/// When the install that made the `node_modules` at `folder` ended (`installed_untouched`), or none.
pub(super) fn install_receipt(folder: &Path) -> Option<std::time::SystemTime> {
    let marker = INSTALL_MARKERS
        .iter()
        .filter_map(|name| {
            let at = folder.join(name);
            std::fs::symlink_metadata(&at)
                .ok()
                .filter(std::fs::Metadata::is_file)
                .and_then(|meta| meta.modified().ok())
        })
        .max();
    marker.or_else(|| {
        let bin = folder.join(".bin");
        std::fs::symlink_metadata(&bin)
            .ok()
            .filter(std::fs::Metadata::is_dir)
            .and_then(|meta| meta.modified().ok())
    })
}

/// Whether the `node_modules` at `folder` is still what its install wrote, so its lockfile makes it again: every
/// regular file in a package (a folder holding a `package.json`, nested ones included) is no newer than
/// `INSTALLED_WITHIN` after the project's install receipt: the newest install marker at the top of `node_modules`, or,
/// for a manager that writes none (bun), the time the install last linked its `.bin`. Never a package's own
/// `package.json`: editing it (its `exports` patched) is a change of the person's, not install evidence. A file someone
/// patched by hand later, a file in a top-level folder that is no package (outside the tools' own dot folders and files
/// at the top), no receipt at all, or anything that cannot be read says no: disk care then keeps the whole folder.
/// Links are not followed. Only the build sweep can prove that a later write is generated output. It
/// checks all late files in a directory together against the tool's own record, through a directory handle.
pub(super) fn installed_untouched(
    folder: &Path,
    receipt: std::time::SystemTime,
    generated: impl Fn(&Path, &Path, &[std::ffi::OsString]) -> bool,
) -> bool {
    use std::time::SystemTime;
    let installed = receipt + INSTALLED_WITHIN;
    // (folder, the newest time a file in it may carry; none outside any package, whether that is allowed)
    let mut stack: Vec<(PathBuf, Option<SystemTime>, bool)> = vec![(folder.to_owned(), None, true)];
    while let Some((dir, inherited, tool_or_top)) = stack.pop() {
        let package = match std::fs::symlink_metadata(dir.join("package.json")) {
            Ok(meta) if meta.is_file() => true,
            Ok(_) => return false,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => return false,
        };
        let limit = if package { Some(installed) } else { inherited };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return false;
        };
        let top = dir == folder;
        let mut later = Vec::new();
        for entry in entries {
            let Ok(entry) = entry else {
                return false;
            };
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                return false;
            };
            let dot = entry.file_name().to_string_lossy().starts_with('.');
            if meta.is_dir() {
                // A tool's own folder at the top (`.bin`, `.cache`) holds no package of its own work; pnpm's
                // `.pnpm` holds packages, which their `package.json` makes count.
                stack.push((entry.path(), limit, if top { dot } else { tool_or_top }));
            } else if meta.is_file() {
                match limit {
                    Some(limit) => {
                        let Ok(at) = meta.modified() else {
                            return false;
                        };
                        if at > limit {
                            later.push(entry.file_name());
                        }
                    }
                    None if top || tool_or_top => {}
                    None => return false,
                }
            }
        }
        if !later.is_empty() && !generated(folder, &dir, &later) {
            return false;
        }
    }
    true
}

/// `dropArtifacts`: each entry measured (a full walk), then removed (`rm -rf` with node's three retries). A lockfile's
/// `node_modules` someone changed after its install stays (`installed_untouched`): the lockfile would not make that
/// change again.
pub fn drop_entries(
    worktree: &str,
    entries: Vec<Droppable>,
    scope: &Scope,
) -> Result<Vec<Dropped>, Fault> {
    relative_entries(entries.iter().map(|entry| entry.path.as_str()))?;
    let mut dropped = Vec::new();
    for entry in entries {
        let target = under(worktree, entry.path.trim_end_matches('/'));
        if entry.reason == "lockfile-dependencies"
            && !install_receipt(&target)
                .is_some_and(|receipt| installed_untouched(&target, receipt, |_, _, _| false))
        {
            eprintln!("[disk-care] kept {}: changed after its install", entry.path);
            continue;
        }
        let bytes = sizes::measure(&target, None, 0.0, scope)?.bytes;
        remove(&target, true, scope)?;
        dropped.push(Dropped {
            path: entry.path,
            bytes,
            reason: entry.reason,
        });
    }
    Ok(dropped)
}

/// A restore's checkout: the saved worktree's record as main keeps it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Checkout {
    path: String,
    repo: String,
    branch: Option<String>,
    head: String,
    saved_branch: Option<String>,
    staged: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckedOut {
    on_branch: bool,
    root: entry::RootId,
}

/// Saved paths name the physical worktree. A missing leaf cannot be
/// canonicalized, so walk from the volume root without following links or
/// junctions, including when recreating missing parents before git runs.
fn destination(path: &Path, create_parents: bool) -> Result<Option<entry::Kind>, Fault> {
    let root = path
        .ancestors()
        .last()
        .filter(|p| p.is_absolute())
        .ok_or_else(|| keep("the saved checkout path is not absolute"))?;
    let relative = path.strip_prefix(root).map_err(Fault::internal)?;
    let dest = match entry::Entry::at(root, relative, create_parents) {
        Ok(dest) => dest,
        Err(e) if !create_parents && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(fault(&e, "open", path)),
    };
    match dest.kind() {
        Ok(kind) => Ok(Some(kind)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(fault(&e, "open", path)),
    }
}

/// `git worktree add` at the old path, on its branch when the branch still points where it did and no other worktree
/// has it checked out, else detached at the saved HEAD; then the saved changes as uncommitted work and what was staged
/// back in the index. The directory identity holds across main's seeding and setup hook. A folder already at the path
/// is refused (`path_exists`) unless it is this record's own checkout a restore made and never finished, untouched
/// since (`unfinished_checkout`); that one is taken up where it stopped.
pub async fn checkout(git: &Git, record: Checkout) -> Result<CheckedOut, Fault> {
    let path = PathBuf::from(&record.path);
    let found = blocking(move || destination(&path, false)).await??;
    let exists = || {
        Fault::new(
            "path_exists",
            format!("{} already exists; nothing was restored.", record.path),
        )
    };
    // The saved work's commit, when it differs from HEAD (else there is no work to put back).
    let saved_sha = match &record.saved_branch {
        Some(saved_branch) => {
            let reference = format!("refs/heads/{saved_branch}");
            let sha =
                js_trim(&git.text(&record.repo, &["rev-parse", &reference]).await?).to_owned();
            (sha != record.head).then_some(sha)
        }
        None => None,
    };
    let (on_branch, stage) = match found {
        None => (add_checkout(git, &record).await?, Stage::Added),
        Some(entry::Kind::Directory) => unfinished_checkout(git, &record, saved_sha.as_deref())
            .await?
            .ok_or_else(exists)?,
        Some(_) => return Err(exists()),
    };
    if let (Some(saved_sha), Stage::Added) = (&saved_sha, stage) {
        // Two-tree read-tree moves the working tree from HEAD to the saved commit (deletions too); the reset puts the
        // index back on HEAD, so the saved work is uncommitted again; then what was staged goes back into the index
        // alone (read-tree without -u leaves the working tree as it is).
        git.text(&record.path, &["read-tree", "-m", "-u", "HEAD", saved_sha])
            .await?;
        git.text(&record.path, &["reset", "-q"]).await?;
        if let Some(staged) = &record.staged {
            git.text(&record.path, &["read-tree", staged]).await?;
        }
    }
    let path = PathBuf::from(record.path);
    let root = blocking(move || {
        entry::directory(&path)
            .and_then(|f| entry::identity(&f))
            .map_err(|e| fault(&e, "open", &path))
    })
    .await??;
    Ok(CheckedOut { on_branch, root })
}

/// How far a restore's checkout got: made (or found exactly as `worktree add` made it), so the saved work still goes
/// in; or holding the saved work and staged index already.
#[derive(Clone, Copy)]
enum Stage {
    Added,
    Done,
}

/// Whether the folder at `record.path` is this record's own checkout from a restore that never finished (the app quit
/// while the restore waited for the setup question, the W01 delta review's B2), untouched since: a linked worktree of
/// `record.repo` whose top level is that very folder, at the saved HEAD, on the branch or detached exactly as
/// `add_checkout` puts it now, holding either HEAD's tree alone or exactly the saved work with the staged index
/// (`holds_work`), nothing else staged, edited or added. `Some((on_branch, stage))` then; None for anything else
/// (another folder, repository, branch or commit, or any change of the person's, the cross-review of 2820b8d's
/// blocker 1), which the restore never touches.
async fn unfinished_checkout(
    git: &Git,
    record: &Checkout,
    saved_sha: Option<&str>,
) -> Result<Option<(bool, Stage)>, Fault> {
    let here = git
        .raw(
            &record.path,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--git-dir",
                "--git-common-dir",
                "HEAD",
            ],
        )
        .await?;
    let repo = git
        .raw(
            &record.repo,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .await?;
    if here.code != 0 || repo.code != 0 {
        return Ok(None);
    }
    let here = here.text();
    let [top, git_dir, common, head] = here.lines().map(js_trim).collect::<Vec<_>>()[..] else {
        return Ok(None);
    };
    let same = |a: &str, b: &str| {
        matches!(
            (std::fs::canonicalize(a), std::fs::canonicalize(b)),
            (Ok(a), Ok(b)) if a == b
        )
    };
    let (top, git_dir, common, repo_common, path) = (
        top.to_owned(),
        git_dir.to_owned(),
        common.to_owned(),
        js_trim(&repo.text()).to_owned(),
        record.path.clone(),
    );
    let ours = blocking(move || {
        same(&top, &path) && same(&common, &repo_common) && !same(&git_dir, &common)
    })
    .await?;
    if !ours || head != record.head {
        return Ok(None);
    }
    let symbolic = git
        .raw(&record.path, &["symbolic-ref", "-q", "HEAD"])
        .await?;
    let on = js_trim(&symbolic.text()).to_owned();
    let on_branch = match (symbolic.code, &record.branch) {
        (0, Some(branch)) if on == format!("refs/heads/{branch}") => true,
        // Detached as `add_checkout` leaves it: a record without a branch, or one whose branch moved, went or is
        // checked out in another worktree (this one is detached, so it holds no branch).
        (1, None) => false,
        (1, Some(branch)) if !branch_free_at_head(git, record, branch).await? => false,
        _ => return Ok(None),
    };
    if pristine(git, &record.path).await? {
        return Ok(Some((on_branch, Stage::Added)));
    }
    let Some(saved_sha) = saved_sha else {
        return Ok(None);
    };
    let branch = record.branch.as_deref().filter(|_| on_branch);
    let staged = record.staged.as_deref();
    let holds = holds_work(
        git,
        &record.path,
        branch,
        &record.head,
        staged,
        saved_sha,
        &[],
    )
    .await?;
    Ok(holds.then_some((on_branch, Stage::Done)))
}

/// Whether the worktree at `path` holds nothing but HEAD's tree (no change, staged or not, and no untracked file).
async fn pristine(git: &Git, path: &str) -> Result<bool, Fault> {
    let status = git
        .text(
            path,
            &["status", "--porcelain", "-z", "--untracked-files=all"],
        )
        .await?;
    Ok(status.is_empty())
}

/// Whether `branch` still points at the saved HEAD and no worktree has it checked out: `add_checkout` then puts the
/// restore on it.
async fn branch_free_at_head(git: &Git, record: &Checkout, branch: &str) -> Result<bool, Fault> {
    let reference = format!("refs/heads/{branch}");
    let tip = git
        .raw(
            &record.repo,
            &["rev-parse", "--verify", "--quiet", &reference],
        )
        .await?
        .text();
    let list = git
        .text(&record.repo, &["worktree", "list", "--porcelain"])
        .await?;
    Ok(js_trim(&tip) == record.head && !list.contains(&format!("branch {reference}\n")))
}

/// The restore's new checkout at the record's path; whether it is on the saved branch.
async fn add_checkout(git: &Git, record: &Checkout) -> Result<bool, Fault> {
    let on_branch = match &record.branch {
        Some(branch) => branch_free_at_head(git, record, branch).await?,
        None => false,
    };
    let path = PathBuf::from(&record.path);
    if blocking(move || destination(&path, true)).await??.is_some() {
        return Err(keep("the checkout path was taken during restore"));
    }
    let args: Vec<&str> = match (&record.branch, on_branch) {
        (Some(branch), true) => vec!["worktree", "add", &record.path, branch],
        _ => vec!["worktree", "add", "--detach", &record.path, &record.head],
    };
    let opts = Opts {
        timeout_ms: Some(SLOW_MS),
        ..Opts::default()
    };
    let added = git.run(&record.repo, &args, opts).await?;
    if added.code != 0 {
        return Err(Fault::new(
            "git_exit",
            format!("git worktree add failed: {}", js_trim(&added.stderr)),
        ));
    }
    Ok(on_branch)
}

/// Includes individual files added inside an ignored directory since its archive was made; collapsed status cannot.
pub(super) async fn private_files(
    git: &Git,
    path: &str,
    regenerable: &[String],
) -> Result<Option<Vec<u8>>, Fault> {
    let specs: Vec<_> = regenerable
        .iter()
        .map(|p| format!(":(exclude,literal){}", p.trim_end_matches('/')))
        .collect();
    let mut args = vec![
        "ls-files",
        "-z",
        "--others",
        "--ignored",
        "--exclude-standard",
        "--",
        ".",
    ];
    args.extend(specs.iter().map(String::as_str));
    let out = git.raw(path, &args).await?;
    Ok((out.code == 0 && !out.truncated).then_some(out.stdout))
}

/// A request's own temp folder (`<temp>/<prefix>XXXXXX`), removed when dropped: after the git that used it exited
/// (`run` returns only then), inside the request, also after a failure or a cancel.
struct Scratch(PathBuf);

impl Scratch {
    async fn new(prefix: &'static str) -> Result<Scratch, Fault> {
        blocking(move || crate::fs::disk::make_temp_dir(prefix))
            .await?
            .map(Scratch)
            .map_err(|error| error.fault(crate::fs::error::Codes::None))
    }

    fn index(&self) -> String {
        self.0.join("index").to_string_lossy().into_owned()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Re-read the real index and working bytes without `add` (which could write a newly introduced credential to git).
/// The scratch index names the saved tree, including files that are still untracked in the person's checkout.
pub(super) async fn holds_work(
    git: &Git,
    path: &str,
    branch: Option<&str>,
    head: &str,
    staged: Option<&str>,
    tree: &str,
    exclude: &[String],
) -> Result<bool, Fault> {
    let current = git.raw(path, &["symbolic-ref", "--quiet", "HEAD"]).await?;
    let same_branch = match branch {
        Some(branch) => {
            current.code == 0
                && js_trim(&current.text()).strip_prefix("refs/heads/") == Some(branch)
        }
        None => current.code == 1,
    };
    if !same_branch {
        return Ok(false);
    }
    let at = git.raw(path, &["rev-parse", "--verify", "HEAD"]).await?;
    if at.code != 0 || js_trim(&at.text()) != head {
        return Ok(false);
    }
    let index = git
        .raw(
            path,
            &[
                "diff",
                "--cached",
                "--quiet",
                "--no-ext-diff",
                "--no-textconv",
                staged.unwrap_or(head),
                "--",
            ],
        )
        .await?;
    if index.code != 0 {
        return Ok(false);
    }
    let scratch = Scratch::new("momo-save-proof-").await?;
    let index = scratch.index();
    let env = [("GIT_INDEX_FILE", index.as_str())];
    let run = async |args: &[&str]| {
        git.run(
            path,
            args,
            Opts {
                env: &env,
                timeout_ms: Some(SLOW_MS),
                ..Opts::default()
            },
        )
        .await
    };
    if run(&["read-tree", tree]).await?.code != 0 {
        return Ok(false);
    }
    let pathspecs: Vec<_> = exclude
        .iter()
        .map(|p| format!(":(exclude,literal){}", p.trim_end_matches('/')))
        .collect();
    let mut diff = vec![
        "diff",
        "--quiet",
        "--no-ext-diff",
        "--no-textconv",
        tree,
        "--",
        ".",
    ];
    diff.extend(pathspecs.iter().map(String::as_str));
    if run(&diff).await?.code != 0 {
        return Ok(false);
    }
    let mut others = vec![
        "ls-files",
        "--others",
        "--exclude-standard",
        "-z",
        "--",
        ".",
    ];
    others.extend(pathspecs.iter().map(String::as_str));
    let extra = run(&others).await?;
    Ok(extra.code == 0 && !extra.truncated && extra.stdout.is_empty())
}

/// The archive folder of a record that is gone.
pub fn forget(archive_dir: &str, scope: &Scope) -> Result<(), Fault> {
    tree::remove(Path::new(archive_dir), false, scope)
}

#[cfg(test)]
mod tests {
    use super::recovery::restore;
    use super::*;
    use std::fs;

    /// Writes `text` to `file` and dates it `ago` before now.
    fn written(file: &Path, text: &str, ago: std::time::Duration) {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
        let at = std::time::SystemTime::now() - ago;
        fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    /// Re-review B11: a `node_modules` someone patched by hand after it was installed is not what the lockfile makes
    /// again: disk care keeps it. One nobody touched since its install still goes.
    #[test]
    fn keeps_a_node_modules_patched_after_its_install_and_drops_an_untouched_one() {
        let dir = std::env::temp_dir().join(format!("momo-core-patched-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let installed = std::time::Duration::from_secs(4 * 86_400);
        let scope = Scope::detached();
        let entry = || Droppable {
            path: "node_modules/".into(),
            reason: "lockfile-dependencies".into(),
        };
        let patched = dir.join("patched");
        for file in ["package.json", "index.js"] {
            written(
                &patched.join("node_modules/left-pad").join(file),
                "{}",
                installed,
            );
        }
        written(
            &patched.join("node_modules/left-pad/index.js"),
            "// patched by hand\n",
            std::time::Duration::from_secs(86_400),
        );
        let dropped = drop_entries(&patched.to_string_lossy(), vec![entry()], &scope).unwrap();
        assert!(dropped.is_empty(), "{:?}", dropped.len());
        assert_eq!(
            fs::read_to_string(patched.join("node_modules/left-pad/index.js")).unwrap(),
            "// patched by hand\n"
        );
        let untouched = dir.join("untouched");
        for file in [
            ".package-lock.json",
            "left-pad/package.json",
            "left-pad/index.js",
        ] {
            written(&untouched.join("node_modules").join(file), "{}", installed);
        }
        let dropped = drop_entries(&untouched.to_string_lossy(), vec![entry()], &scope).unwrap();
        assert_eq!(dropped.len(), 1);
        assert!(!untouched.join("node_modules").exists());
        fs::remove_dir_all(&dir).ok();
    }

    /// Delta review blocker 6: an installed package's own `package.json` edited by hand after the install (its
    /// `exports` patched) is not install evidence: only the project's install receipt at the top of `node_modules`
    /// dates the install, so the edit is newer than it and the folder stays. Nothing that dates the install: kept.
    #[test]
    fn keeps_a_node_modules_whose_package_manifest_was_patched_after_its_install() {
        let dir = std::env::temp_dir().join(format!("momo-core-manifest-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let installed = std::time::Duration::from_secs(3 * 86_400);
        let scope = Scope::detached();
        let entry = || Droppable {
            path: "node_modules/".into(),
            reason: "lockfile-dependencies".into(),
        };
        let patched = dir.join("patched");
        for file in [
            ".package-lock.json",
            "left-pad/package.json",
            "left-pad/index.js",
        ] {
            written(&patched.join("node_modules").join(file), "{}", installed);
        }
        let manifest = patched.join("node_modules/left-pad/package.json");
        written(
            &manifest,
            "{\"exports\":\"./patched.js\"}",
            std::time::Duration::ZERO,
        );
        let dropped = drop_entries(&patched.to_string_lossy(), vec![entry()], &scope).unwrap();
        assert!(dropped.is_empty(), "{:?}", dropped.len());
        assert_eq!(
            fs::read_to_string(&manifest).unwrap(),
            "{\"exports\":\"./patched.js\"}"
        );
        let undated = dir.join("undated");
        for file in ["left-pad/package.json", "left-pad/index.js"] {
            written(&undated.join("node_modules").join(file), "{}", installed);
        }
        let dropped = drop_entries(&undated.to_string_lossy(), vec![entry()], &scope).unwrap();
        assert!(dropped.is_empty(), "{:?}", dropped.len());
        assert!(undated.join("node_modules/left-pad/index.js").exists());
        fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn archives_files_and_links_privately_and_puts_them_back() {
        let dir = std::env::temp_dir().join(format!("momo-core-archive-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let worktree = dir.join("wt");
        fs::create_dir_all(worktree.join("data/b")).unwrap();
        fs::write(worktree.join(".env"), "A=1\n").unwrap();
        fs::write(worktree.join("data/z.db"), "z").unwrap();
        fs::write(worktree.join("data/b/a.db"), "a").unwrap();
        std::os::unix::fs::symlink("../.env", worktree.join("data/link")).unwrap();
        let archive = dir.join("saved/one");
        let wt = worktree.to_string_lossy().into_owned();
        let scope = Scope::detached();
        let (files, bytes) = write_archive(
            &wt,
            &[".env".into(), "data/".into()],
            &archive.to_string_lossy(),
            &[".env".into()],
            &scope,
        )
        .unwrap();
        assert_eq!((files, bytes), (4, 4 + 1 + 1 + 7));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&archive).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(archive.join("files/.env"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let manifest: Manifest =
            serde_json::from_slice(&fs::read(archive.join("manifest.json")).unwrap()).unwrap();
        let paths: Vec<_> = manifest
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect();
        assert_eq!(paths, [".env", "data/b/a.db", "data/link", "data/z.db"]);
        assert!(manifest.files[0].overwrite && manifest.files[2].link);
        fs::remove_dir_all(&archive).unwrap();

        write_archive(
            &wt,
            &[".env".into(), "data/".into()],
            &archive.to_string_lossy(),
            &[],
            &scope,
        )
        .unwrap();
        fs::remove_dir_all(&worktree).unwrap();
        fs::create_dir_all(&worktree).unwrap();
        fs::write(worktree.join(".env"), "DEFAULT=1\n").unwrap();
        assert_eq!(
            restore(
                &wt,
                &entry::directory(&worktree).unwrap(),
                &archive.to_string_lossy(),
                (files, bytes),
                &mut Vec::new(),
                &scope
            )
            .unwrap(),
            (4, 0)
        );
        assert_eq!(fs::read_to_string(worktree.join(".env")).unwrap(), "A=1\n");
        assert_eq!(
            fs::read_to_string(worktree.join(".env.momo-before-restore")).unwrap(),
            "DEFAULT=1\n"
        );
        assert_eq!(
            fs::read_link(worktree.join("data/link")).unwrap(),
            Path::new("../.env")
        );
        assert_eq!(
            restore(
                &wt,
                &entry::directory(&worktree).unwrap(),
                &archive.to_string_lossy(),
                (files, bytes),
                &mut Vec::new(),
                &scope
            )
            .unwrap(),
            (4, 0),
            "identical files count"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn archives_and_restores_windows_links_and_readonly_files() {
        use std::os::windows::fs::{symlink_dir, symlink_file};
        let dir =
            std::env::temp_dir().join(format!("momo-core-archive-windows-{}", std::process::id()));
        let worktree = dir.join("wt");
        let outside = dir.join("outside");
        fs::create_dir_all(&worktree).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("kept"), "kept").unwrap();
        fs::write(worktree.join("readonly"), "original").unwrap();
        tree::chmod(&worktree.join("readonly"), 0o444).unwrap();
        symlink_dir(&outside, worktree.join("dir-link")).unwrap();
        symlink_file(outside.join("kept"), worktree.join("file-link")).unwrap();
        let archive = dir.join("saved/one");
        let wt = worktree.to_string_lossy();
        let scope = Scope::detached();
        let (files, bytes) = write_archive(
            &wt,
            &["readonly".into(), "dir-link".into(), "file-link".into()],
            &archive.to_string_lossy(),
            &["readonly".into()],
            &scope,
        )
        .unwrap();
        assert_eq!(files, 3);
        assert!(
            !fs::metadata(archive.join("files/readonly"))
                .unwrap()
                .permissions()
                .readonly()
        );
        tree::remove(&worktree, false, &scope).unwrap();
        fs::create_dir_all(&worktree).unwrap();
        fs::write(worktree.join("readonly"), "checkout").unwrap();
        tree::chmod(&worktree.join("readonly"), 0o444).unwrap();
        assert_eq!(
            restore(
                &wt,
                &entry::directory(&worktree).unwrap(),
                &archive.to_string_lossy(),
                (files, bytes),
                &mut Vec::new(),
                &scope
            )
            .unwrap(),
            (3, 0)
        );
        assert_eq!(fs::read(worktree.join("readonly")).unwrap(), b"original");
        assert!(
            fs::metadata(worktree.join("readonly"))
                .unwrap()
                .permissions()
                .readonly()
        );
        assert_eq!(fs::read_link(worktree.join("dir-link")).unwrap(), outside);
        assert_eq!(
            fs::read_link(worktree.join("file-link")).unwrap(),
            outside.join("kept")
        );
        assert_eq!(fs::read(outside.join("kept")).unwrap(), b"kept");
        tree::remove(&dir, false, &scope).unwrap();
    }

    #[test]
    fn refuses_a_drop_or_an_archive_that_leaves_the_worktree_and_takes_nothing() {
        let dir = std::env::temp_dir().join(format!("momo-core-escape-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let worktree = dir.join("wt");
        fs::create_dir_all(worktree.join("out")).unwrap();
        fs::create_dir_all(dir.join("outside")).unwrap();
        fs::write(dir.join("outside/kept"), "kept").unwrap();
        let wt = worktree.to_string_lossy().into_owned();
        let scope = Scope::detached();
        let bad_entries = ["../outside/", "/", "./", ""];
        #[cfg(windows)]
        let bad_entries =
            bad_entries
                .into_iter()
                .chain(["C:\\x", "\\\\server\\share\\x", "a:b", "..\\x"]);
        for bad in bad_entries {
            let entries = vec![
                Droppable {
                    path: "out/".into(),
                    reason: "build-tool-output".into(),
                },
                Droppable {
                    path: bad.into(),
                    reason: "build-tool-output".into(),
                },
            ];
            let refused = drop_entries(&wt, entries, &scope).err().unwrap();
            assert_eq!(refused.code, "invalid_entry", "{bad:?}");
            let archive = dir.join("saved/x").to_string_lossy().into_owned();
            let refused = write_archive(&wt, &[bad.into()], &archive, &[], &scope)
                .err()
                .unwrap();
            assert_eq!(refused.code, "invalid_entry", "{bad:?}");
        }
        assert!(
            worktree.join("out").is_dir(),
            "the good entry of a refused list stays too"
        );
        assert_eq!(
            fs::read_to_string(dir.join("outside/kept")).unwrap(),
            "kept"
        );
        assert!(!dir.join("saved").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    fn sh_git(cwd: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(cwd)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    #[tokio::test]
    async fn a_restore_takes_up_its_own_unfinished_checkout_and_refuses_any_other_folder_there() {
        // The W01 delta review's B2: the app quit while the restore waited for the setup question, and every later
        // Restore of the record stopped at `path_exists` on the checkout that restore had made.
        let dir = crate::fs::disk::make_temp_dir("momo-core-restore-again-").unwrap();
        let dir = crate::disk::removal::tests::real(&dir);
        let repo = dir.join("repo");
        fs::create_dir_all(&repo).unwrap();
        sh_git(&repo, &["init", "-q", "-b", "main"]);
        sh_git(&repo, &["config", "core.autocrlf", "false"]);
        fs::write(repo.join("a.txt"), "one\n").unwrap();
        sh_git(&repo, &["add", "."]);
        sh_git(&repo, &["commit", "-q", "-m", "init"]);
        let head = sh_git(&repo, &["rev-parse", "HEAD"]);
        sh_git(&repo, &["branch", "feat"]);
        // The saved work: a.txt edited and b.txt new, on a branch of its own.
        sh_git(&repo, &["checkout", "-q", "-b", "saved"]);
        fs::write(repo.join("a.txt"), "two\n").unwrap();
        fs::write(repo.join("b.txt"), "new\n").unwrap();
        sh_git(&repo, &["add", "."]);
        sh_git(&repo, &["commit", "-q", "-m", "saved"]);
        sh_git(&repo, &["checkout", "-q", "main"]);
        let wt = dir.join("wt");
        let record = || Checkout {
            path: wt.to_string_lossy().into_owned(),
            repo: repo.to_string_lossy().into_owned(),
            branch: Some("feat".into()),
            head: head.clone(),
            saved_branch: Some("saved".into()),
            staged: None,
        };
        let git = crate::git::run::test_support::git();
        let refused = |result: Result<CheckedOut, Fault>| match result {
            Err(fault) => fault.code == "path_exists",
            Ok(_) => false,
        };

        assert!(checkout(&git, record()).await.unwrap().on_branch);
        assert_eq!(fs::read_to_string(wt.join("a.txt")).unwrap(), "two\n");
        // Tried again after the quit: the same checkout, its saved work once, nothing else made.
        let again = checkout(&git, record()).await.unwrap();
        assert!(again.on_branch);
        assert_eq!(fs::read_to_string(wt.join("a.txt")).unwrap(), "two\n");
        assert_eq!(fs::read_to_string(wt.join("b.txt")).unwrap(), "new\n");
        assert_eq!(sh_git(&wt, &["diff", "--cached", "--name-only"]), "");
        assert_eq!(
            sh_git(&repo, &["worktree", "list", "--porcelain"])
                .matches("worktree ")
                .count(),
            2
        );

        // Stopped right after `worktree add`: the saved work goes in now.
        sh_git(
            &repo,
            &["worktree", "remove", "--force", &wt.to_string_lossy()],
        );
        sh_git(
            &repo,
            &["worktree", "add", "-q", &wt.to_string_lossy(), "feat"],
        );
        assert!(checkout(&git, record()).await.unwrap().on_branch);
        assert_eq!(fs::read_to_string(wt.join("a.txt")).unwrap(), "two\n");
        assert_eq!(fs::read_to_string(wt.join("b.txt")).unwrap(), "new\n");
        sh_git(
            &repo,
            &["worktree", "remove", "--force", &wt.to_string_lossy()],
        );

        // Never another folder: the same repository on another branch or commit, another repository, a plain folder or
        // a file. Each stays as it was.
        sh_git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "other",
                &wt.to_string_lossy(),
                &head,
            ],
        );
        assert!(refused(checkout(&git, record()).await));
        assert_eq!(sh_git(&wt, &["branch", "--show-current"]), "other");
        assert_eq!(fs::read_to_string(wt.join("a.txt")).unwrap(), "one\n");
        sh_git(
            &repo,
            &["worktree", "remove", "--force", &wt.to_string_lossy()],
        );
        sh_git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                &wt.to_string_lossy(),
                "saved",
            ],
        );
        assert!(refused(checkout(&git, record()).await));
        sh_git(
            &repo,
            &["worktree", "remove", "--force", &wt.to_string_lossy()],
        );
        let clone = dir.join("clone");
        sh_git(
            &dir,
            &[
                "clone",
                "-q",
                "-c",
                "core.autocrlf=false",
                &repo.to_string_lossy(),
                &clone.to_string_lossy(),
            ],
        );
        sh_git(
            &clone,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                &wt.to_string_lossy(),
                &head,
            ],
        );
        assert!(refused(checkout(&git, record()).await));
        assert_eq!(fs::read_to_string(wt.join("a.txt")).unwrap(), "one\n");
        sh_git(
            &clone,
            &["worktree", "remove", "--force", &wt.to_string_lossy()],
        );
        fs::create_dir_all(&wt).unwrap();
        fs::write(wt.join("mine.txt"), "kept\n").unwrap();
        assert!(refused(checkout(&git, record()).await));
        assert_eq!(fs::read_to_string(wt.join("mine.txt")).unwrap(), "kept\n");
        fs::remove_dir_all(&wt).unwrap();
        fs::write(&wt, "file\n").unwrap();
        assert!(refused(checkout(&git, record()).await));
        assert_eq!(fs::read_to_string(&wt).unwrap(), "file\n");
        assert_eq!(
            sh_git(&repo, &["worktree", "list", "--porcelain"])
                .matches("worktree ")
                .count(),
            1
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_restore_never_takes_over_its_checkout_once_someone_worked_in_it() {
        // The cross-review of 2820b8d, blocker 1: a linked worktree at the path on the saved HEAD and branch was taken up
        // whatever it held; the restore then reset its index, skipped the saved work and wrote the archive over the
        // person's edited `credentials.json`. Only a checkout still exactly as the restore left it is taken up again.
        let dir = crate::fs::disk::make_temp_dir("momo-core-restore-worked-").unwrap();
        let dir = crate::disk::removal::tests::real(&dir);
        let repo = dir.join("repo");
        fs::create_dir_all(&repo).unwrap();
        sh_git(&repo, &["init", "-q", "-b", "main"]);
        sh_git(&repo, &["config", "core.autocrlf", "false"]);
        fs::write(repo.join("a.txt"), "one\n").unwrap();
        fs::write(repo.join("credentials.json"), "CRED=committed\n").unwrap();
        sh_git(&repo, &["add", "."]);
        sh_git(&repo, &["commit", "-q", "-m", "init"]);
        let head = sh_git(&repo, &["rev-parse", "HEAD"]);
        sh_git(&repo, &["branch", "feat"]);
        sh_git(&repo, &["checkout", "-q", "-b", "saved"]);
        fs::write(repo.join("a.txt"), "two\n").unwrap();
        fs::write(repo.join("b.txt"), "new\n").unwrap();
        sh_git(&repo, &["add", "."]);
        sh_git(&repo, &["commit", "-q", "-m", "saved"]);
        sh_git(&repo, &["checkout", "-q", "main"]);
        // What was staged when it was saved: a.txt as "staged".
        fs::write(repo.join("a.txt"), "staged\n").unwrap();
        sh_git(&repo, &["add", "a.txt"]);
        let staged = sh_git(&repo, &["write-tree"]);
        sh_git(&repo, &["reset", "-q", "--hard"]);
        let wt = dir.join("wt");
        let wt_path = wt.to_string_lossy().into_owned();
        let record = |staged: Option<&str>| Checkout {
            path: wt_path.clone(),
            repo: repo.to_string_lossy().into_owned(),
            branch: Some("feat".into()),
            head: head.clone(),
            saved_branch: Some("saved".into()),
            staged: staged.map(str::to_owned),
        };
        let git = crate::git::run::test_support::git();
        let refused = |result: Result<CheckedOut, Fault>| match result {
            Err(fault) => fault.code == "path_exists",
            Ok(_) => false,
        };
        let remove = || sh_git(&repo, &["worktree", "remove", "--force", &wt_path]);

        // (a) On the saved branch and HEAD, with a staged edit, an edited tracked secret and a file of the person's own.
        sh_git(&repo, &["worktree", "add", "-q", &wt_path, "feat"]);
        fs::write(wt.join("a.txt"), "mine\n").unwrap();
        sh_git(&wt, &["add", "a.txt"]);
        fs::write(wt.join("credentials.json"), "CRED=my-new-key\n").unwrap();
        fs::write(wt.join("notes.txt"), "mine\n").unwrap();
        assert!(refused(checkout(&git, record(None)).await));
        assert_eq!(sh_git(&wt, &["diff", "--cached", "--name-only"]), "a.txt");
        assert_eq!(fs::read_to_string(wt.join("a.txt")).unwrap(), "mine\n");
        assert_eq!(
            fs::read_to_string(wt.join("credentials.json")).unwrap(),
            "CRED=my-new-key\n"
        );
        assert_eq!(fs::read_to_string(wt.join("notes.txt")).unwrap(), "mine\n");
        assert!(!wt.join("b.txt").exists());
        remove();

        // Each kind of change alone: an untracked file, an unstaged edit, a staged edit.
        for change in ["untracked", "edited", "staged"] {
            sh_git(&repo, &["worktree", "add", "-q", &wt_path, "feat"]);
            match change {
                "untracked" => fs::write(wt.join("notes.txt"), "mine\n").unwrap(),
                "edited" => fs::write(wt.join("credentials.json"), "CRED=mine\n").unwrap(),
                _ => {
                    fs::write(wt.join("a.txt"), "mine\n").unwrap();
                    sh_git(&wt, &["add", "a.txt"]);
                    fs::write(wt.join("a.txt"), "one\n").unwrap();
                }
            }
            assert!(refused(checkout(&git, record(None)).await), "{change}");
            assert!(!wt.join("b.txt").exists(), "{change}");
            remove();
        }

        // After the saved work went in: an edit on top of it, or a file of the person's own beside it, is theirs.
        assert!(
            checkout(&git, record(Some(&staged)))
                .await
                .unwrap()
                .on_branch
        );
        assert_eq!(sh_git(&wt, &["diff", "--cached", "--name-only"]), "a.txt");
        fs::write(wt.join("b.txt"), "edited\n").unwrap();
        assert!(refused(checkout(&git, record(Some(&staged))).await));
        assert_eq!(fs::read_to_string(wt.join("b.txt")).unwrap(), "edited\n");
        assert_eq!(sh_git(&wt, &["diff", "--cached", "--name-only"]), "a.txt");
        fs::write(wt.join("b.txt"), "new\n").unwrap();
        fs::write(wt.join("credentials.json"), "CRED=mine\n").unwrap();
        assert!(refused(checkout(&git, record(Some(&staged))).await));
        assert_eq!(
            fs::read_to_string(wt.join("credentials.json")).unwrap(),
            "CRED=mine\n"
        );
        fs::write(wt.join("credentials.json"), "CRED=committed\n").unwrap();
        sh_git(&wt, &["reset", "-q"]);
        assert!(refused(checkout(&git, record(Some(&staged))).await));
        assert_eq!(sh_git(&wt, &["diff", "--cached", "--name-only"]), "");
        // Untouched as the restore left it (the quit while the setup question waited): taken up, nothing changed.
        sh_git(&wt, &["read-tree", &staged]);
        let again = checkout(&git, record(Some(&staged))).await.unwrap();
        assert!(again.on_branch);
        assert_eq!(fs::read_to_string(wt.join("a.txt")).unwrap(), "two\n");
        assert_eq!(fs::read_to_string(wt.join("b.txt")).unwrap(), "new\n");
        assert_eq!(sh_git(&wt, &["diff", "--cached", "--name-only"]), "a.txt");
        remove();
        // Stopped right after `worktree add`: pristine, the saved work and the staged index go in now.
        sh_git(&repo, &["worktree", "add", "-q", &wt_path, "feat"]);
        assert!(
            checkout(&git, record(Some(&staged)))
                .await
                .unwrap()
                .on_branch
        );
        assert_eq!(fs::read_to_string(wt.join("b.txt")).unwrap(), "new\n");
        assert_eq!(sh_git(&wt, &["diff", "--cached", "--name-only"]), "a.txt");
        remove();

        // (b) Detached at the saved HEAD while the branch is free, so the restore would have put it on the branch: not
        // its checkout, dirty or not.
        sh_git(
            &repo,
            &["worktree", "add", "-q", "--detach", &wt_path, &head],
        );
        fs::write(wt.join("mine.txt"), "kept\n").unwrap();
        assert!(refused(checkout(&git, record(None)).await));
        assert_eq!(fs::read_to_string(wt.join("mine.txt")).unwrap(), "kept\n");
        fs::remove_file(wt.join("mine.txt")).unwrap();
        assert!(refused(checkout(&git, record(None)).await));
        assert!(!wt.join("b.txt").exists());
        remove();
        // The branch checked out elsewhere: the restore's own detached checkout is taken up, a dirty one is not.
        let busy = dir.join("busy");
        sh_git(
            &repo,
            &["worktree", "add", "-q", &busy.to_string_lossy(), "feat"],
        );
        assert!(!checkout(&git, record(None)).await.unwrap().on_branch);
        assert!(!checkout(&git, record(None)).await.unwrap().on_branch);
        assert_eq!(fs::read_to_string(wt.join("b.txt")).unwrap(), "new\n");
        fs::write(wt.join("mine.txt"), "kept\n").unwrap();
        assert!(refused(checkout(&git, record(None)).await));
        assert_eq!(fs::read_to_string(wt.join("mine.txt")).unwrap(), "kept\n");
        let _ = fs::remove_dir_all(&dir);
    }
}
