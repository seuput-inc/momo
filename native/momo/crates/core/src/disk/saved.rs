//! Worktrees disk care takes off the disk, losing nothing, and puts back on request (was the disk and git work of
//! `src/main/disk/saved-worktrees.ts`). `saved_records` publishes the recovery record before removal. Main supplies
//! the central redactor, the live `stillSame` proof, and the repository's seeding and setup hook between checkout and
//! restore.
//!
//! - `drop`: the regenerable entries go, each measured first.
//! - `check`, `work`, `rollback`, `remove`: a save. What is staged becomes one commit (from a copy of the index) and
//!   the working tree's tracked changes and untracked files one more on top (a scratch index), on a new
//!   `momo/saved/…` branch; what git does not keep and no tool makes again is copied to a private archive (0700
//!   folders, 0600 files, cloned where the volume can, verified by a walk). A failure after the branch was made takes
//!   the branch and the archive back; a cancelled request makes nothing more, as the TypeScript's fenced calls did.
//! - `archive`, `settle`: the archive alone before a landed worktree's removal, and what becomes of it after.
//! - `checkout`, `restore`, `forget`: a restore.

pub(super) mod entry;
pub(super) mod recovery;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::sizes;
use super::tree::{
    self, chmod, copy, fault, live, make_dirs, read_link, relative_entries, remove, symlink, under,
};
use crate::fs::order::js_trim;
use crate::git::read::blocking;
use crate::git::run::Git;
use crate::run::Opts;
use crate::server::{Fault, Scope};

/// A worktree whose untracked files would make a commit this big is kept, not saved.
const SAVE_COMMIT_MAX_BYTES: u64 = 256 * 1024 * 1024;
/// A worktree whose private archive would be this big is kept, not saved.
const ARCHIVE_MAX_BYTES: u64 = 512 * 1024 * 1024;
/// Each file is read whole up to this size for main's secret check.
pub(super) const SECRET_SCAN_MAX_BYTES: usize = 16 * 1024 * 1024;
/// The slow gits of a save and a restore (`add -A` of a big tree, `worktree add`, `worktree remove`).
const SLOW_MS: u64 = 300_000;
const SAVED_PREFIX: &str = "momo/saved/";
const ZERO_SHA: &str = "0000000000000000000000000000000000000000";
/// Disk care's own identity on its commits; no hook runs and nothing is signed (`commit-tree --no-gpg-sign`).
const SAVE_ENV: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "Momo disk care"),
    ("GIT_AUTHOR_EMAIL", "disk-care@momo.invalid"),
    ("GIT_COMMITTER_NAME", "Momo disk care"),
    ("GIT_COMMITTER_EMAIL", "disk-care@momo.invalid"),
];
/// Files whose checkout writes the bytes the blob holds: `text` unspecified or unset and no other converting attribute.
const VERBATIM_PATHSPECS: [&str; 2] = [
    ":(attr:!text !eol !crlf !filter !working-tree-encoding !ident)",
    ":(attr:-text !eol !crlf !filter !working-tree-encoding !ident)",
];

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

/// `lstat`'s permission bits; on Windows what libuv makes of the read-only attribute.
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
        live(scope)?;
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
            live(scope)?;
            let target = under(&files.to_string_lossy(), &file.path);
            if let Some(parent) = target.parent() {
                make_dirs(parent, 0o700)?;
            }
            let from = under(worktree, &file.path);
            if file.link {
                symlink(&read_link(&from)?, &target)?;
            } else {
                copy(&from, &target)?;
                chmod(&target, 0o600)?;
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
        live(scope)?;
        let manifest = Manifest {
            worktree: worktree.to_owned(),
            files: source.clone(),
        };
        let mut text = serde_json::to_string_pretty(&manifest)
            .map_err(|error| Fault::new("internal", error.to_string()))?;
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
    path: String,
    reason: String,
}

#[derive(Serialize)]
pub struct Dropped {
    path: String,
    bytes: u64,
    reason: String,
}

/// `dropArtifacts`: each entry measured (a full walk), then removed (`rm -rf` with node's three retries).
pub fn drop_entries(
    worktree: &str,
    entries: Vec<Droppable>,
    scope: &Scope,
) -> Result<Vec<Dropped>, Fault> {
    relative_entries(entries.iter().map(|entry| entry.path.as_str()))?;
    let mut dropped = Vec::new();
    for entry in entries {
        let target = under(worktree, entry.path.trim_end_matches('/'));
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

/// What a save checked before it writes anything: HEAD, whether anything is staged, and the staged files that have
/// content in the index (a staged deletion has none to hold a secret), which main reads one at a time
/// (`staged_blob`) for its secret check.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Checked {
    head: String,
    staged: bool,
    staged_files: Vec<String>,
}

/// `exclude` covers `file`: the file itself or one under a folder entry.
fn excluded(file: &str, exclude: &[String]) -> bool {
    exclude.iter().any(|entry| {
        file == entry
            || if entry.ends_with('/') {
                file.starts_with(entry.as_str())
            } else {
                file.strip_prefix(entry.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
            }
    })
}

/// A save's checks, in the TypeScript's order: HEAD, the size of the untracked files the commit would carry, whether
/// a restore could rewrite bytes, then what is staged.
pub async fn check(
    git: &Git,
    worktree: &str,
    untracked_files: Vec<String>,
    exclude: Vec<String>,
    scope: &Scope,
) -> Result<Checked, Fault> {
    relative_entries(untracked_files.iter().chain(&exclude).map(String::as_str))?;
    let head = js_trim(&git.text(worktree, &["rev-parse", "HEAD"]).await?).to_owned();
    let root = worktree.to_owned();
    let held = scope.clone();
    let commit_bytes = blocking(move || -> Result<u64, Fault> {
        let mut total = 0;
        for file in untracked_files
            .iter()
            .filter(|file| !excluded(file, &exclude))
        {
            live(&held)?;
            let path = under(&root, file);
            total += std::fs::symlink_metadata(&path)
                .ok()
                .and_then(|meta| tree::entry_size(&path, &meta).ok())
                .unwrap_or(0);
        }
        Ok(total)
    })
    .await??;
    if commit_bytes > SAVE_COMMIT_MAX_BYTES {
        return Err(keep(format!(
            "its untracked files take {commit_bytes} bytes, more than a saved commit takes"
        )));
    }
    if let Some(reason) = rewrites_bytes(git, worktree).await? {
        return Err(keep(reason));
    }
    let names = ["diff", "--cached", "--name-only", "--no-renames", "-z"];
    let staged = git.raw(worktree, &names).await?;
    if staged.code != 0 {
        return Err(Fault::new(
            "git_exit",
            format!(
                "git diff --cached failed in {worktree}: {}",
                js_trim(&staged.stderr)
            ),
        ));
    }
    if !staged.text().split('\0').any(|name| !name.is_empty()) {
        return Ok(Checked {
            head,
            staged: false,
            staged_files: Vec::new(),
        });
    }
    let with_content = git
        .raw(
            worktree,
            &[
                "diff",
                "--cached",
                "--name-only",
                "--no-renames",
                "--diff-filter=d",
                "-z",
            ],
        )
        .await?
        .text();
    Ok(Checked {
        head,
        staged: true,
        staged_files: with_content
            .split('\0')
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect(),
    })
}

/// One staged file's content as the index holds it, up to `SECRET_SCAN_MAX_BYTES`, and whether it was read whole.
pub async fn staged_blob(git: &Git, worktree: &str, path: &str) -> Result<(bool, Vec<u8>), Fault> {
    let spec = format!(":{path}");
    let blob = git
        .capped(
            worktree,
            &["cat-file", "blob", &spec],
            SECRET_SCAN_MAX_BYTES,
        )
        .await?;
    Ok((blob.code == 0 && !blob.truncated, blob.stdout))
}

/// Losing nothing means the restore writes the very bytes the folder holds now. git rewrites bytes on add and checkout
/// when line-ending or filter settings apply, so a worktree with such a setting on a file the saved commit would carry
/// is kept: the reason, or none when bytes round-trip. git reads every attributes source itself (`:(attr:…)`).
async fn rewrites_bytes(git: &Git, worktree: &str) -> Result<Option<String>, Fault> {
    let config = |key: &'static str| async move {
        git.raw(worktree, &["config", "--get", key])
            .await
            .map(|output| js_trim(&output.text()).to_lowercase())
    };
    let autocrlf = config("core.autocrlf").await?;
    if autocrlf == "true" || autocrlf == "input" {
        return Ok(Some(format!(
            "core.autocrlf is {autocrlf}: a restore could change line endings"
        )));
    }
    if !config("core.eol").await?.is_empty() {
        return Ok(Some(
            "core.eol is set: a restore could change line endings".into(),
        ));
    }
    let files = |pathspecs: &'static [&'static str]| async move {
        let mut args = vec![
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
        ];
        args.extend(pathspecs);
        git.raw(worktree, &args).await.map(|output| {
            (output.code == 0 && !output.truncated).then(|| {
                output
                    .text()
                    .split('\0')
                    .filter(|name| !name.is_empty())
                    .count()
            })
        })
    };
    let all = files(&[]).await?;
    let verbatim = files(&VERBATIM_PATHSPECS).await?;
    Ok(match (all, verbatim) {
        (Some(all), Some(verbatim)) if verbatim < all => {
            Some("line-ending or filter attributes apply: a restore could rewrite files".into())
        }
        (Some(_), Some(_)) => None,
        _ => Some("git could not list the files' attributes".into()),
    })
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

/// The worktree's index (what is staged) as one commit on top of `head`, written from a copy of the index, so the
/// worktree's own index file is never touched.
async fn staged_commit(git: &Git, worktree: &str, head: &str, name: &str) -> Result<String, Fault> {
    let scratch = Scratch::new("momo-staged-").await?;
    let index = crate::git::read::resolve(
        worktree,
        js_trim(
            &git.text(worktree, &["rev-parse", "--git-path", "index"])
                .await?,
        ),
    );
    let copy_to = scratch.index();
    blocking(move || {
        std::fs::copy(&index, &copy_to)
            .map(|_| ())
            .map_err(|error| fault(&error, "copyfile", Path::new(&index)))
    })
    .await??;
    let file = scratch.index();
    let env = save_env(&file);
    let opts = Opts {
        env: &env,
        ..Opts::default()
    };
    let tree = js_trim(&git.run(worktree, &["write-tree"], opts).await?.text()).to_owned();
    if tree.is_empty() {
        return Err(Fault::new(
            "git_exit",
            format!("git write-tree of the index failed in {worktree}"),
        ));
    }
    let message = format!("Saved by Momo disk care: what was staged in {name}");
    let args = [
        "commit-tree",
        "--no-gpg-sign",
        "-p",
        head,
        "-m",
        &message,
        &tree,
    ];
    let commit = git.run(worktree, &args, opts).await?;
    if commit.code != 0 {
        return Err(Fault::new(
            "git_exit",
            format!(
                "git commit-tree failed in {worktree}: {}",
                js_trim(&commit.stderr)
            ),
        ));
    }
    Ok(js_trim(&commit.text()).to_owned())
}

fn save_env(index: &str) -> Vec<(&'static str, &str)> {
    let mut env: Vec<(&str, &str)> = SAVE_ENV.to_vec();
    env.push(("GIT_INDEX_FILE", index));
    env
}

/// One commit on top of `base` holding the worktree's tracked changes and untracked files, built in a scratch index;
/// `exclude` (secrets, regenerable untracked folders) stays out. None when it would hold nothing more than `base`.
async fn work_commit(
    git: &Git,
    worktree: &str,
    base: &str,
    exclude: &[String],
    name: &str,
) -> Result<Option<String>, Fault> {
    let scratch = Scratch::new("momo-save-").await?;
    let file = scratch.index();
    let env = save_env(&file);
    let step = async |args: &[&str]| -> Result<String, Fault> {
        let opts = Opts {
            env: &env,
            timeout_ms: Some(SLOW_MS),
            ..Opts::default()
        };
        let output = git.run(worktree, args, opts).await?;
        if output.code != 0 {
            return Err(Fault::new(
                "git_exit",
                format!(
                    "git {} failed in {worktree}: {}",
                    args[0],
                    js_trim(&output.stderr)
                ),
            ));
        }
        Ok(js_trim(&output.text()).to_owned())
    };
    step(&["read-tree", base]).await?;
    let pathspecs: Vec<String> = exclude
        .iter()
        .map(|entry| format!(":(exclude,literal){}", entry.trim_end_matches('/')))
        .collect();
    let mut add = vec!["add", "-A", "--", "."];
    add.extend(pathspecs.iter().map(String::as_str));
    step(&add).await?;
    let tree = step(&["write-tree"]).await?;
    if tree == step(&["rev-parse", &format!("{base}^{{tree}}")]).await? {
        return Ok(None);
    }
    let message = format!("Saved by Momo disk care: uncommitted work of {name}");
    Ok(Some(
        step(&[
            "commit-tree",
            "--no-gpg-sign",
            "-p",
            base,
            "-m",
            &message,
            &tree,
        ])
        .await?,
    ))
}

/// `momo/saved/<folder>-<day>`, numbered when that branch is taken.
async fn free_branch_name(
    git: &Git,
    primary: &str,
    folder: &str,
    day: &str,
) -> Result<String, Fault> {
    for suffix in 1u64.. {
        let name = if suffix > 1 {
            format!("{SAVED_PREFIX}{folder}-{day}-{suffix}")
        } else {
            format!("{SAVED_PREFIX}{folder}-{day}")
        };
        let reference = format!("refs/heads/{name}");
        let exists = git
            .raw(primary, &["show-ref", "--verify", "--quiet", &reference])
            .await?;
        if exists.code != 0 {
            return Ok(name);
        }
    }
    unreachable!("a branch name is free before the counter ends")
}

/// A save to make: the worktree, its repository's main checkout, its branch, what the checks found.
pub struct Save {
    pub(super) worktree: String,
    pub(super) primary: String,
    pub(super) branch: Option<String>,
    /// Commits nothing else holds (the worktree is unlanded).
    pub(super) unlanded: bool,
    pub(super) head: String,
    pub(super) staged: bool,
    pub(super) exclude: Vec<String>,
    pub(super) archive: Vec<String>,
    pub(super) overwrite: Vec<String>,
    pub(super) archive_dir: String,
    /// The worktree's folder name and today's date (UTC), for the branch and the messages.
    pub(super) name: String,
    pub(super) day: String,
}

pub struct Saved {
    pub(super) path: String,
    pub(super) repo: String,
    pub(super) branch: Option<String>,
    pub(super) head: String,
    pub(super) staged: Option<String>,
    pub(super) saved_branch: Option<String>,
    pub(super) saved_sha: Option<String>,
    pub(super) archived_files: usize,
    pub(super) archived_bytes: u64,
}

/// HEAD → what was staged → the working tree, each as a commit; the saved branch; the archive. A failure after the
/// branch was made takes branch and archive back.
pub async fn work(git: &Git, save: Save, scope: &Scope) -> Result<Saved, Fault> {
    relative_entries(
        save.archive
            .iter()
            .chain(&save.exclude)
            .chain(&save.overwrite)
            .map(String::as_str),
    )?;
    let staged = if save.staged {
        Some(staged_commit(git, &save.worktree, &save.head, &save.name).await?)
    } else {
        None
    };
    let base = staged.as_deref().unwrap_or(&save.head);
    let wip = work_commit(git, &save.worktree, base, &save.exclude, &save.name).await?;
    let saved_sha = wip
        .or_else(|| staged.clone())
        .or_else(|| (save.branch.is_none() && save.unlanded).then(|| save.head.clone()));
    let saved_branch = match &saved_sha {
        Some(_) => Some(free_branch_name(git, &save.primary, &save.name, &save.day).await?),
        None => None,
    };
    if let (Some(branch), Some(sha)) = (&saved_branch, &saved_sha) {
        let reference = format!("refs/heads/{branch}");
        git.text(&save.primary, &["update-ref", &reference, sha, ZERO_SHA])
            .await?;
    }
    let (worktree, archive, dir, overwrite) = (
        save.worktree.clone(),
        save.archive,
        save.archive_dir.clone(),
        save.overwrite,
    );
    let held = scope.clone();
    let archived =
        blocking(move || write_archive(&worktree, &archive, &dir, &overwrite, &held)).await;
    // Every failure from here on (the archive's, or its worker's) takes the branch and the archive back.
    let (archived_files, archived_bytes) = match archived.and_then(|archived| archived) {
        Ok(archived) => archived,
        Err(error) => {
            rollback(
                git,
                &save.primary,
                saved_branch.as_deref(),
                saved_sha.as_deref(),
                &save.archive_dir,
                scope,
            )
            .await;
            return Err(error);
        }
    };
    Ok(Saved {
        path: save.worktree,
        repo: save.primary,
        branch: save.branch,
        head: save.head,
        staged,
        saved_branch,
        saved_sha,
        archived_files,
        archived_bytes,
    })
}

/// Takes a save back: the saved branch (only while it still names `sha`) and the archive folder. Nothing after a
/// cancel; a failure here leaves what it could not take.
pub async fn rollback(
    git: &Git,
    primary: &str,
    branch: Option<&str>,
    sha: Option<&str>,
    archive_dir: &str,
    scope: &Scope,
) {
    if let (Some(branch), Some(sha)) = (branch, sha) {
        let reference = format!("refs/heads/{branch}");
        let _ = git
            .raw(primary, &["update-ref", "-d", &reference, sha])
            .await;
    }
    let dir = PathBuf::from(archive_dir);
    let held = scope.clone();
    let _ = blocking(move || remove(&dir, false, &held)).await;
}

/// `git worktree remove --force` of a saved worktree; git's own words when it refused or stopped half way.
pub async fn force_remove(git: &Git, primary: &str, path: &str) -> Result<Option<String>, Fault> {
    let opts = Opts {
        timeout_ms: Some(SLOW_MS),
        ..Opts::default()
    };
    let removed = crate::git::worktree::git_remove(git, primary, &["--force"], path, opts).await?;
    Ok((removed.code != 0).then(|| js_trim(&removed.stderr).to_owned()))
}

/// The archive alone of a landed worktree about to be removed, with the HEAD its record names; none when it holds
/// nothing.
pub async fn archive(
    git: &Git,
    worktree: &str,
    entries: Vec<String>,
    archive_dir: String,
    scope: &Scope,
) -> Result<Option<(usize, u64, String)>, Fault> {
    let held = scope.clone();
    let root = worktree.to_owned();
    let (files, bytes) =
        blocking(move || write_archive(&root, &entries, &archive_dir, &[], &held)).await??;
    if files == 0 {
        return Ok(None);
    }
    let head = js_trim(&git.text(worktree, &["rev-parse", "HEAD"]).await?).to_owned();
    Ok(Some((files, bytes, head)))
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

/// `git worktree add` at the old path, on its branch when the branch still points where it did and no other worktree
/// has it checked out, else detached at the saved HEAD; then the saved changes as uncommitted work and what was staged
/// back in the index. The directory identity holds across main's seeding and setup hook. A folder already at the path
/// is refused (`path_exists`) unless it is this record's own checkout a restore made and never finished, untouched
/// since (`unfinished_checkout`); that one is taken up where it stopped.
pub async fn checkout(git: &Git, record: Checkout) -> Result<CheckedOut, Fault> {
    let path = PathBuf::from(&record.path);
    let found = blocking(move || match std::fs::symlink_metadata(&path) {
        Ok(meta) => Ok(Some(meta.is_dir())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(fault(&e, "lstat", &path)),
    })
    .await??;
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
        Some(true) => unfinished_checkout(git, &record, saved_sha.as_deref())
            .await?
            .ok_or_else(exists)?,
        Some(false) => return Err(exists()),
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
    if let Some(parent) = Path::new(&record.path).parent().map(Path::to_owned) {
        blocking(move || make_dirs(&parent, 0o777)).await??;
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

/// Before rolling an aborted save back, prove its tree still has source entries. A missing checkout is not a veto
/// from a live editor: the saved ref and archive may then be the only copies.
pub(super) async fn sources_present(
    git: &Git,
    path: &str,
    tree: &str,
    scope: &Scope,
) -> Result<bool, Fault> {
    let listed = git
        .raw(path, &["ls-tree", "-rz", "--name-only", tree])
        .await?;
    if listed.code != 0 || listed.truncated {
        return Ok(false);
    }
    let Ok(names) = String::from_utf8(listed.stdout) else {
        return Ok(false);
    };
    let root = PathBuf::from(path);
    let held = scope.clone();
    blocking(move || {
        for name in names.split_terminator('\0').chain([".git"]) {
            live(&held)?;
            if !matches!(
                entry::Entry::at(&root, Path::new(name), false).and_then(|e| e.kind()),
                Ok(entry::Kind::File | entry::Kind::Link | entry::Kind::Directory)
            ) {
                return Ok(false);
            }
        }
        Ok(true)
    })
    .await?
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
    #[cfg(unix)]
    use super::recovery::settle;
    use super::*;
    use std::fs;

    #[test]
    fn excludes_what_the_typescript_excluded() {
        let exclude = [
            "secret.env".to_owned(),
            "build/".to_owned(),
            "deps".to_owned(),
        ];
        assert!(excluded("secret.env", &exclude));
        assert!(excluded("build/x", &exclude));
        assert!(excluded("deps/x", &exclude));
        assert!(!excluded("depsx", &exclude));
        assert!(!excluded("secret.env.bak", &exclude));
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
        assert!(settle(&wt, &archive.to_string_lossy(), (files, bytes), &scope).unwrap());
        assert!(!archive.exists(), "an intact worktree drops its archive");

        write_archive(
            &wt,
            &[".env".into(), "data/".into()],
            &archive.to_string_lossy(),
            &[],
            &scope,
        )
        .unwrap();
        fs::remove_dir_all(&worktree).unwrap();
        assert!(!settle(&wt, &archive.to_string_lossy(), (files, bytes), &scope).unwrap());
        fs::create_dir_all(&worktree).unwrap();
        fs::write(worktree.join(".env"), "DEFAULT=1\n").unwrap();
        assert_eq!(
            restore(
                &wt,
                &entry::directory(&worktree).unwrap(),
                &archive.to_string_lossy(),
                (files, bytes),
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
    fn keeps_a_worktree_whose_archive_is_too_big_and_writes_nothing_after_a_cancel() {
        let dir =
            std::env::temp_dir().join(format!("momo-core-archive-cancel-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("wt")).unwrap();
        fs::write(dir.join("wt/f"), "x").unwrap();
        let scope = Scope::detached();
        scope.cancel();
        let archive = dir.join("saved/x");
        let failed = write_archive(
            &dir.join("wt").to_string_lossy(),
            &["f".into()],
            &archive.to_string_lossy(),
            &[],
            &scope,
        );
        assert_eq!(failed.unwrap_err(), Fault::cancelled());
        assert!(!archive.exists());
        let _ = fs::remove_dir_all(&dir);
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
    async fn the_removal_proof_reads_tracked_and_untracked_saved_bytes_without_touching_the_index()
    {
        let root = crate::fs::disk::make_temp_dir("momo-work-proof-").unwrap();
        sh_git(&root, &["init", "-q", "-b", "main"]);
        sh_git(&root, &["config", "core.autocrlf", "false"]);
        fs::write(root.join("tracked"), b"base").unwrap();
        sh_git(&root, &["add", "tracked"]);
        sh_git(&root, &["commit", "-q", "-m", "base"]);
        let head = sh_git(&root, &["rev-parse", "HEAD"]);
        fs::write(root.join("tracked"), b"edit").unwrap();
        fs::write(root.join("new"), b"mine").unwrap();
        fs::write(root.join("secret.key"), b"private").unwrap();
        let excluded = vec!["secret.key".to_owned()];
        let git = crate::git::run::tests::git();
        let path = root.to_str().unwrap();
        let saved = work_commit(&git, path, &head, &excluded, "work")
            .await
            .unwrap()
            .unwrap();
        assert!(
            holds_work(&git, path, Some("main"), &head, None, &saved, &excluded)
                .await
                .unwrap()
        );
        fs::write(root.join("new"), b"next").unwrap();
        assert!(
            !holds_work(&git, path, Some("main"), &head, None, &saved, &excluded)
                .await
                .unwrap()
        );
        assert_eq!(sh_git(&root, &["ls-files"]), "tracked");
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_save_whose_archive_fails_takes_its_branch_back() {
        let dir = std::env::temp_dir().join(format!("momo-core-rollback-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let repo = dir.join("repo");
        fs::create_dir_all(&repo).unwrap();
        sh_git(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join("a.txt"), "one\n").unwrap();
        sh_git(&repo, &["add", "."]);
        sh_git(&repo, &["commit", "-q", "-m", "init"]);
        fs::write(repo.join("a.txt"), "two\n").unwrap();
        let head = sh_git(&repo, &["rev-parse", "HEAD"]);
        let path = repo.to_string_lossy().into_owned();
        let archive_dir = dir.join("saved/one");
        let save = Save {
            worktree: path.clone(),
            primary: path.clone(),
            branch: Some("main".into()),
            unlanded: false,
            head,
            staged: false,
            exclude: Vec::new(),
            archive: vec!["missing.env".into()],
            overwrite: Vec::new(),
            archive_dir: archive_dir.to_string_lossy().into_owned(),
            name: "repo".into(),
            day: "2026-11-12".into(),
        };
        let git = crate::git::run::tests::git();
        let failed = work(&git, save, &Scope::detached()).await;
        assert!(failed.is_err(), "the archive of a missing file fails");
        assert_eq!(
            sh_git(&repo, &["for-each-ref", "refs/heads/momo/"]),
            "",
            "the saved branch was taken back"
        );
        assert!(!archive_dir.exists());
        assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "two\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_restore_takes_up_its_own_unfinished_checkout_and_refuses_any_other_folder_there() {
        // The W01 delta review's B2: the app quit while the restore waited for the setup question, and every later
        // Restore of the record stopped at `path_exists` on the checkout that restore had made.
        let dir = crate::fs::disk::make_temp_dir("momo-core-restore-again-").unwrap();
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
        let git = crate::git::run::tests::git();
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
        let git = crate::git::run::tests::git();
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
