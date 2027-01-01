//! What disk care reads of one worktree before it touches it (was `src/main/disk/worktree-facts.ts`): its files split
//! by what git and the project say about them, when anyone last changed anything in it, whether a git operation is
//! half done, its HEAD, and the working folders of this user's running processes. Read-only.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use serde::Serialize;

use super::aside::{Candidate, Judged, Place, at, confirmed};
use super::regenerable::{self, Disk, Evidence, Regenerable};
use super::tree::under;
use crate::fs::disk::mtime_ms;
use crate::fs::order::js_trim;
use crate::git::read::{blocking, resolve};
use crate::git::run::Git;
use crate::server::{Fault, Scope};

/// git's output kept for a worktree's status and file lists.
const LIST_MAX_BYTES: usize = 64 * 1024 * 1024;
/// Bound the ordinary ignored-data walk. A truncated result cannot authorize checkout removal.
const ACTIVITY_WALK_LIMIT: usize = 20_000;
/// Markers git leaves while a rebase, merge, cherry-pick, revert or bisect waits to be finished.
const IN_PROGRESS: [&str; 8] = [
    "index.lock",
    "HEAD.lock",
    "rebase-merge",
    "rebase-apply",
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "BISECT_LOG",
];

/// An entry outside HEAD, relative and `/`-separated (a directory ends with `/`), with the evidence that the project
/// makes it again, or none.
#[derive(Serialize)]
pub struct Verdict {
    path: String,
    regenerable: Option<Regenerable>,
}

/// `WorktreeFiles`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Files {
    /// Ignored entries.
    ignored: Vec<Verdict>,
    /// Untracked entries git does not ignore, collapsed to a directory where git collapses them.
    untracked: Vec<Verdict>,
    /// Every untracked file, one per file (what a commit of the worktree would add).
    untracked_files: Vec<String>,
    /// Tracked paths with changes (modified, added, deleted, renamed).
    changed: Vec<String>,
    /// Every tracked path (`git ls-files`).
    tracked: Vec<String>,
    /// `git status` as printed: equal before and after means nothing moved in between.
    fingerprint: String,
}

impl Files {
    /// Tracked changes plus untracked files: what a removal would lose without a save.
    pub(super) fn dirty_count(&self) -> usize {
        self.changed.len() + self.untracked_files.len()
    }
}

/// `git status --porcelain=v1 -z` split by kind. A rename or copy prints its old path as one more NUL field.
fn parse_status(output: &str) -> (Vec<String>, Vec<String>, Vec<String>) {
    let (mut ignored, mut untracked, mut changed) = (Vec::new(), Vec::new(), Vec::new());
    let mut fields = output.split('\0');
    while let Some(field) = fields.next() {
        if field.encode_utf16().count() < 4 {
            continue;
        }
        let code: String = field.chars().take(2).collect();
        let file: String = field.chars().skip(3).collect();
        match code.as_str() {
            "!!" => ignored.push(file),
            "??" => untracked.push(file),
            _ => {
                changed.push(file);
                if code.contains(['R', 'C']) {
                    fields.next();
                }
            }
        }
    }
    (ignored, untracked, changed)
}

fn nul_list(text: &str) -> impl Iterator<Item = &str> {
    text.split('\0').filter(|part| !part.is_empty())
}

fn git_failure(message: String) -> Fault {
    Fault::new("git_exit", message)
}

/// `readWorktreeFiles`: status and the untracked files, then the evidence the rules read (the tracked files and
/// `check-ignore -v` of the ignored entries), then each entry classified.
pub async fn files(git: &Git, worktree: &str) -> Result<Files, Fault> {
    read_files(git, worktree, false, false).await
}

/// `files`; `strict`: what is proven regenerable goes without anybody having asked for it (`Evidence::strict`).
async fn read_files(git: &Git, worktree: &str, strict: bool, caches: bool) -> Result<Files, Fault> {
    let status_args = [
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=normal",
        "--ignored=traditional",
    ];
    let others_args = ["ls-files", "--others", "--exclude-standard", "-z"];
    let (status, others) = tokio::join!(
        git.capped(worktree, &status_args, LIST_MAX_BYTES),
        git.capped(worktree, &others_args, LIST_MAX_BYTES)
    );
    let (status, others) = (status?, others?);
    if status.code != 0 || status.truncated {
        return Err(git_failure(format!("git status failed in {worktree}")));
    }
    if others.code != 0 || others.truncated {
        return Err(git_failure(format!("git ls-files failed in {worktree}")));
    }
    if strict
        && [status.stdout.as_slice(), others.stdout.as_slice()]
            .iter()
            .any(|bytes| std::str::from_utf8(bytes).is_err())
    {
        return Err(git_failure(format!("Unrepresentable path in {worktree}")));
    }
    let fingerprint = status.text();
    let (ignored, untracked, changed) = parse_status(&fingerprint);
    let trimmed: Vec<&str> = ignored
        .iter()
        .map(|entry| entry.trim_end_matches('/'))
        .collect();
    let mut check = vec!["check-ignore", "-v", "--"];
    check.extend(&trimmed);
    let (listed, checked) = tokio::join!(
        git.capped(worktree, &["ls-files", "-z"], LIST_MAX_BYTES),
        async {
            if trimmed.is_empty() {
                Ok(None)
            } else {
                git.raw(worktree, &check).await.map(Some)
            }
        }
    );
    let (listed, checked) = (listed?, checked?);
    if listed.code != 0 || listed.truncated {
        return Err(git_failure(format!(
            "git ls-files failed in {worktree}: {}",
            js_trim(&listed.stderr)
        )));
    }
    if strict && std::str::from_utf8(&listed.stdout).is_err() {
        return Err(git_failure(format!(
            "Unrepresentable index path in {worktree}"
        )));
    }
    let listed = listed.text();
    let mut seen = HashSet::new();
    let tracked: Vec<String> = nul_list(&listed)
        .filter(|path| seen.insert(*path))
        .map(str::to_owned)
        .collect();
    let mut ignored_by = std::collections::HashMap::new();
    if let Some(checked) = checked.filter(|checked| checked.code == 0) {
        for record in checked.text().split('\n') {
            if let Some((source, line, path)) = regenerable::check_ignore_record(record) {
                ignored_by.insert(
                    path.trim_end_matches('/').to_owned(),
                    (source.to_owned(), line),
                );
            }
        }
    }
    let untracked_files = nul_list(&others.text()).map(str::to_owned).collect();
    let root = worktree.to_owned();
    let tracked_set: HashSet<String> = tracked.iter().cloned().collect();
    let (ignored, untracked) = blocking(move || {
        let ignored = if caches {
            super::aside::cache_entries(Path::new(&root), ignored)
        } else if strict {
            super::aside::build_entries(Path::new(&root), ignored)
        } else {
            ignored
        };
        let evidence = Evidence {
            tracked: tracked_set,
            ignored_by,
            source: Disk { root },
            strict,
        };
        let verdicts = |entries: Vec<String>| -> Result<Vec<Verdict>, Fault> {
            let found = evidence.classify(&entries)?;
            Ok(entries
                .into_iter()
                .zip(found)
                .map(|(path, regenerable)| Verdict { path, regenerable })
                .collect())
        };
        Ok::<_, Fault>((verdicts(ignored)?, verdicts(untracked)?))
    })
    .await??;
    Ok(Files {
        ignored,
        untracked,
        untracked_files,
        changed,
        tracked,
        fingerprint,
    })
}

/// The worktree's git dir as `git rev-parse --git-dir` names it, read from its `.git`: the folder itself, or the file
/// a linked worktree has (`gitdir: <path>`, absolute or relative to the worktree). git itself when neither is there.
pub async fn git_dir(git: &Git, worktree: &str) -> Result<String, Fault> {
    let dot_git = resolve(worktree, ".git");
    let base = worktree.to_owned();
    let named =
        blocking(move || -> Result<Option<String>, Fault> {
            match std::fs::metadata(&dot_git) {
                Ok(meta) if meta.is_dir() => Ok(Some(dot_git)),
                Ok(meta) if meta.is_file() => {
                    let bytes = std::fs::read(&dot_git)
                        .map_err(|error| super::tree::fault(&error, "open", Path::new(&dot_git)))?;
                    Ok(gitdir_line(&String::from_utf8_lossy(&bytes))
                        .map(|named| resolve(&base, named)))
                }
                _ => Ok(None),
            }
        })
        .await??;
    if let Some(named) = named {
        return Ok(named);
    }
    Ok(resolve(
        worktree,
        js_trim(&git.text(worktree, &["rev-parse", "--git-dir"]).await?),
    ))
}

/// `/^gitdir: (.+)$/m`, trimmed: the first line that starts so and names something.
fn gitdir_line(text: &str) -> Option<&str> {
    text.split(['\n', '\r', '\u{2028}', '\u{2029}'])
        .find_map(|line| {
            line.strip_prefix("gitdir: ")
                .filter(|rest| !rest.is_empty())
        })
        .map(js_trim)
        .filter(|named| !named.is_empty())
}

/// The half-done git operation in the worktree, or none.
pub async fn in_progress(git: &Git, worktree: &str) -> Result<Option<&'static str>, Fault> {
    let dir = git_dir(git, worktree).await?;
    blocking(move || {
        IN_PROGRESS.into_iter().find(|marker| {
            !std::fs::symlink_metadata(Path::new(&dir).join(marker))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        })
    })
    .await
}

/// Main sends the two file lists as git returned them and only the ignored paths that need a walk.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    tracked: Vec<String>,
    untracked_files: Vec<String>,
    ignored: Vec<String>,
    /// Never skip an ordinary file when deciding whether its checkout can go.
    #[serde(skip)]
    builds_only: bool,
    #[serde(skip)]
    internal: Option<Internal>,
    sessions_root: std::path::PathBuf,
    temp: std::path::PathBuf,
    home: std::path::PathBuf,
}

/// Stock uses node's `path.relative` on real paths. Only Windows folds case; keep the worktree's own spelling.
fn session_relative<'a>(root: &Path, worktree: &'a Path) -> Option<&'a Path> {
    let mut remaining = worktree.components();
    for base in root.components() {
        let part = remaining.next()?;
        if part == base {
            continue;
        }
        #[cfg(windows)]
        {
            let part = part.as_os_str().to_str()?;
            let base = base.as_os_str().to_str()?;
            let same = if part.is_ascii() && base.is_ascii() {
                part.eq_ignore_ascii_case(base)
            } else {
                part.to_lowercase() == base.to_lowercase()
            };
            if same {
                continue;
            }
        }
        return None;
    }
    let relative = remaining.as_path();
    // Stock also rejects a first component named e.g. `..notes`, not just a parent step.
    (!relative.to_str()?.starts_with("..")).then_some(relative)
}

/// `getDefaultSessionDirName` checks temp first because on Windows it is usually inside home.
fn session_name(worktree: &str, temp: &Path, home: &Path) -> String {
    let resolved;
    let path = if Path::new(worktree)
        .components()
        .any(|part| part == std::path::Component::ParentDir)
    {
        resolved = resolve("", worktree);
        Path::new(&resolved)
    } else {
        Path::new(worktree)
    };
    let dashed = |c| match c {
        '/' | '\\' | ':' => '-',
        _ => c,
    };
    for (root, prefix) in [(temp, "-tmp"), (home, "")] {
        if let Some(relative) = session_relative(root, path) {
            let mut name = String::with_capacity(prefix.len() + 1 + relative.as_os_str().len());
            name.push_str(prefix);
            for part in relative.components() {
                name.push('-');
                let part = part.as_os_str().to_str().expect("UTF-8 worktree");
                name.extend(part.chars().map(dashed));
            }
            if name.is_empty() {
                name.push('-');
            }
            return name;
        }
    }
    let mut name = String::with_capacity(worktree.len() + 4);
    name.push_str("--");
    let whole = worktree.strip_prefix(['/', '\\']).unwrap_or(worktree);
    name.extend(whole.chars().map(dashed));
    name.push_str("--");
    name
}

/// Early pressure can reach a linked checkout outside Momo. Require a
/// complete walk on the measured volume, including all other outputs.
/// After a move the target's parent has our own timestamp.
struct Internal {
    device: u64,
    git_dir: String,
    parents: HashSet<std::path::PathBuf>,
}

impl Internal {
    fn latest(&self, worktree: &str, moved: bool, scope: &Scope) -> Option<f64> {
        let mut newest = 0.0_f64;
        let mut dirs = vec![std::path::PathBuf::from(worktree)];
        let mut inspect = |path: &Path| {
            let meta = path.symlink_metadata().ok()?;
            #[cfg(unix)]
            let device = std::os::unix::fs::MetadataExt::dev(&meta);
            #[cfg(not(unix))]
            let device = super::sizes::lstat(path)?.dev;
            if device != self.device || meta.modified().is_err() {
                return None;
            }
            if !moved || !self.parents.contains(path) {
                newest = newest.max(mtime_ms(&meta));
            }
            Some(meta)
        };
        for name in ["HEAD", "index", "logs/HEAD"] {
            if !inspect(&under(&self.git_dir, name))?.is_file() {
                return None;
            }
        }
        inspect(Path::new(worktree))?;
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).ok()? {
                if scope.cancelled() {
                    return None;
                }
                let path = entry.ok()?.path();
                let meta = inspect(&path)?;
                if meta.is_dir() && !crate::fs::disk::linked(&meta) {
                    dirs.push(path);
                }
            }
        }
        Some(newest)
    }
}

impl Activity {
    fn stamps(&self) -> impl Iterator<Item = &String> {
        self.tracked.iter().chain(&self.untracked_files)
    }

    /// Recheck the same files after moving builds aside. Our own moves update the checkout directory,
    /// so only the first inspection (`last_activity`) includes its mtime.
    pub(super) fn latest_write(&self, worktree: &str, scope: &Scope) -> Result<Option<f64>, Fault> {
        self.writes(worktree, scope, true)
    }

    fn writes(&self, worktree: &str, scope: &Scope, moved: bool) -> Result<Option<f64>, Fault> {
        let mut newest = 0.0_f64;
        if let Some(internal) = &self.internal {
            let Some(latest) = internal.latest(worktree, moved, scope) else {
                return Ok(None);
            };
            newest = latest;
        } else {
            for (index, relative) in self.stamps().enumerate() {
                if index % 256 == 0 {
                    super::tree::live(scope)?;
                }
                if let Ok(meta) = std::fs::symlink_metadata(under(worktree, relative)) {
                    newest = newest.max(mtime_ms(&meta));
                }
            }
            let mut left = ACTIVITY_WALK_LIMIT;
            for entry in &self.ignored {
                super::tree::live(scope)?;
                let path = under(worktree, entry.trim_end_matches('/'));
                let (time, complete) = newest_under(&path, &mut left);
                newest = newest.max(time);
                if !complete && !self.builds_only {
                    return Ok(None);
                }
            }
        }
        let name = session_name(worktree, &self.temp, &self.home);
        let sessions = self.sessions_root.join(name);
        match std::fs::read_dir(sessions) {
            Ok(entries) => {
                for entry in entries {
                    match entry.and_then(|e| std::fs::metadata(e.path())) {
                        Ok(meta) if meta.modified().is_ok() => newest = newest.max(mtime_ms(&meta)),
                        _ if self.internal.is_some() => return Ok(None),
                        _ => (),
                    }
                }
            }
            Err(error)
                if self.internal.is_some() && error.kind() != std::io::ErrorKind::NotFound =>
            {
                return Ok(None);
            }
            Err(_) => (),
        }
        Ok(Some(newest))
    }
}

/// When anything in the worktree last changed (epoch ms): its HEAD commit, its git dir's HEAD, index and reflog, the
/// folder, every tracked and untracked file, every ignored entry no tool makes again and the newest session file stock
/// omp wrote for it. None (`Infinity`) when the ignored entries hold more than `ACTIVITY_WALK_LIMIT` entries.
pub async fn last_activity(
    git: &Git,
    worktree: &str,
    activity: Arc<Activity>,
    scope: &Scope,
) -> Result<Option<f64>, Fault> {
    activity_at(git, worktree, activity, scope, "HEAD").await
}

async fn activity_at(
    git: &Git,
    worktree: &str,
    activity: Arc<Activity>,
    scope: &Scope,
    revision: &str,
) -> Result<Option<f64>, Fault> {
    let paths = activity.stamps().chain(&activity.ignored);
    super::tree::relative_entries(paths.map(String::as_str))?;
    let log = ["log", "-1", "--format=%ct", revision, "--"];
    let (committed, dir) = tokio::join!(git.text(worktree, &log), git_dir(git, worktree));
    let dir = dir?;
    let committed = match committed {
        Ok(text) if activity.internal.is_some() => {
            let Ok(at) = js_trim(&text).parse::<u64>() else {
                return Ok(None);
            };
            at as f64
        }
        Ok(text) => js_number(js_trim(&text)),
        // An unborn checkout can still have build output. An orphan, on
        // the other hand, must have a readable commit at its verified tip.
        Err(_) if revision == "HEAD" && activity.internal.is_none() => 0.0,
        Err(error) => return Err(error),
    };
    let worktree = worktree.to_owned();
    let scope = scope.clone();
    blocking(move || {
        let Some(writes) = activity.writes(&worktree, &scope, false)? else {
            return Ok(None);
        };
        let mut newest = writes.max(committed * 1000.0);
        let mut stamp = |path: &Path| {
            if let Ok(meta) = std::fs::symlink_metadata(path) {
                newest = newest.max(mtime_ms(&meta));
            }
        };
        stamp(Path::new(&worktree));
        for name in ["HEAD", "index", "logs/HEAD"] {
            stamp(&under(&dir, name));
        }
        Ok(Some(newest))
    })
    .await?
}

/// `Number(text) || 0` for git's `%ct`: decimal digits, else 0.
fn js_number(text: &str) -> f64 {
    text.parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
}

/// Read at most the budget's worth of names. Keep the timestamps already
/// seen, including each ignored root even when a sibling uses up the budget.
/// Only the independent build sweep can proceed after a truncated walk.
fn newest_under(target: &Path, left: &mut usize) -> (f64, bool) {
    let mut newest = 0.0f64;
    let mut pending = vec![target.to_owned()];
    let mut complete = true;
    while let Some(path) = pending.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        newest = newest.max(mtime_ms(&meta));
        if !meta.is_dir() {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&path) else {
            continue;
        };
        for entry in entries.flatten() {
            if *left == 0 {
                complete = false;
                break;
            }
            *left -= 1;
            pending.push(entry.path());
        }
    }
    (newest, complete)
}

/// What the project of one linked checkout makes again, for a pass nobody asked for: `Judged::set_aside` moves it out
/// and `Confirmed::free` deletes it. A folder counts only while all of this holds, and stays whole at any doubt:
///
/// - the evidence is `Evidence::strict`'s;
/// - git ignores the folder itself and tracks nothing in it, asked again last (`ignored_only`);
/// - it is a real folder reached through no link, and nothing in it is somebody's by its name, leads out of the checkout
///   or to nothing, or cannot be read (`aside::at::keeps`).
///
/// Tracked, changed and untracked files, commits, `.env` files and every other ignored file stay, landed or not. The
/// caller holds the repository lock and the pool's folder claim until the folders are moved and settled. None: kept
/// whole for a reason that can pass (a process in it, a git operation half done, a lock, activity since `cutoff`).
pub async fn judge_artifacts(
    git: &Git,
    primary: &str,
    worktree: &str,
    cutoff: u64,
    scope: &Scope,
) -> Result<Option<Judged>, Fault> {
    Ok(inspect_artifacts(git, primary, worktree, cutoff, scope)
        .await?
        .ready())
}

/// The reason travels with the checkout through the claim, inspection and
/// confirmation. A hold is not a failed Git or filesystem operation.
pub enum Reclaim<T> {
    Ready(T),
    Keep(&'static str),
}

impl<T> Reclaim<T> {
    pub fn ready(self) -> Option<T> {
        match self {
            Self::Ready(value) => Some(value),
            Self::Keep(_) => None,
        }
    }
}

pub async fn inspect_artifacts(
    git: &Git,
    primary: &str,
    worktree: &str,
    cutoff: u64,
    scope: &Scope,
) -> Result<Reclaim<Judged>, Fault> {
    judge(git, primary, worktree, cutoff, scope, Inspection::Builds).await
}

pub async fn inspect_targets(
    git: &Git,
    primary: &str,
    worktree: &str,
    cutoff: u64,
    device: u64,
    scope: &Scope,
) -> Result<Reclaim<Judged>, Fault> {
    judge(
        git,
        primary,
        worktree,
        cutoff,
        scope,
        Inspection::Targets(device),
    )
    .await
}

pub async fn inspect_caches(
    git: &Git,
    primary: &str,
    worktree: &str,
    cutoff: u64,
    scope: &Scope,
) -> Result<Reclaim<Judged>, Fault> {
    judge(git, primary, worktree, cutoff, scope, Inspection::Caches).await
}

pub async fn inspect_merged_caches(
    git: &Git,
    primary: &str,
    worktree: &str,
    branch: &str,
    tip: &str,
    scope: &Scope,
) -> Result<Reclaim<Judged>, Fault> {
    merged_builds(git, primary, worktree, branch, tip, scope, true).await
}

/// Only an integrated worker is exempt from the usual idle window.
/// Establish the proof independently of callers' clocks and recheck it
/// after moving builds out of the way, before confirming deletion.
pub async fn inspect_merged(
    git: &Git,
    primary: &str,
    worktree: &str,
    branch: &str,
    tip: &str,
    scope: &Scope,
) -> Result<Reclaim<Judged>, Fault> {
    merged_builds(git, primary, worktree, branch, tip, scope, false).await
}

async fn merged_builds(
    git: &Git,
    primary: &str,
    worktree: &str,
    branch: &str,
    tip: &str,
    scope: &Scope,
    caches: bool,
) -> Result<Reclaim<Judged>, Fault> {
    if crate::git::branches::integrated_worker_tip(git, primary, worktree, branch)
        .await?
        .as_deref()
        != Some(tip)
    {
        return Ok(Reclaim::Keep("merge_changed"));
    }
    // Compared with the times of files, which a manual clock never moves.
    let cutoff = crate::clock::wall_ms().saturating_add(1);
    judge(
        git,
        primary,
        worktree,
        cutoff,
        scope,
        Inspection::Merged { caches },
    )
    .await
}

/// Only the bot registry can offer an integration checkout. It may be
/// a main checkout. Never expose that exception to worktree removal.
pub async fn inspect_integration(
    git: &Git,
    primary: &str,
    worktree: &str,
    cutoff: u64,
    scope: &Scope,
) -> Result<Reclaim<Judged>, Fault> {
    judge(
        git,
        primary,
        worktree,
        cutoff,
        scope,
        Inspection::Integration,
    )
    .await
}

/// The caller proves the original worker's pointer, branch and ownership
/// under the checkout lock, and supplies a Git runner with a separate index.
/// Never authorize removal of the checkout through this entry point.
pub async fn judge_orphan_artifacts(
    git: &Git,
    primary: &str,
    worktree: &str,
    tip: &str,
    cutoff: u64,
    caches: bool,
    scope: &Scope,
) -> Result<Option<Judged>, Fault> {
    Ok(judge(
        git,
        primary,
        worktree,
        cutoff,
        scope,
        Inspection::OrphanBuilds { tip, caches },
    )
    .await?
    .ready())
}

enum Inspection<'a> {
    Worker,
    Builds,
    Integration,
    Merged { caches: bool },
    Caches,
    Targets(u64),
    OrphanBuilds { tip: &'a str, caches: bool },
}

/// A worker removal has to account for *every* ignored entry. Hold the
/// resulting Cargo locks until Git finishes. Never move a cache as part of
/// judging a checkout that may still have to stay.
pub(super) async fn judge_worker(
    git: &Git,
    primary: &str,
    worktree: &str,
    cutoff: u64,
) -> Result<Option<Judged>, Fault> {
    Ok(judge(
        git,
        primary,
        worktree,
        cutoff,
        git.scope(),
        Inspection::Worker,
    )
    .await?
    .ready())
}

fn worker_output(entry: &str) -> bool {
    regenerable::momo_cache_entry(entry.trim_end_matches('/')) || project_output(entry)
}

impl Judged {
    /// An open tab can give back the project's builds. Leave Momo's own
    /// caches for a later pass and do not mark a partial sweep complete.
    pub fn only_project_outputs(&mut self) {
        self.candidates.retain(|c| project_output(&c.entry));
    }
}

fn project_output(entry: &str) -> bool {
    regenerable::node_cache_entry(entry.trim_end_matches('/'))
        || entry
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .is_some_and(|name| {
                matches!(name, "target" | "node_modules" | "out" | "dist")
                    || name.starts_with(".next")
            })
}

/// Keep local environment files and databases even when someone added
/// them to git. Tracked configuration templates remain project inputs.
pub(super) fn tracked_data(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    if matches!(
        name.as_str(),
        ".env.example" | ".env.sample" | ".env.template"
    ) || name.ends_with(".env") && !name.starts_with(".env")
    {
        return false;
    }
    super::aside::personal(&name) || super::aside::key(&name)
}

async fn judge(
    git: &Git,
    primary: &str,
    worktree: &str,
    cutoff: u64,
    scope: &Scope,
    inspection: Inspection<'_>,
) -> Result<Reclaim<Judged>, Fault> {
    use crate::git::worktree::registered_linked;
    let whole = matches!(inspection, Inspection::Worker);
    let integration = matches!(inspection, Inspection::Integration);
    let merged = matches!(inspection, Inspection::Merged { .. });
    let caches = matches!(
        inspection,
        Inspection::Caches
            | Inspection::Merged { caches: true }
            | Inspection::OrphanBuilds { caches: true, .. }
    );
    let targets = matches!(inspection, Inspection::Targets(_));
    let (repo, real, revision) = match inspection {
        Inspection::Integration if primary == worktree => {
            use crate::git::read;
            let path = Path::new(worktree);
            if path.file_name().is_none_or(|part| part != "integration")
                || !path
                    .join(".git")
                    .symlink_metadata()
                    .is_ok_and(|meta| meta.is_dir())
                || read::repo_root(git, worktree).await?.as_deref() != Some(worktree)
            {
                return Ok(Reclaim::Keep("integration_identity"));
            }
            (
                read::primary_root(git, worktree).await?,
                worktree.to_owned(),
                "HEAD",
            )
        }
        // The scratch index shares objects with the primary. Its HEAD is
        // unrelated to the folder being inspected.
        Inspection::OrphanBuilds { tip, .. } => (primary.to_owned(), worktree.to_owned(), tip),
        _ => {
            let (repo, real) = registered_linked(git, worktree).await?;
            (repo, real, "HEAD")
        }
    };
    if repo != primary || real != worktree || in_progress(git, worktree).await?.is_some() {
        return Ok(Reclaim::Keep("git_or_identity"));
    }
    if !whole && !targets && !caches {
        let (cut_off, held) = (real.clone(), scope.clone());
        blocking(move || drop_confirmed(Path::new(&cut_off), &held, !integration)).await?;
    }
    let mut files = read_files(git, worktree, true, caches).await?;
    if integration {
        // A bot home can also contain personal software. Restrict this
        // exception to Cargo's build in the native Momo workspace.
        if !files
            .tracked
            .iter()
            .any(|path| path == "native/momo/Cargo.toml")
        {
            return Ok(Reclaim::Keep("integration_manifest"));
        }
        files
            .ignored
            .retain(|entry| entry.path == "native/momo/target/");
        files
            .untracked
            .retain(|entry| entry.path == "native/momo/target/");
    }
    if whole {
        if files.dirty_count() != 0
            || !files.untracked.is_empty()
            || files
                .ignored
                .iter()
                .any(|entry| !worker_output(&entry.path))
            || files.tracked.iter().any(|path| tracked_data(path))
        {
            return Ok(Reclaim::Keep("local_changes"));
        }
        files.tracked.push(".git".to_owned());
    }
    let mut entries = Vec::new();
    let mut ignored = Vec::new();
    for entry in files.ignored {
        let name = entry.path.trim_end_matches('/');
        let target = Path::new(name).ends_with("target");
        let node_cache = regenerable::node_cache_entry(name);
        if (merged && !worker_output(&entry.path))
            || (targets && !target)
            || (caches
                && (!project_output(&entry.path)
                    || (!node_cache && name.split('/').any(|s| s == "node_modules"))))
            || ((targets || caches)
                && target
                && entry
                    .regenerable
                    .as_ref()
                    .is_none_or(|r| r.reason != "cachedir-tag"))
        {
            ignored.push(entry.path);
            continue;
        }
        // A generic cache tag can describe a folder unrelated to a
        // build. Only a tracked Rust workspace proves a tagged target.
        if (merged || targets || caches)
            && let Some(rule) = &entry.regenerable
            && rule.reason == "cachedir-tag"
            && !entry.path.strip_suffix("target/").is_some_and(|parent| {
                (parent.is_empty() || parent.ends_with('/'))
                    && files
                        .tracked
                        .iter()
                        .any(|f| f == &format!("{parent}Cargo.toml"))
            })
        {
            ignored.push(entry.path);
            continue;
        }
        match entry.regenerable {
            Some(rule)
                if entry.path.ends_with('/') && (!integration || rule.reason == "cachedir-tag") =>
            {
                let reason = if targets {
                    "idle-cargo-build".to_owned()
                } else if integration || ((merged || caches) && rule.reason == "cachedir-tag") {
                    "cargo-build".to_owned()
                } else {
                    rule.reason
                };
                entries.push((entry.path.trim_end_matches('/').to_owned(), reason));
            }
            _ => ignored.push(entry.path),
        }
    }
    if whole && !ignored.is_empty() {
        return Ok(Reclaim::Keep("local_files"));
    }
    let mut unproven = 0;
    if cfg!(windows) {
        if !windows_builds(merged, &mut entries) {
            return Ok(Reclaim::Keep("unsupported_build"));
        }
    } else {
        // A folder with no evidence of being disposable must still appear in
        // the report. Its name alone is never enough to move or delete it.
        unproven = ignored
            .iter()
            .chain(files.untracked.iter().map(|v| &v.path))
            .filter(|path| {
                path.ends_with('/')
                    && worker_output(path)
                    && (!caches || !Path::new(path).ends_with("node_modules"))
                    && (!targets || Path::new(path).ends_with("target"))
            })
            .count();
    }
    let required = entries.len() + unproven;
    let internal = if let Inspection::Targets(device) = inspection {
        if cfg!(not(target_os = "macos"))
            || device == 0
            || super::sizes::lstat(Path::new(worktree)).is_none_or(|m| !m.dir || m.dev != device)
        {
            return Ok(Reclaim::Keep("volume"));
        }
        Some(Internal {
            device,
            git_dir: git_dir(git, worktree).await?,
            parents: entries
                .iter()
                .filter_map(|(entry, _)| under(worktree, entry).parent().map(Path::to_owned))
                .collect(),
        })
    } else {
        None
    };
    let activity = Arc::new(Activity {
        internal,
        tracked: files.tracked,
        untracked_files: files.untracked_files,
        ignored,
        builds_only: !whole,
        sessions_root: crate::fs::path::omp_agent_dir().join("sessions"),
        home: crate::paths::momo_home(),
        temp: std::env::temp_dir(),
    });
    let judged = |candidates| {
        Ok(Reclaim::Ready(Judged {
            expected: required,
            worktree: real.clone().into(),
            activity: activity.clone(),
            candidates,
            cutoff,
        }))
    };
    if !whole && entries.is_empty() {
        return judged(Vec::new());
    }
    if activity_at(git, worktree, activity.clone(), scope, revision)
        .await?
        .is_none_or(|time| time >= cutoff as f64)
    {
        return Ok(Reclaim::Keep("recent_activity"));
    }
    // Windows checks held directory handles after verifying the whole tree.
    // For a build alone they are the process check. Trying every folder is
    // slow, so the caller backs off as it does for an open file.
    if !(cfg!(windows) && whole || worker_idle(worktree, scope).await?) {
        return Ok(Reclaim::Keep(if cfg!(windows) {
            "open_file"
        } else {
            "process"
        }));
    }
    let list = git
        .text(primary, &["worktree", "list", "--porcelain", "-z"])
        .await?;
    if super::cleanup::locked_paths(&list)
        .iter()
        .any(|p| super::cleanup::holds(p, worktree))
    {
        return Ok(Reclaim::Keep("locked"));
    }
    let (root, held) = (real.clone(), scope.clone());
    // Check the times inside builds in the same no-follow walk as their contents. A large dependency tree can
    // exceed the limit on the separate activity walk of ordinary ignored files.
    let candidates = blocking(move || {
        let mut candidates = Vec::new();
        for (entry, reason) in entries {
            if let Some(candidate) =
                reclaimable(&root, entry, reason, cutoff, merged, caches, &held)?
            {
                candidates.push(candidate);
            }
        }
        let busy =
            !candidates.is_empty() && super::aside::readers(&[Path::new(&root)], candidates.iter());
        #[cfg(windows)]
        let busy = busy
            || (candidates.iter())
                .any(|c| super::aside::in_use((Path::new(&root), &c.entry), true, &held));
        Ok::<_, std::io::Error>((candidates, busy))
    })
    .await?;
    super::tree::live(scope)?;
    let Ok((mut candidates, busy)) = candidates else {
        return Ok(Reclaim::Keep("busy_build"));
    };
    if busy {
        return Ok(Reclaim::Keep("open_file"));
    }
    let names: Vec<&str> = candidates.iter().map(|c| c.entry.as_str()).collect();
    let still = ignored_only(git, worktree, &names).await?;
    candidates.retain(|candidate| still.contains(&candidate.entry));
    if (whole && candidates.len() != required) || in_progress(git, worktree).await?.is_some() {
        return Ok(Reclaim::Keep("git_changed"));
    }
    judged(candidates)
}

/// Windows gives back only what `aside/windows.rs` can judge: the Cargo builds of a merged worker. False: a checkout
/// with other output, a whole one above all, stays as it is.
fn windows_builds(merged: bool, entries: &mut Vec<(String, String)>) -> bool {
    if merged {
        entries.retain(|(_, reason)| reason == "cargo-build");
    }
    merged || entries.is_empty()
}

/// The folders of `entries` git ignores by name and tracks nothing in, read from git now. A name git has to quote is
/// left out.
pub(super) async fn ignored_only(
    git: &Git,
    worktree: &str,
    entries: &[&str],
) -> Result<HashSet<String>, Fault> {
    if entries.is_empty() {
        return Ok(HashSet::new());
    }
    // The trailing slash tells Git to apply directory-only rules even after a folder moved aside.
    let directories: Vec<_> = entries.iter().map(|path| format!("{path}/")).collect();
    let mut check = vec!["-c", "core.quotePath=false", "check-ignore", "--"];
    check.extend(directories.iter().map(String::as_str));
    // `check-ignore` reads its names literally and refuses --literal-pathspecs.
    let mut list = vec!["--literal-pathspecs", "ls-files", "-z", "--"];
    list.extend(entries);
    let (ignored, tracked) = tokio::join!(
        git.capped(worktree, &check, LIST_MAX_BYTES),
        git.capped(worktree, &list, LIST_MAX_BYTES)
    );
    let (ignored, tracked) = (ignored?, tracked?);
    // 1: none is ignored.
    if !matches!(ignored.code, 0 | 1) || ignored.truncated || tracked.code != 0 || tracked.truncated
    {
        return Err(git_failure(format!(
            "git check-ignore failed in {worktree}"
        )));
    }
    let (ignored, tracked) = (ignored.text(), tracked.text());
    let tracked: Vec<&str> = nul_list(&tracked).collect();
    let holds_tracked = |entry: &str| {
        tracked.iter().any(|path| {
            path.strip_prefix(entry)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    };
    Ok(ignored
        .split('\n')
        .filter_map(|entry| entry.strip_suffix('/'))
        .filter(|entry| entries.contains(entry) && !holds_tracked(entry))
        .map(str::to_owned)
        .collect())
}

/// The folder as a candidate while it is what it was judged to be: a real one reached through no link, untouched since
/// `cutoff`, its tag in place, its packages as their install left them, and with nothing of a person's in it.
fn reclaimable(
    root: &str,
    entry: String,
    reason: String,
    cutoff: u64,
    merged: bool,
    caches: bool,
    scope: &Scope,
) -> std::io::Result<Option<Candidate>> {
    use regenerable::Source;
    let target = under(root, &entry);
    let at = (Path::new(root), entry.as_str());
    let id = at::id(at)?;
    let disk = Disk {
        root: root.to_owned(),
    };
    let installed = (reason == "lockfile-dependencies")
        .then(|| super::saved::install_receipt(&target))
        .flatten();
    let kept = match reason.as_str() {
        "cachedir-tag" => {
            let tag = target.join("CACHEDIR.TAG").symlink_metadata();
            let tagged = tag.is_ok_and(|meta| meta.is_file()) && disk.cache_dir_tagged(&entry);
            (!tagged).then(|| "its tag is gone".to_owned())
        }
        "lockfile-dependencies" if installed.is_none() => Some("no install receipt".to_owned()),
        _ => None,
    };
    let place = Place {
        worktree: Path::new(root),
        entry: &entry,
        moved: &[],
        cutoff,
        merged,
        proof: match reason.as_str() {
            "momo-build" => super::aside::Proof::Stamp,
            "cargo-build" => super::aside::Proof::Cargo,
            "idle-cargo-build" => super::aside::Proof::IdleCargo,
            _ if caches || (merged && reason != "lockfile-dependencies") => {
                super::aside::Proof::Cache
            }
            _ => super::aside::Proof::Basic,
        },
    };
    let mut locks = Vec::new();
    let cargo = matches!(
        reason.as_str(),
        "cachedir-tag" | "cargo-build" | "idle-cargo-build"
    )
    .then_some(&mut locks);
    if let Some(why) = kept.or(at::keeps(at, Some(&place), installed, cargo, scope)?) {
        super::report_build_hold(at.0, &format!("{entry}: {why}"));
        return Ok(None);
    }
    Ok(Some(Candidate {
        merged,
        proof: place.proof,
        entry,
        id,
        installed,
        _locks: locks,
    }))
}

/// Last process check under the removal claim. Windows has no cwd
/// inventory. A handle in a subdirectory can keep it busy even when the
/// root can be opened for deletion.
#[cfg(windows)]
pub(super) async fn worker_idle(worktree: &str, scope: &Scope) -> Result<bool, Fault> {
    let root = worktree.to_owned();
    let scope = scope.clone();
    blocking(move || folders_free(Path::new(&root), &scope)).await
}

/// `worker_idle` where the caller may block.
#[cfg(windows)]
pub(super) fn folders_free(root: &Path, scope: &Scope) -> bool {
    fn available(path: &Path, scope: &Scope) -> std::io::Result<bool> {
        if scope.cancelled() {
            return Ok(false);
        }
        // Hold each ancestor without following a junction. DELETE access
        // fails if a working directory handle denies delete sharing.
        let _held = super::saved::entry::windows_directory(path, 0x10080)?;
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() && !available(&entry.path(), scope)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    available(root, scope).unwrap_or(false)
}

#[cfg(not(windows))]
pub(super) async fn worker_idle(worktree: &str, scope: &Scope) -> Result<bool, Fault> {
    Ok(process_folders(scope).await?.is_some_and(|folders| {
        !folders
            .iter()
            .any(|folder| super::cleanup::holds(worktree, folder))
    }))
}

/// Whether a process works in one of `folders`; also yes when this system cannot tell.
/// Windows asks the folders themselves (`folders_free`, `aside::in_use`).
#[cfg(not(windows))]
pub(super) fn processes_in(folders: &[&Path]) -> bool {
    read_process_folders().is_none_or(|dirs| {
        dirs.iter().any(|dir| {
            folders
                .iter()
                .any(|folder| Path::new(dir).starts_with(folder))
        })
    })
}

/// Finishes what an earlier pass had decided to delete and could not (the app ended, a process was in it): of this
/// checkout, whose claim the caller holds, and of checkouts that are gone. Only the very folder its name was given for
/// goes (`aside::confirmed`), by descriptors and following no link. Everything else beside a checkout stays: a folder
/// that was only moved out and could not go back, one somebody put under such a name, and the `.momo-cargo-…` folders of
/// an older Momo, whose names do not say what they were.
fn drop_confirmed(worktree: &Path, scope: &Scope, include_gone: bool) {
    let (Some(parent), Some(own)) = (worktree.parent(), worktree.file_name()) else {
        return;
    };
    for entry in std::fs::read_dir(parent).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some((id, checkout)) = confirmed(name) else {
            continue;
        };
        let gone = || {
            let found = std::fs::symlink_metadata(parent.join(checkout));
            found.is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        };
        let at = (parent, name);
        let Some(found) = at::id(at).ok().filter(|found| found.text() == id) else {
            continue;
        };
        if own != checkout && !(include_gone && gone()) {
            continue;
        }
        #[cfg(windows)]
        let used = super::aside::in_use(at, false, scope);
        #[cfg(not(windows))]
        let used = processes_in(&[&entry.path()])
            || super::aside::readers(&[&entry.path()], std::iter::empty());
        if used {
            continue;
        }
        // Nothing dates its install any more, so any key in it keeps it, a package's own too.
        let kept = at::keeps(at, None, None, None, scope).unwrap_or_else(|e| Some(e.to_string()));
        let kept = kept.or_else(|| Some(at::remove(at, found, scope).err()?.to_string()));
        if let Some(why) = kept {
            eprintln!("[disk-care] kept {}: {why}", entry.path().display());
        }
    }
}

/// The working folders of this user's running processes; none where this platform cannot tell (Windows), and every
/// caller then keeps what it would have touched. Read from the kernel, never through a tool whose output depends on
/// the locale: `lsof` without a UTF-8 locale (an app started from Finder) writes a folder named in Korean or with emoji
/// as `\xNN` escapes, which match no workspace, so a process inside one went unseen. macOS: every process id
/// (`proc_listallpids`) and its working folder (`PROC_PIDVNODEPATHINFO`); Linux: each `/proc/<pid>/cwd`. A process
/// that is gone or not this user's has no folder to read and is passed over, as before. A folder whose name is not
/// UTF-8 cannot be compared with a workspace's path: the whole answer is then none (cannot tell, keep).
pub async fn process_folders(scope: &Scope) -> Result<Option<Vec<String>>, Fault> {
    super::tree::live(scope)?;
    blocking(read_process_folders).await
}

#[cfg(target_os = "macos")]
fn read_process_folders() -> Option<Vec<String>> {
    let mut folders = Vec::new();
    for pid in crate::sys::pids()? {
        if let Some(bytes) = crate::sys::cwd_bytes(pid) {
            folders.push(String::from_utf8(bytes).ok()?);
        }
    }
    Some(folders)
}

#[cfg(target_os = "linux")]
fn read_process_folders() -> Option<Vec<String>> {
    let mut folders = Vec::new();
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let name = entry.file_name();
        if !name
            .to_str()
            .is_some_and(|pid| pid.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        if let Ok(cwd) = std::fs::read_link(entry.path().join("cwd")) {
            folders.push(cwd.into_os_string().into_string().ok()?);
        }
    }
    Some(folders)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn read_process_folders() -> Option<Vec<String>> {
    None
}

#[cfg(test)]
pub(super) mod tests {
    #[cfg(unix)]
    use super::super::aside::Confirmed;
    #[cfg(target_os = "macos")]
    use super::super::open_files::{Files, show};
    use super::*;

    type Enter = Box<dyn FnOnce() + Send>;
    type Hook = (&'static str, std::path::PathBuf, Enter);
    static STAGES: std::sync::Mutex<Vec<Hook>> = std::sync::Mutex::new(Vec::new());

    /// Stands in for somebody who comes to the checkout once it was judged free (`judged`), between the look at a
    /// folder and its move (`moving`), before one moved by mistake goes back (`returning`), or once its folders are out
    /// (`moved`).
    pub(in crate::disk) fn stage(name: &str, worktree: &Path) {
        let hook = {
            let mut hooks = STAGES.lock().unwrap();
            let at = hooks
                .iter()
                .position(|(at, tree, _)| *at == name && tree == worktree);
            at.map(|at| hooks.remove(at).2)
        };
        if let Some(hook) = hook {
            hook();
        }
    }

    pub(in crate::disk) fn at_stage(
        name: &'static str,
        worktree: &Path,
        hook: impl FnOnce() + Send + 'static,
    ) {
        let mut hooks = STAGES.lock().unwrap();
        hooks.push((name, worktree.to_owned(), Box::new(hook)));
    }

    /// Judged, moved out, looked at again and confirmed, as the callers do it.
    #[cfg(unix)]
    async fn set_aside(git: &Git, primary: &str, worktree: &str, cutoff: u64) -> Option<Confirmed> {
        let scope = Scope::detached();
        let judged = judge_artifacts(git, primary, worktree, cutoff, &scope).await;
        let aside = judged.unwrap()?.set_aside(&|| true)?;
        aside.settle(git, &scope).await.unwrap()?.confirm(&|| true)
    }

    /// Model a process's working directory. An attributes-only handle does not enforce sharing.
    #[cfg(windows)]
    pub(in crate::disk) fn open_as_cwd(path: &Path) -> std::io::Result<std::fs::File> {
        use std::os::windows::fs::OpenOptionsExt;

        std::fs::File::options()
            .access_mode(1) // FILE_LIST_DIRECTORY
            .share_mode(3) // FILE_SHARE_READ | FILE_SHARE_WRITE, no FILE_SHARE_DELETE
            .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS
            .open(path)
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_held_subdirectory_protects_the_whole_worker_on_windows() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("src/nested");
        std::fs::create_dir_all(&nested).unwrap();
        let scope = Scope::detached();
        let path = dir.path().to_str().unwrap();
        assert!(worker_idle(path, &scope).await.unwrap());
        let handle = open_as_cwd(&nested).unwrap();
        assert!(!worker_idle(path, &scope).await.unwrap());
        drop(handle);
        assert!(worker_idle(path, &scope).await.unwrap());
    }

    #[test]
    fn tracked_environment_templates_are_distinct_from_local_data() {
        for name in [
            "service/.env",
            ".ENV.production",
            "db/user.sqlite3",
            "signing.key",
        ] {
            assert!(tracked_data(name), "{name}");
        }
        for name in [
            "service/.env.example",
            "packaging/ai-memory.env",
            "db/schema.sql",
        ] {
            assert!(!tracked_data(name), "{name}");
        }
    }

    /// Files carry the system's time, so a clock a test moved says nothing about them. In a process of its own, since
    /// that clock is every test's.
    #[tokio::test]
    async fn a_merged_build_is_judged_by_the_time_its_files_are_written_in() {
        use crate::git::{repo_at, run::test_support::git, sh};
        const CHILD: &str = "MOMO_TEST_MERGED_CLOCK_CHILD";
        const TEST: &str = "a_merged_build_is_judged_by_the_time_its_files_are_written_in";
        if std::env::var_os(CHILD).is_none() {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            let status = child.args([TEST, "--nocapture"]).env(CHILD, "1").status();
            assert!(status.unwrap().success());
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let root = crate::fs::disk::spelled(&root.path().canonicalize().unwrap());
        let (main, tree) = (Path::new(&root).join("main"), Path::new(&root).join("tree"));
        let (primary, worktree) = (main.to_str().unwrap(), tree.to_str().unwrap());
        repo_at(&main);
        let branch = "momo/agent/worker";
        sh(&main, &["worktree", "add", "-qb", branch, worktree]);
        std::fs::write(tree.join(".gitignore"), "target/\n").unwrap();
        std::fs::write(tree.join("Cargo.toml"), "[workspace]\n").unwrap();
        sh(&tree, &["add", "-A"]);
        sh(&tree, &["commit", "-qm", "project"]);
        sh(&main, &["merge", "-q", "--ff-only", branch]);
        std::fs::create_dir(tree.join("target")).unwrap();
        let tag = "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n";
        std::fs::write(tree.join("target/CACHEDIR.TAG"), tag).unwrap();
        let tip = sh(&tree, &["rev-parse", "HEAD"]);
        let (git, scope) = (git(), Scope::detached());
        crate::clock::set_manual(1_000);
        let judged = inspect_merged(&git, primary, worktree, branch, &tip, &scope).await;
        crate::clock::set_real();
        match judged.unwrap() {
            Reclaim::Ready(judged) => assert_eq!(judged.candidates.len(), 1),
            Reclaim::Keep(reason) => panic!("kept: {reason}"),
        }
    }

    /// F33: a shell steps into `target/debug` between the last look at the running processes and the deletion.
    #[cfg(unix)]
    #[tokio::test]
    async fn disk_care_keeps_a_cargo_target_a_process_entered_after_it_was_judged_idle() {
        use crate::git::{repo_at, run::test_support::git, sh};
        use std::fs;
        use std::process::{Child, Command};
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let main = root.join("main");
        let tree = root.join("worker");
        let cwd = tree.to_str().unwrap();
        repo_at(&main);
        sh(&main, &["worktree", "add", "-qb", "worker", cwd]);
        fs::write(tree.join(".gitignore"), "target/\n").unwrap();
        fs::write(tree.join("Cargo.toml"), "[workspace]").unwrap();
        let debug = tree.join("target/debug");
        fs::create_dir_all(&debug).unwrap();
        fs::write(debug.join("app"), "output").unwrap();
        fs::write(
            tree.join("target/CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        )
        .unwrap();
        sh(&tree, &["add", "-A"]);
        sh(&tree, &["commit", "-qm", "work"]);
        let inside: std::sync::Arc<std::sync::Mutex<Option<Child>>> = Default::default();
        at_stage("judged", &tree, {
            let (inside, debug) = (inside.clone(), debug.clone());
            move || {
                let shell = Command::new("sleep").arg("600").current_dir(debug).spawn();
                *inside.lock().unwrap() = Some(shell.unwrap());
            }
        });
        let (git, scope) = (git(), Scope::detached());
        let primary = main.to_str().unwrap();
        let sweep = || set_aside(&git, primary, cwd, u64::MAX);
        let kept = sweep().await.is_none();
        let output = fs::read_to_string(debug.join("app"));
        let mut shell = inside.lock().unwrap().take().unwrap();
        shell.kill().unwrap();
        shell.wait().unwrap();
        assert!(kept);
        assert_eq!(output.unwrap(), "output");
        // An earlier pass that ended halfway left one behind, and so did one for a checkout that is gone.
        for checkout in ["worker", "gone", "main"] {
            doomed(&root, checkout);
        }
        let aside = sweep().await.unwrap();
        assert_eq!(aside.free(&scope).await.unwrap().1, 1);
        assert!(!tree.join("target").exists());
        let left: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| Some(confirmed(e.unwrap().file_name().to_str()?)?.1.to_owned()))
            .collect();
        assert_eq!(left, ["main"], "another checkout's is not ours to touch");
    }

    #[cfg(unix)]
    #[test]
    fn disk_care_drops_only_tagged_idle_cargo_targets_in_unlocked_linked_checkouts() {
        // A sibling's fork can keep the Cargo lock descriptor open after our drop.
        #[cfg(target_os = "macos")]
        crate::disk::temp_cleanup::tests::isolated_fixture_test(check_idle_cargo_targets);
        #[cfg(not(target_os = "macos"))]
        check_idle_cargo_targets();
    }

    #[cfg(unix)]
    #[tokio::main(flavor = "current_thread")]
    async fn check_idle_cargo_targets() {
        use crate::git::{repo_at, run::test_support::git, sh};
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let main = root.join("main");
        let tree = root.join("worker");
        let primary = main.to_str().unwrap();
        let cwd = tree.to_str().unwrap();
        repo_at(&main);
        sh(&main, &["worktree", "add", "-qb", "worker", cwd]);
        fs::write(tree.join(".gitignore"), "target/\n").unwrap();
        for folder in ["native/momo", "native/momo/crates/tauri-shell", "manual"] {
            let dir = tree.join(folder);
            fs::create_dir_all(dir.join("target/debug")).unwrap();
            fs::write(dir.join("Cargo.toml"), "[workspace]").unwrap();
            fs::write(dir.join("target/debug/app"), "output").unwrap();
            if folder != "manual" {
                fs::write(
                    dir.join("target/CACHEDIR.TAG"),
                    "Signature: 8a477f597d28d172789f06886806bc55\n",
                )
                .unwrap();
            }
        }
        sh(&tree, &["add", "-A"]);
        sh(&tree, &["commit", "-qm", "unmerged"]);
        let git = git();
        let scope = Scope::detached();
        let sweep = |cutoff| set_aside(&git, primary, cwd, cutoff);
        assert!(sweep(0).await.is_none());
        sh(&main, &["worktree", "lock", cwd]);
        assert!(sweep(u64::MAX).await.is_none());
        sh(&main, &["worktree", "unlock", cwd]);
        // A build with an explicit --target-dir can have its own cwd elsewhere.
        let lock = tree.join("native/momo/target/debug/.cargo-build-lock");
        fs::write(&lock, "").unwrap();
        let cargo = fs::File::open(lock).unwrap();
        cargo.try_lock().unwrap();
        assert!(sweep(u64::MAX).await.is_none());
        assert!(tree.join("native/momo/crates/tauri-shell/target").exists());
        cargo.unlock().unwrap();
        // The lock and the open descriptor are separate holds.
        #[cfg(target_os = "macos")]
        assert!(sweep(u64::MAX).await.is_none());
        drop(cargo);
        let aside = sweep(u64::MAX).await.unwrap();
        let (bytes, count) = aside.free(&scope).await.unwrap();
        assert_eq!(count, 2);
        assert!(bytes > 0);
        assert!(!tree.join("native/momo/target").exists());
        assert!(!tree.join("native/momo/crates/tauri-shell/target").exists());
        assert!(tree.join("manual/target/debug/app").exists());
        assert_eq!(sh(&tree, &["log", "-1", "--format=%s"]), "unmerged");
    }

    #[cfg(unix)]
    #[test]
    fn cargo_script_outputs_survive_only_the_idle_grace_after_a_merge() {
        // A sibling's fork can inherit the Cargo lock descriptor and appear as a reader.
        #[cfg(target_os = "macos")]
        crate::disk::temp_cleanup::tests::isolated_fixture_test(check_merged_cargo_outputs);
        #[cfg(not(target_os = "macos"))]
        check_merged_cargo_outputs();
    }

    #[cfg(unix)]
    #[tokio::main(flavor = "current_thread")]
    async fn check_merged_cargo_outputs() {
        use crate::git::{repo_at, run::test_support::git, sh};
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (main, tree) = (root.join("main"), root.join("worker"));
        let (primary, cwd) = (main.to_str().unwrap(), tree.to_str().unwrap());
        let branch = "momo/agent/worker";
        repo_at(&main);
        sh(&main, &["checkout", "-B", "dev"]);
        sh(&main, &["worktree", "add", "-qb", branch, cwd]);
        let target = tree.join("native/momo/target");
        fs::create_dir_all(&target).unwrap();
        fs::write(tree.join(".gitignore"), "target/\n").unwrap();
        fs::write(tree.join("native/momo/Cargo.toml"), "[workspace]\n").unwrap();
        sh(&tree, &["add", "-A"]);
        sh(&tree, &["commit", "-qm", "worker"]);
        let tip = sh(&tree, &["rev-parse", "HEAD"]);
        sh(&main, &["merge", "--ff-only", branch]);
        let git = git();
        let scope = Scope::detached();
        let merged = || async {
            match inspect_merged(&git, primary, cwd, branch, &tip, &scope)
                .await
                .unwrap()
            {
                Reclaim::Ready(judged) => judged,
                Reclaim::Keep(reason) => panic!("merged checkout kept: {reason}"),
            }
        };
        let unit = "release/build/bindings/1234567890abcdef";
        let nested = format!("{unit}/out/generated/out/module.rs");
        let stamp =
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let build = || {
            let put = |name: &str, text: &str| {
                let path = target.join(name);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            };
            put(
                "CACHEDIR.TAG",
                "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n",
            );
            put("debug/.cargo-build-lock", "");
            put(
                "debug/build/serde-894b4f864ae5c3a2/out/private.rs",
                "generated",
            );
            for (unit, name) in [
                ("serde_core/894b4f864ae5c3a2", "private.rs"),
                ("libsqlite3-sys/c93ccf11492479d4", "bindgen.rs"),
            ] {
                let base = format!("release/build/{unit}");
                put(&format!("{base}/out/{name}"), "generated");
                put(&format!("{base}/run/stdout"), "");
                put(
                    &format!("{base}/fingerprint/run-build-script-build-script-build"),
                    "3c7726660e727e64",
                );
            }
            // A copy can round both timestamps to the same second.
            let marker = format!("{unit}/fingerprint/run-build-script-build-script-build");
            put(&nested, "generated");
            put(&marker, "3c7726660e727e64");
            for name in [&nested, &marker] {
                fs::File::open(target.join(name))
                    .unwrap()
                    .set_modified(stamp)
                    .unwrap();
            }
        };
        build();
        let pressure = crate::clock::now_ms().saturating_sub(1_800_000);
        assert!(set_aside(&git, primary, cwd, pressure).await.is_none());
        let idle = set_aside(&git, primary, cwd, u64::MAX).await.unwrap();
        let idle_count = idle.free(&scope).await.unwrap().1;
        build();
        // A later edit in the same second must still protect the entire target.
        fs::File::open(target.join(&nested))
            .unwrap()
            .set_modified(stamp + std::time::Duration::from_millis(1))
            .unwrap();
        assert!(merged().await.candidates.is_empty());
        build();
        for name in [
            "notes.rs",
            "release/build/serde_core/894b4f864ae5c3a2/out/notes.rs",
            "debug/build/local/894b4f864ae5c3a2/out/private.rs",
            "release/build/serde_core/894b4f864ae5c3a2/out/.env",
            "release/build/serde_core/894b4f864ae5c3a2/out/data.sqlite",
        ] {
            let path = target.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "mine").unwrap();
            if name.ends_with("/notes.rs") {
                let fp = target.join("release/build/serde_core/894b4f864ae5c3a2/fingerprint/run-build-script-build-script-build");
                fs::File::open(fp)
                    .unwrap()
                    .set_modified(std::time::SystemTime::UNIX_EPOCH)
                    .unwrap();
            }
            assert!(merged().await.candidates.is_empty(), "{name}");
            fs::remove_file(path).unwrap();
            build();
        }
        let judged = merged().await;
        let aside = judged.set_aside(&|| true).unwrap();
        let confirmed = aside
            .settle(&git, &scope)
            .await
            .unwrap()
            .unwrap()
            .confirm(&|| true)
            .unwrap();
        assert_eq!(
            (idle_count, confirmed.free(&scope).await.unwrap().1),
            (1, 1)
        );
        assert!(!target.exists());
        assert!(tree.join("native/momo/Cargo.toml").exists());
    }

    /// A finished checkout whose branch never landed here gives back only what its project makes again.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_finished_checkout_gives_back_its_builds_and_keeps_every_file_of_its_work() {
        use crate::git::{repo_at, run::test_support::git, sh};
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let (main, tree) = (root.join("main"), root.join("worker"));
        let (primary, cwd) = (main.to_str().unwrap(), tree.to_str().unwrap());
        repo_at(&main);
        sh(&main, &["worktree", "add", "-qb", "worker", cwd]);
        let put = |path: &str, text: &str| {
            let path = tree.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        put(
            ".gitignore",
            "node_modules/\n.next*/\ndist/\nnotes/\nlinked\n\n# build env\n.env*\nsecrets/\n",
        );
        put(
            "package.json",
            r#"{"scripts":{"build":"vite build && next build"},"dependencies":{"next":"16"},"devDependencies":{"vite":"8"}}"#,
        );
        put("bun.lock", "{}");
        sh(&tree, &["add", "-A"]);
        sh(&tree, &["commit", "-qm", "not landed"]);
        put(
            "package.json",
            &(fs::read_to_string(tree.join("package.json")).unwrap() + "\n"),
        );
        put("untracked.ts", "mine");
        let builds = [
            ".next/build-manifest.json",
            ".next-e2e/build-manifest.json",
            ".next-dev/dev/build-manifest.json",
            "dist/app.js",
            "node_modules/next/package.json",
        ];
        for path in builds {
            put(
                path,
                if path.ends_with("build-manifest.json") {
                    NEXT
                } else {
                    "{}"
                },
            );
        }
        // As a package manager and Next link: none leads out of the checkout.
        let link = |to: &str, at: &str| {
            let at = tree.join(at);
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(to, at).unwrap();
        };
        put("node_modules/next/cli.js", "{}");
        fs::create_dir_all(tree.join("packages/ui")).unwrap();
        link("../next/cli.js", "node_modules/.bin/next");
        link("../../packages/ui", "node_modules/@work/ui");
        link("../../node_modules/next", ".next/node_modules/next-1a2b");
        // Ignored too, but no tool makes them again.
        let mine = [
            ".env.local",
            "secrets/key.pem",
            "notes/plan.md",
            ".next-notes/todo.md",
        ];
        for path in mine {
            put(path, "mine");
        }
        fs::create_dir(root.join("elsewhere")).unwrap();
        fs::write(root.join("elsewhere/kept"), "mine").unwrap();
        std::os::unix::fs::symlink(root.join("elsewhere"), tree.join("linked")).unwrap();
        let (git, scope) = (git(), Scope::detached());
        let status = sh(&tree, &["status", "--porcelain"]);

        // The same completed checkout before and after the grace period.
        assert!(set_aside(&git, primary, cwd, 0).await.is_none());
        let aside = set_aside(&git, primary, cwd, u64::MAX).await.unwrap();
        let (bytes, count) = aside.free(&scope).await.unwrap();

        assert_eq!(count, builds.len());
        assert!(bytes > 0);
        for path in builds {
            assert!(!tree.join(path).exists(), "{path}");
        }
        for path in mine {
            assert_eq!(fs::read_to_string(tree.join(path)).unwrap(), "mine");
        }
        assert!(root.join("elsewhere/kept").exists());
        assert_eq!(sh(&tree, &["status", "--porcelain"]), status);
        assert_eq!(sh(&tree, &["log", "-1", "--format=%s"]), "not landed");
        let left = fs::read_dir(&root).unwrap().flatten();
        assert_eq!(left.count(), 3, "nothing stays set aside");

        // A package edited after its install is work the lockfile does not make again.
        put("node_modules/next/package.json", "{}");
        put("node_modules/next/patched.js", "fixed by hand");
        fs::create_dir_all(tree.join("node_modules/.bin")).unwrap();
        let hour = std::time::Duration::from_secs(3600);
        let bin = fs::File::open(tree.join("node_modules/.bin")).unwrap();
        bin.set_modified(std::time::SystemTime::now() - hour)
            .unwrap();
        drop(bin);
        let aside = set_aside(&git, primary, cwd, u64::MAX).await.unwrap();
        let freed = aside.free(&scope).await.unwrap();
        assert_eq!(freed, (0, 0));
        assert!(tree.join("node_modules/next/patched.js").exists());
    }

    #[cfg(unix)]
    fn momo_cache_producers(tree: &Path) {
        use std::fs;
        fs::create_dir_all(tree.join("scripts")).unwrap();
        fs::write(tree.join(".gitignore"), "target/\n/.cache/\n").unwrap();
        fs::write(
            tree.join("package.json"),
            r#"{"name":"momo","scripts":{"build":"bun scripts/build-cache.ts","build:native":"bun scripts/build-native.ts"}}"#,
        ).unwrap();
        for script in [
            "scripts/build-cache.ts",
            "scripts/out-snapshot.ts",
            "scripts/build-native.ts",
            "electron.vite.config.ts",
        ] {
            fs::write(tree.join(script), "// producer").unwrap();
        }
        crate::git::sh(tree, &["add", "-A"]);
        crate::git::sh(tree, &["commit", "-qm", "tracked Momo producers"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_open_workers_build_pass_leaves_even_verified_momo_caches() {
        use super::super::aside::at::generated::tests::{snapshot, staged};
        let work = Tagged::new();
        momo_cache_producers(&work.tree);
        let cache = work.tree.join(".cache");
        let out = snapshot(&cache.join("out-snapshots"));
        let bin = staged(&cache.join("momo-bin"));
        let git = crate::git::run::test_support::git();
        let scope = Scope::detached();
        let mut judged = inspect_artifacts(
            &git,
            &work.primary,
            work.tree.to_str().unwrap(),
            u64::MAX,
            &scope,
        )
        .await
        .unwrap()
        .ready()
        .unwrap();
        assert_eq!(judged.candidates.len(), 5);
        judged.only_project_outputs();
        let moved = judged.set_aside(&|| true).unwrap();
        let confirmed = moved
            .settle(&git, &scope)
            .await
            .unwrap()
            .unwrap()
            .confirm(&|| true)
            .unwrap();
        assert!(!confirmed.complete());
        assert_eq!(confirmed.free(&scope).await.unwrap().1, 3);
        assert!(out.exists() && bin.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn momo_cache_reclaims_only_verified_children_of_an_ignored_parent() {
        use super::super::aside::at::generated::tests::{snapshot, staged};
        use std::fs;
        let work = Tagged::new();
        let cache = work.tree.join(".cache");
        let snapshots = cache.join("out-snapshots");
        let binaries = cache.join("momo-bin");
        let out = snapshot(&snapshots);
        let bin = staged(&binaries);
        fs::write(work.tree.join(".gitignore"), "target/\n/.cache/\n").unwrap();
        fs::write(cache.join("notes"), "mine").unwrap();
        work.left().await;
        assert!(out.exists() && bin.exists(), "missing tracked producers");
        momo_cache_producers(&work.tree);
        fs::write(bin.join("mine"), "mine").unwrap();
        work.left().await;
        assert!(
            !snapshots.exists(),
            "the verified sibling should be reclaimed"
        );
        assert!(bin.join("mine").exists());
        fs::remove_file(bin.join("mine")).unwrap();
        work.left().await;
        assert!(!binaries.exists());
        assert_eq!(fs::read_to_string(cache.join("notes")).unwrap(), "mine");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn momo_cache_retirement_rechecks_the_ignored_parent_and_producer_output() {
        use super::super::aside::at::generated::tests::{snapshot, staged};
        use super::super::removal::tests::{repo_with, run};
        use crate::git::branches::{WorktreeRef, retire_worker};
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        let branch = "momo/agent/finished";
        let (primary, tree) = repo_with(&dir.path().canonicalize().unwrap(), "finished", branch);
        momo_cache_producers(&tree);
        run(&primary, &["merge", "--ff-only", branch]);
        let worker = WorktreeRef {
            path: tree.to_str().unwrap().to_owned(),
            branch: branch.to_owned(),
            base_cwd: primary.to_str().unwrap().to_owned(),
        };
        let git = crate::git::run::test_support::git();
        let cache = tree.join(".cache");
        let out = snapshot(&cache.join("out-snapshots"));
        staged(&cache.join("momo-bin"));
        let judged = judge_worker(&git, &worker.base_cwd, &worker.path, u64::MAX)
            .await
            .unwrap()
            .expect("both outputs verified");
        fs::write(cache.join("late"), "mine").unwrap();
        let ignored = super::super::local_files::ignored_entries(&git, &worker.path)
            .await
            .unwrap()
            .unwrap();
        assert!(!judged.matches(ignored));
        drop(judged);
        fs::remove_file(cache.join("late")).unwrap();
        fs::write(out.join(".env"), "mine").unwrap();
        assert!(
            retire_worker(&git, &worker, None, &|| true)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(fs::read_to_string(out.join(".env")).unwrap(), "mine");
        fs::remove_file(out.join(".env")).unwrap();
        assert!(
            retire_worker(&git, &worker, None, &|| true)
                .await
                .unwrap()
                .is_some()
        );
        assert!(!tree.exists());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn momo_cache_reclaim_waits_for_a_reader_outside_the_checkout() {
        let work = Tagged::new();
        let reader = std::fs::File::open(work.tree.join("a/target/debug/app")).unwrap();
        assert_eq!(
            work.left().await,
            ["a", "[b]", "c"],
            "file is open, cwd is elsewhere"
        );
        drop(reader);
        let reader = std::fs::File::open(work.tree.join("c/Cargo.toml")).unwrap();
        assert_eq!(
            work.left().await,
            ["a", "[b]", "c"],
            "a review is reading the project"
        );
        drop(reader);
        assert!(work.left().await.is_empty());
    }

    /// What the first and the second look at the open files get, and how many listings that takes: only a partial one
    /// is read again, three times in all.
    #[cfg(target_os = "macos")]
    const UNSURE: [(&[Files], usize); 6] = [
        (&[Files::Partial], 3),
        (&[Files::Failed], 1),
        (&[Files::Reader], 1),
        (&[Files::Unused, Files::Partial], 4),
        (&[Files::Unused, Files::Failed], 2),
        (&[Files::Unused, Files::Reader], 2),
    ];

    /// #1355: a landed worker stays whole, folder, branch and builds, until a complete listing shows nobody in it.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_landed_worker_goes_only_after_a_whole_list_shows_it_unused() {
        use super::super::removal::tests::{repo_with, run};
        use crate::git::branches::{WorktreeRef, retire_worker};
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        let branch = "momo/agent/listed";
        let (primary, tree) = repo_with(&dir.path().canonicalize().unwrap(), "listed", branch);
        fs::write(tree.join(".gitignore"), "target/\n").unwrap();
        fs::write(tree.join("Cargo.toml"), "[workspace]").unwrap();
        run(&tree, &["add", "-A"]);
        run(&tree, &["commit", "-qm", "work"]);
        run(&primary, &["merge", "--ff-only", branch]);
        let app = tree.join("target/debug/app");
        fs::create_dir_all(app.parent().unwrap()).unwrap();
        fs::write(&app, "output").unwrap();
        let tag = "Signature: 8a477f597d28d172789f06886806bc55\n";
        fs::write(tree.join("target/CACHEDIR.TAG"), tag).unwrap();
        let worker = WorktreeRef {
            path: tree.to_str().unwrap().to_owned(),
            branch: branch.to_owned(),
            base_cwd: primary.to_str().unwrap().to_owned(),
        };
        let git = crate::git::run::test_support::git();
        let retired = async || {
            let removed = retire_worker(&git, &worker, None, &|| true).await;
            removed.unwrap().is_some()
        };
        let has_branch = || !run(&primary, &["branch", "--list", branch]).is_empty();
        for (case, (files, reads)) in UNSURE.into_iter().enumerate() {
            let listed = show(&tree, files);
            assert!(!retired().await, "case {case}");
            assert_eq!(listed.reads(), reads, "case {case}");
            assert_eq!(fs::read_to_string(&app).unwrap(), "output", "case {case}");
            assert!(tree.join(".git").exists() && has_branch(), "case {case}");
        }
        let listed = show(&tree, &[Files::Unused]);
        assert!(retired().await);
        assert_eq!(listed.reads(), 2);
        assert!(!tree.exists() && !has_branch());
    }

    /// #1355: builds already moved out go back to their place unless a second complete listing shows nobody in them.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn moved_builds_go_back_until_a_whole_list_shows_them_unused() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let work = Tagged::new();
        let beside = work.beside();
        let app = work.tree.join("a/target/debug/app");
        let tip = crate::git::sh(&work.tree, &["rev-parse", "worker"]);
        for (case, (files, reads)) in UNSURE.into_iter().enumerate() {
            let listed = show(&work.tree, files);
            let second = files.len() > 1;
            let moved = Arc::new(AtomicBool::new(false));
            if second {
                let (moved, app) = (moved.clone(), app.clone());
                at_stage("moved", &work.tree, move || {
                    moved.store(!app.exists(), Ordering::Relaxed);
                });
            }
            assert_eq!(work.left().await, ["a", "[b]", "c"], "case {case}");
            assert_eq!(moved.load(Ordering::Relaxed), second, "case {case}");
            assert_eq!(listed.reads(), reads, "case {case}");
            assert_eq!(std::fs::read_to_string(&app).unwrap(), "output");
            assert_eq!(work.beside(), beside, "case {case}: nothing left outside");
        }
        let listed = show(&work.tree, &[Files::Unused]);
        assert!(work.left().await.is_empty());
        assert_eq!(listed.reads(), 2);
        assert_eq!(work.beside(), beside);
        assert_eq!(
            crate::git::sh(&work.tree, &["rev-parse", "worker"]),
            tip,
            "the checkout and its branch stay"
        );
    }

    /// The desktop builds through a wrapper. Only the unchanged contents of its stamped bundle can go.
    #[cfg(unix)]
    #[tokio::test]
    async fn momo_output_must_still_match_the_build_stamp() {
        use std::fs;
        let work = Tagged::new();
        let write = |file: &str, data: &str| {
            let path = work.tree.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        };
        write(".gitignore", "target/\nout/\n");
        write(
            "package.json",
            r#"{"name":"momo","scripts":{"build":"bun scripts/build-cache.ts"}}"#,
        );
        write("scripts/build-cache.ts", "// build");
        write("electron.vite.config.ts", "// config");
        crate::git::sh(&work.tree, &["add", "-A"]);
        let out = work.tree.join("out");
        let index = "out/renderer/index.html";
        write(index, "bundle");
        work.left().await;
        assert!(out.exists(), "missing stamp");
        let stamp = || {
            let meta = work.tree.join(index).metadata().unwrap();
            let signature = format!("{}:{}", meta.len(), mtime_ms(&meta));
            let stamp = serde_json::json!({"hash":"a".repeat(64), "out":{(index):signature}});
            write("out/.build-stamp.json", &stamp.to_string());
        };
        stamp();
        write(index, "edited");
        let file = fs::File::open(work.tree.join(index)).unwrap();
        file.set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1))
            .unwrap();
        drop(file);
        work.left().await;
        assert!(out.exists(), "same size, different write time");
        stamp();
        write("out/notes", "mine");
        work.left().await;
        assert!(out.join("notes").exists(), "extra file");
        fs::remove_file(out.join("notes")).unwrap();
        work.left().await;
        assert!(!out.exists(), "matches the build");
    }

    /// Vitest optimization and an Electron reinstall can both follow Bun's last relink of .bin by hours.
    /// Their generated files do not license a different file, even in the very same directory.
    #[cfg(unix)]
    #[tokio::test]
    async fn only_recorded_vite_output_and_electrons_own_path_can_postdate_the_install() {
        use std::fs;
        use std::time::{Duration, SystemTime};
        let work = Tagged::new();
        fs::write(work.tree.join(".gitignore"), "target/\nnode_modules/\n").unwrap();
        fs::write(work.tree.join("package.json"), "{}").unwrap();
        fs::write(work.tree.join("bun.lock"), "{}").unwrap();
        crate::git::sh(&work.tree, &["add", "-A"]);
        let modules = work.tree.join("node_modules");
        let vite = modules.join(format!(".vite/vitest/{}/deps_ssr", "a".repeat(40)));
        let electron = modules.join("electron");
        let binary = if cfg!(target_os = "macos") {
            "Electron.app/Contents/MacOS/Electron"
        } else {
            "electron"
        };
        let hour = Duration::from_secs(3600);
        let installed = SystemTime::now() - hour;
        fs::create_dir_all(modules.join(".bin")).unwrap();
        fs::create_dir_all(electron.join("dist")).unwrap();
        fs::create_dir_all(&vite).unwrap();
        fs::write(
            electron.join("package.json"),
            r#"{"name":"electron","version":"45.8.2"}"#,
        )
        .unwrap();
        fs::write(electron.join("dist/version"), "45.8.2").unwrap();
        for file in [".bin", "electron/package.json", "electron/dist/version"] {
            fs::File::open(modules.join(file))
                .unwrap()
                .set_modified(installed)
                .unwrap();
        }
        let bundle = vite.join("lib.js");
        fs::write(&bundle, "compiled").unwrap();
        fs::write(vite.join("lib.js.map"), "{}").unwrap();
        fs::write(vite.join("package.json"), r#"{"type":"module"}"#).unwrap();
        let record = serde_json::json!({
            "hash":"01234567", "configHash":"abcde123", "lockfileHash":"12345678", "browserHash":"b23d5678",
            "optimized":{"lib":{"file":"lib.js"}}, "chunks":{}
        });
        let metadata = vite.join("_metadata.json");
        fs::write(&metadata, record.to_string()).unwrap();
        let path = electron.join("path.txt");
        fs::write(&path, "mine").unwrap();
        work.left().await;
        assert!(path.exists());
        fs::write(&path, binary).unwrap();
        let mut incomplete = record.clone();
        incomplete["chunks"]["missing"] = serde_json::json!({"file":"missing.js"});
        fs::write(&metadata, incomplete.to_string()).unwrap();
        work.left().await;
        assert!(bundle.exists(), "incomplete optimizer output");
        fs::write(&metadata, record.to_string()).unwrap();
        for extra in [electron.join("patched.js"), vite.join("notes.js")] {
            fs::write(&extra, "mine").unwrap();
            work.left().await;
            assert_eq!(fs::read_to_string(&extra).unwrap(), "mine");
            fs::remove_file(extra).unwrap();
        }
        let file = fs::File::open(&bundle).unwrap();
        let original = file.metadata().unwrap().modified().unwrap();
        file.set_modified(original + hour).unwrap();
        drop(file);
        work.left().await;
        assert!(bundle.exists(), "changed after optimization");
        fs::File::open(&bundle)
            .unwrap()
            .set_modified(original)
            .unwrap();
        work.left().await;
        assert!(
            !modules.exists(),
            "only generated output postdates the install"
        );
    }

    /// A folder an earlier pass had decided to delete for `checkout`, beside it.
    #[cfg(unix)]
    fn doomed(root: &Path, checkout: &str) -> std::path::PathBuf {
        let made = root.join("doomed");
        std::fs::create_dir(&made).unwrap();
        std::fs::write(made.join("app"), "output").unwrap();
        let id = at::id((root, "doomed")).unwrap().text();
        let named = root.join(format!(".momo-freed-{id}-{checkout}"));
        std::fs::rename(made, &named).unwrap();
        named
    }

    #[cfg(unix)]
    fn is_aside(entry: &std::fs::DirEntry) -> bool {
        let name = entry.file_name();
        name.to_str().unwrap().starts_with(".momo-aside-")
    }

    #[cfg(unix)]
    const NEXT: &str =
        r#"{"pages":{},"devFiles":[],"polyfillFiles":[],"lowPriorityFiles":[],"rootMainFiles":[]}"#;

    /// A linked checkout whose three packages each hold a tagged `target/`.
    #[cfg(unix)]
    struct Tagged {
        _dir: tempfile::TempDir,
        root: std::path::PathBuf,
        primary: String,
        tree: std::path::PathBuf,
    }

    #[cfg(unix)]
    impl Tagged {
        fn new() -> Tagged {
            use crate::git::{repo_at, sh};
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let (main, tree) = (root.join("main"), root.join("worker"));
            repo_at(&main);
            sh(
                &main,
                &["worktree", "add", "-qb", "worker", tree.to_str().unwrap()],
            );
            std::fs::write(tree.join(".gitignore"), "target/\n").unwrap();
            let tagged = Tagged {
                _dir: dir,
                root,
                primary: main.to_str().unwrap().to_owned(),
                tree,
            };
            for package in ["a", "[b]", "c"] {
                tagged.build(&tagged.tree.join(package));
                std::fs::write(tagged.tree.join(package).join("Cargo.toml"), "[package]").unwrap();
            }
            sh(&tagged.tree, &["add", "-A"]);
            sh(&tagged.tree, &["commit", "-qm", "work"]);
            tagged
        }

        fn build(&self, package: &Path) {
            let target = package.join("target");
            std::fs::create_dir_all(target.join("debug")).unwrap();
            std::fs::write(target.join("debug/app"), "output").unwrap();
            let tag = "Signature: 8a477f597d28d172789f06886806bc55\n";
            std::fs::write(target.join("CACHEDIR.TAG"), tag).unwrap();
        }

        async fn set_aside(&self) -> Option<Confirmed> {
            let git = crate::git::run::test_support::git();
            set_aside(&git, &self.primary, self.tree.to_str().unwrap(), u64::MAX).await
        }

        /// The packages whose output is still there after a whole pass.
        async fn left(&self) -> Vec<&'static str> {
            if let Some(aside) = self.set_aside().await {
                aside.free(&Scope::detached()).await.unwrap();
            }
            let packages = ["a", "[b]", "c"].into_iter();
            packages
                .filter(|package| self.tree.join(package).join("target/debug/app").exists())
                .collect()
        }

        fn beside(&self) -> usize {
            std::fs::read_dir(&self.root).unwrap().count()
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_cache_without_build_evidence_is_counted_but_never_deleted() {
        let work = Tagged::new();
        std::fs::remove_file(work.tree.join("a/target/CACHEDIR.TAG")).unwrap();
        std::fs::write(work.tree.join("c/target/.env"), "private").unwrap();
        let report = work
            .set_aside()
            .await
            .unwrap()
            .free_report(&Scope::detached())
            .await
            .unwrap();
        assert_eq!(report.count, 1, "{report:?}");
        assert!(work.tree.join("c/target/.env").exists());
        assert!(work.tree.join("a/target/debug/app").exists());
        assert_eq!(report.kept.values().sum::<usize>(), 2, "{report:?}");
    }

    #[cfg(unix)]
    #[test]
    fn pressure_preserves_incremental_compilation_modified_within_two_hours() {
        use std::fs;
        use std::time::{Duration, SystemTime};
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path().canonicalize().unwrap();
        let target = tree.join("target");
        let incremental = target.join("debug/incremental");
        fs::create_dir_all(&incremental).unwrap();
        fs::write(incremental.join("query-cache.bin"), "compiled").unwrap();
        let set_age = |minutes| {
            for path in [
                incremental.join("query-cache.bin"),
                incremental.clone(),
                target.join("debug"),
                target.clone(),
            ] {
                fs::File::open(path)
                    .unwrap()
                    .set_modified(SystemTime::now() - Duration::from_secs(minutes * 60))
                    .unwrap();
            }
        };
        let place = Place {
            entry: "target",
            worktree: &tree,
            moved: &[],
            merged: false,
            proof: super::super::aside::Proof::Basic,
            cutoff: crate::clock::now_ms().saturating_sub(super::super::care::PRESSURE_IDLE_MS),
        };
        let held = || {
            at::keeps(
                (&tree, "target"),
                Some(&place),
                None,
                None,
                &Scope::detached(),
            )
            .unwrap()
        };
        set_age(65u64);
        assert!(held().is_some());
        set_age(125u64);
        assert!(held().is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn oversized_unrelated_ignored_data_does_not_pin_verified_builds() {
        use std::fs;
        let work = Tagged::new();
        let dir = work.tree.join("private");
        fs::create_dir(&dir).unwrap();
        fs::write(
            work.tree.join(".gitignore"),
            "target/\nprivate/\nnode_modules/\n",
        )
        .unwrap();
        fs::write(
            work.tree.join("package.json"),
            r#"{"dependencies":{"next":"16"}}"#,
        )
        .unwrap();
        fs::write(work.tree.join("bun.lock"), "{}").unwrap();
        crate::git::sh(&work.tree, &["add", "package.json", "bun.lock"]);
        fs::create_dir_all(work.tree.join("node_modules/next")).unwrap();
        fs::write(work.tree.join("node_modules/next/package.json"), "{}").unwrap();
        fs::create_dir(work.tree.join("node_modules/.bin")).unwrap();
        for index in 0..=ACTIVITY_WALK_LIMIT {
            fs::File::create(dir.join(index.to_string())).unwrap();
        }
        assert_eq!(work.left().await, Vec::<&str>::new());
        assert!(!work.tree.join("node_modules").exists());
        assert!(work.tree.join("a/Cargo.toml").is_file());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), ACTIVITY_WALK_LIMIT + 1);
    }

    /// Overwriting a build product leaves its parent directories' timestamps unchanged. Even an open file
    /// written after the rename, or an output that was going to stay anyway, protects the other packages.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_recent_write_anywhere_keeps_the_whole_incremental_build() {
        use std::fs::File;
        use std::time::{Duration, SystemTime};
        let git = crate::git::run::test_support::git();
        let cutoff = crate::clock::now_ms() + 3_600_000;
        let fresh = SystemTime::now() + Duration::from_secs(7200);
        for file in ["a/Cargo.toml", "[b]/target/debug/app", "c/target"] {
            let work = Tagged::new();
            std::fs::write(work.tree.join("[b]/target/.env"), "mine").unwrap();
            let cwd = work.tree.to_str().unwrap();
            File::open(work.tree.join(file))
                .unwrap()
                .set_modified(fresh)
                .unwrap();
            assert!(
                set_aside(&git, &work.primary, cwd, cutoff).await.is_none(),
                "{file}"
            );
            assert_eq!(work.beside(), 2);
            assert!(work.tree.join("a/target/debug/app").exists());
        }
        for file in ["a/Cargo.toml", "c/target/debug/app"] {
            let work = Tagged::new();
            let file = File::open(work.tree.join(file)).unwrap();
            at_stage("moved", &work.tree, move || {
                file.set_modified(fresh).unwrap()
            });
            let cwd = work.tree.to_str().unwrap();
            assert!(set_aside(&git, &work.primary, cwd, cutoff).await.is_none());
            assert_eq!(work.beside(), 2);
            for package in ["a", "[b]", "c"] {
                assert!(work.tree.join(package).join("target/debug/app").exists());
            }
        }
    }

    /// One file of a person's anywhere in an output folder keeps that folder whole, and only that one.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_output_folder_with_a_persons_data_in_it_stays_whole() {
        use std::fs;
        use std::os::unix::fs::symlink;
        for name in [
            ".env",
            ".env.local",
            "prod.env",
            "app.sqlite",
            "app.sqlite3-wal",
            "notes.DB",
            "notes.db-journal",
            "server.key",
            ".key",
            ".PEM",
            ".git",
        ] {
            let work = Tagged::new();
            fs::write(work.tree.join("[b]/target/debug").join(name), "mine").unwrap();
            assert_eq!(work.left().await, ["[b]"], "{name}");
            assert_eq!(work.beside(), 2, "{name}");
        }

        let work = Tagged::new();
        fs::write(work.root.join("data"), "mine").unwrap();
        symlink("../../../../data", work.tree.join("a/target/debug/data")).unwrap();
        symlink("/etc", work.tree.join("[b]/target/etc")).unwrap();
        symlink("debug/app", work.tree.join("c/target/app")).unwrap();
        assert_eq!(work.left().await, ["a", "[b]"]);

        // Each link's own words stay in the checkout: a name on the way leads out, the end is missing, or it turns in
        // a circle.
        let work = Tagged::new();
        let shared = work.root.join("theirs");
        fs::create_dir(&shared).unwrap();
        fs::write(shared.join("file"), "mine").unwrap();
        symlink(&shared, work.tree.join("shared")).unwrap();
        symlink("../../shared/file", work.tree.join("a/target/link")).unwrap();
        symlink("../../gone/file", work.tree.join("[b]/target/link")).unwrap();
        symlink("round", work.tree.join("c/target/round")).unwrap();
        assert_eq!(work.left().await, ["a", "[b]", "c"]);
        assert_eq!(fs::read(shared.join("file")).unwrap(), b"mine");

        // A file on the way holds nothing, not even its own folder.
        for to in [
            "debug/app/../app",
            "debug/app/.",
            "debug/app/",
            "debug/app/./",
        ] {
            let work = Tagged::new();
            symlink(to, work.tree.join("[b]/target/link")).unwrap();
            symlink("debug/./../debug//app", work.tree.join("c/target/link")).unwrap();
            symlink("debug/", work.tree.join("a/target/link")).unwrap();
            assert_eq!(work.left().await, ["[b]"], "{to}");
        }

        // Links from one output to another, through a link that stays, go with both.
        let work = Tagged::new();
        symlink("a", work.tree.join("same")).unwrap();
        let app = work.tree.join("same/target/debug/app");
        symlink(
            "../../same/target/debug/app",
            work.tree.join("c/target/one"),
        )
        .unwrap();
        symlink(&app, work.tree.join("[b]/target/two")).unwrap();
        assert!(work.left().await.is_empty());
        assert_eq!(work.beside(), 2);
    }

    /// What cannot be read cannot be judged, whatever its name.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_output_folder_with_a_file_nobody_can_read_stays_whole() {
        use std::os::unix::fs::PermissionsExt;
        let work = Tagged::new();
        let file = work.tree.join("[b]/target/debug/saved");
        std::fs::write(&file, "mine").unwrap();
        let mode = |mode| std::fs::set_permissions(&file, PermissionsExt::from_mode(mode));
        mode(0o000).unwrap();
        if std::fs::read(&file).is_ok() {
            // Root reads everything.
            return;
        }
        assert_eq!(work.left().await, ["[b]"]);
        mode(0o400).unwrap();
        assert!(work.left().await.is_empty());
    }

    /// A package may ship a key of its own (its tests). Any other key in `node_modules` is a person's.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_key_in_node_modules_goes_only_as_part_of_an_untouched_package() {
        use std::fs;
        use std::time::{Duration, SystemTime};
        let hour = Duration::from_secs(3600);
        for (key, goes) in [
            ("tls/test/server.key", true),
            ("@scope/tls/test/server.PEM", true),
            (".pnpm/tls@1/node_modules/tls/server.pem", true),
            ("private.key", false),
            (".key", false),
            (".cache/server.pem", false),
            (".pnpm/private.key", false),
            ("@scope/private.key", false),
            ("tls/.cache/server.pem", false),
            ("tls/node_modules/private.key", false),
        ] {
            for late in [false, true] {
                let work = Tagged::new();
                let modules = work.tree.join("node_modules");
                let put = |path: &str| {
                    let path = modules.join(path);
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    fs::write(&path, "{}").unwrap();
                    path
                };
                put("tls/package.json");
                put("@scope/tls/package.json");
                put(".pnpm/tls@1/node_modules/tls/package.json");
                let key_file = put(key);
                let marker = put(".package-lock.json");
                let set = |path: &Path, at: SystemTime| {
                    fs::File::open(path).unwrap().set_modified(at).unwrap();
                };
                // Put there after the install with its old time of writing (`cp -p`).
                if late {
                    let now = SystemTime::now();
                    set(&marker, now - hour);
                    set(&key_file, now - hour * 2);
                }
                fs::write(work.tree.join(".gitignore"), "target/\nnode_modules/\n").unwrap();
                fs::write(work.tree.join("package.json"), "{}").unwrap();
                fs::write(work.tree.join("bun.lock"), "{}").unwrap();
                crate::git::sh(&work.tree, &["add", "-A"]);
                work.left().await;
                assert_eq!(!modules.exists(), goes && !late, "{key}, late {late}");
                assert_eq!(key_file.exists(), !goes || late, "{key}, late {late}");
            }
        }
    }

    /// A key written later in the very second the install ended is not the install's.
    #[cfg(unix)]
    #[test]
    fn a_key_is_no_part_of_an_install_that_ended_a_moment_before_it() {
        use std::time::Duration;
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let key = root.join("node_modules/tls/.key");
        std::fs::create_dir_all(key.parent().unwrap()).unwrap();
        std::fs::write(&key, "mine").unwrap();
        let written = key.metadata().unwrap().modified().unwrap();
        let keeps = |installed| {
            let at = (root.as_path(), "node_modules");
            at::keeps(at, None, Some(installed), None, &Scope::detached())
                .unwrap()
                .is_some()
        };
        assert!(!keeps(written + Duration::from_secs(1)));
        assert!(keeps(written - Duration::from_nanos(1000)));
    }

    /// Only the folder a deletion was decided for is one an earlier pass left.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_later_pass_deletes_no_folder_whose_deletion_was_not_decided() {
        use std::fs;
        // A folder that came into the judged one's place, whose way back is taken by then.
        let work = Tagged::new();
        let tree = work.tree.clone();
        at_stage("moving", &work.tree, move || {
            for package in ["a", "[b]", "c"] {
                let target = tree.join(package).join("target");
                fs::rename(&target, tree.join(package).join("was")).unwrap();
                fs::create_dir(&target).unwrap();
                fs::write(target.join("notes.md"), "mine").unwrap();
            }
        });
        let tree = work.tree.clone();
        at_stage("returning", &work.tree, move || {
            for package in ["a", "[b]", "c"] {
                let _ = fs::create_dir(tree.join(package).join("target"));
            }
        });
        let notes = || {
            let beside = fs::read_dir(&work.root).unwrap().flatten();
            let aside: Vec<_> = beside.filter(is_aside).collect();
            assert_eq!(aside.len(), 1);
            fs::read_to_string(aside[0].path().join("notes.md")).unwrap()
        };
        work.left().await;
        assert_eq!(notes(), "mine");
        work.left().await;
        assert_eq!(notes(), "mine");

        let work = Tagged::new();
        let ours = doomed(&work.root, "worker");
        // The name of one folder on another, an older Momo's name, and a link under such a name.
        let copy = doomed(&work.root, "worker-2");
        let id = copy.file_name().unwrap().to_str().unwrap().to_owned();
        let other = work.root.join(id.replace("-worker-2", "-gone"));
        fs::create_dir(&other).unwrap();
        fs::remove_dir_all(&copy).unwrap();
        let old = work
            .root
            .join(format!(".momo-cargo-{}-worker", "0".repeat(32)));
        fs::create_dir(&old).unwrap();
        let theirs = work.root.join("theirs");
        work.build(&theirs);
        let link = doomed(&work.root, "worker");
        fs::remove_dir_all(&link).unwrap();
        std::os::unix::fs::symlink(&theirs, &link).unwrap();
        // Ones with a person's file in them by now, a key in a package too.
        let held = doomed(&work.root, "gone");
        fs::write(held.join("app.db"), "mine").unwrap();
        let keyed = doomed(&work.root, "gone");
        fs::create_dir(keyed.join("tls")).unwrap();
        fs::write(keyed.join("tls/server.key"), "mine").unwrap();
        assert!(work.left().await.is_empty());
        assert!(keyed.join("tls/server.key").exists());
        assert!(!ours.exists());
        assert!(other.exists() && old.exists() && link.is_symlink() && held.exists());
        assert!(theirs.join("target/debug/app").exists());
    }

    /// The caller's word right before the deletion: at a no everything is back.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_no_at_the_last_word_puts_every_folder_back() {
        use crate::git::run::test_support::git;
        let work = Tagged::new();
        let (git, scope, cwd) = (git(), Scope::detached(), work.tree.to_str().unwrap());
        let judged = judge_artifacts(&git, &work.primary, cwd, u64::MAX, &scope).await;
        let aside = judged.unwrap().unwrap().set_aside(&|| true).unwrap();
        let aside = aside.settle(&git, &scope).await.unwrap().unwrap();
        assert_eq!(work.beside(), 5);
        assert!(aside.confirm(&|| false).is_none());
        assert_eq!(work.beside(), 2);
        // Called off before it: the pass is dropped.
        let judged = judge_artifacts(&git, &work.primary, cwd, u64::MAX, &scope).await;
        let aside = judged.unwrap().unwrap().set_aside(&|| true).unwrap();
        assert_eq!(work.beside(), 5);
        drop(aside.settle(&git, &scope).await.unwrap().unwrap());
        assert_eq!(work.beside(), 2);
        for package in ["a", "[b]", "c"] {
            assert!(work.tree.join(package).join("target/debug/app").exists());
        }
    }

    /// `git add -f` in an ignored folder: git still calls the folder ignored.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_output_folder_git_tracks_a_file_of_or_does_not_ignore_stays() {
        use crate::git::{run::test_support::git, sh};
        let work = Tagged::new();
        sh(&work.tree, &["add", "-f", "a/target/debug/app"]);
        let cwd = work.tree.to_str().unwrap();
        let entries = ["a/target", "[b]/target", "c"];
        let ignored = ignored_only(&git(), cwd, &entries).await.unwrap();
        let mut ignored: Vec<_> = ignored.into_iter().collect();
        ignored.sort();
        assert_eq!(ignored, ["[b]/target"]);
        assert_eq!(work.left().await, ["a"]);

        // The same index change by a process outside the checkout, after the initial Git checks.
        let work = Tagged::new();
        let tree = work.tree.clone();
        at_stage("judged", &work.tree, move || {
            sh(&tree, &["add", "-f", "a/target/debug/app"]);
        });
        assert_eq!(work.left().await, ["a", "[b]", "c"]);
        assert_eq!(work.beside(), 2);

        // No longer ignored by the time it would go.
        let work = Tagged::new();
        std::fs::write(work.tree.join(".gitignore"), "target/\n!/c/target/\n").unwrap();
        assert_eq!(work.left().await, ["c"]);
    }

    /// The folder, or one on the way to it, becomes a link out of the checkout after it was judged.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_link_put_in_a_judged_folders_place_moves_nothing_outside_the_checkout() {
        use std::fs;
        use std::os::unix::fs::symlink;
        for stage in ["judged", "moving"] {
            let work = Tagged::new();
            let theirs = work.root.join("theirs");
            work.build(&theirs);
            let (tree, outside) = (work.tree.clone(), theirs.clone());
            at_stage(stage, &work.tree, move || {
                // Where the pass goes first, at either stage.
                fs::rename(tree.join("[b]"), tree.join("was-b")).unwrap();
                symlink(&outside, tree.join("[b]")).unwrap();
                fs::rename(tree.join("a/target"), tree.join("a/was")).unwrap();
                symlink(outside.join("target"), tree.join("a/target")).unwrap();
            });
            let aside = work.set_aside().await.unwrap();
            aside.free(&Scope::detached()).await.unwrap();
            assert_eq!(
                fs::read(theirs.join("target/debug/app")).unwrap(),
                b"output"
            );
            assert!(work.tree.join("a/target").is_symlink(), "{stage}");
            assert!(work.tree.join("a/was/debug/app").exists(), "{stage}");
            assert!(work.tree.join("was-b/target/debug/app").exists(), "{stage}");
            assert_eq!(work.beside(), 3, "{stage}");
            assert!(!work.tree.join("c/target").exists(), "{stage}");
        }
    }

    /// Another folder in the judged one's place is not the one that was judged.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_folder_put_in_a_judged_ones_place_goes_back() {
        for stage in ["judged", "moving"] {
            let work = Tagged::new();
            let tree = work.tree.clone();
            at_stage(stage, &work.tree, move || {
                for package in ["a", "[b]", "c"] {
                    let target = tree.join(package).join("target");
                    std::fs::rename(&target, tree.join(package).join("was")).unwrap();
                    std::fs::create_dir_all(target.join("debug")).unwrap();
                    std::fs::write(target.join("debug/app"), "mine").unwrap();
                }
            });
            assert_eq!(work.left().await, ["a", "[b]", "c"], "{stage}");
            assert_eq!(work.beside(), 2, "{stage}");
        }
    }

    /// The caller's last word is asked before each move and after the last. A no puts back what had gone.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_checkout_taken_up_again_during_the_move_gets_everything_back() {
        use crate::git::run::test_support::git;
        for asked in 0..4 {
            let work = Tagged::new();
            let (git, scope, cwd) = (git(), Scope::detached(), work.tree.to_str().unwrap());
            let judged = judge_artifacts(&git, &work.primary, cwd, u64::MAX, &scope).await;
            let left = std::cell::Cell::new(asked);
            let go = || left.replace(left.get() - 1) > 0;
            assert!(judged.unwrap().unwrap().set_aside(&go).is_none(), "{asked}");
            for package in ["a", "[b]", "c"] {
                assert!(work.tree.join(package).join("target/debug/app").exists());
            }
            assert_eq!(work.beside(), 2);
        }
    }

    /// A file that comes with the move, or right after it, is found where nobody else reaches it, and goes back. When a
    /// new build has the name by then, it stays beside the checkout, and no later pass deletes it.
    #[cfg(unix)]
    #[tokio::test]
    async fn data_that_came_with_the_move_is_never_deleted() {
        for rebuilt in [false, true] {
            let work = Tagged::new();
            let (root, tree) = (work.root.clone(), work.tree.clone());
            at_stage("moved", &work.tree, move || {
                for entry in std::fs::read_dir(&root).unwrap().flatten() {
                    if is_aside(&entry) {
                        std::fs::write(entry.path().join("app.db"), "mine").unwrap();
                    }
                }
                if rebuilt {
                    std::fs::create_dir(tree.join("a/target")).unwrap();
                }
            });
            let left = work.left().await;
            let kept = if rebuilt {
                vec!["[b]", "c"]
            } else {
                vec!["a", "[b]", "c"]
            };
            assert_eq!(left, kept);
            assert_eq!(work.left().await, kept);
            assert_eq!(work.beside(), 2 + usize::from(rebuilt));
        }
    }

    const FOLDERS_ENV: &str = "MOMO_TEST_PROCESS_FOLDERS";

    /// A process working in a folder named in Korean, with spaces or with emoji is found whatever the locale: an app
    /// started from Finder has none, and `lsof` then writes such a name as `\xNN` escapes, which match no workspace,
    /// so "a process is inside" would not hold. Run in a child of this test binary whose environment has no `LANG`
    /// or `LC_*`.
    #[cfg(unix)]
    #[test]
    fn finds_a_process_in_a_folder_with_a_non_ascii_name_without_a_locale() {
        let root =
            std::env::temp_dir().join(format!("momo-process-folders-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut held = Vec::new();
        let mut folders = Vec::new();
        for name in ["작업 공간", "with space", "emoji 🚀 here"] {
            let folder = root.join(name);
            std::fs::create_dir_all(&folder).unwrap();
            let folder = folder.canonicalize().unwrap();
            held.push(
                std::process::Command::new("sleep")
                    .arg("60")
                    .current_dir(&folder)
                    .spawn()
                    .unwrap(),
            );
            folders.push(folder.to_string_lossy().into_owned());
        }
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command.args([
            "disk::facts::tests::lists_the_folders_named_in_its_environment",
            "--exact",
            "--ignored",
            "--nocapture",
        ]);
        for (name, _) in std::env::vars_os() {
            if name == "LANG" || name.to_string_lossy().starts_with("LC_") {
                command.env_remove(name);
            }
        }
        command.env(FOLDERS_ENV, folders.join("\n"));
        let output = command.output().unwrap();
        for mut child in held {
            let _ = child.kill();
            let _ = child.wait();
        }
        std::fs::remove_dir_all(&root).ok();
        let printed = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.status.success() && printed.contains("1 passed"),
            "{printed}"
        );
    }

    #[tokio::test]
    #[ignore = "run by finds_a_process_in_a_folder_with_a_non_ascii_name_without_a_locale, without a locale"]
    async fn lists_the_folders_named_in_its_environment() {
        let wanted = std::env::var(FOLDERS_ENV).unwrap();
        let listed = process_folders(&Scope::detached())
            .await
            .unwrap()
            .expect("this system tells which folders processes work in");
        for folder in wanted.split('\n') {
            assert!(
                listed.iter().any(|path| path == folder),
                "{folder} is not among {} folders, e.g. {:?}",
                listed.len(),
                listed
                    .iter()
                    .filter(|path| path.contains("momo-process-folders"))
                    .collect::<Vec<_>>()
            );
        }
    }

    #[derive(serde::Deserialize)]
    struct Captured {
        status: String,
        ignored: Vec<String>,
        untracked: Vec<String>,
        changed: Vec<String>,
        #[serde(rename = "checkIgnore")]
        check_ignore: String,
        #[serde(rename = "ignoredBy")]
        ignored_by: Vec<(String, IgnoredBy)>,
    }

    #[derive(serde::Deserialize)]
    struct IgnoredBy {
        source: String,
        line: u64,
    }

    /// git's raw answers on three worktrees with what the TypeScript made of them (`status-captured.json`).
    #[test]
    fn parses_git_s_answers_as_the_typescript_did() {
        let captured: std::collections::BTreeMap<String, Captured> =
            serde_json::from_str(include_str!("status-captured.json")).unwrap();
        assert_eq!(captured.len(), 3);
        for (name, case) in captured {
            let raw = decode_base64(&case.status);
            let (ignored, untracked, changed) = parse_status(&String::from_utf8_lossy(&raw));
            assert_eq!(
                (ignored, untracked, changed),
                (case.ignored, case.untracked, case.changed),
                "{name}"
            );
            let parsed: Vec<(String, (String, u64))> = case
                .check_ignore
                .split('\n')
                .filter_map(regenerable::check_ignore_record)
                .map(|(source, line, path)| {
                    (
                        path.trim_end_matches('/').to_owned(),
                        (source.to_owned(), line),
                    )
                })
                .collect();
            let expected: Vec<(String, (String, u64))> = case
                .ignored_by
                .into_iter()
                .map(|(path, by)| (path, (by.source, by.line)))
                .collect();
            assert_eq!(parsed, expected, "{name}");
        }
    }

    fn decode_base64(text: &str) -> Vec<u8> {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = Vec::new();
        let mut bits = 0u32;
        let mut count = 0;
        for byte in text.bytes().filter(|byte| *byte != b'=') {
            let value = ALPHABET.iter().position(|c| *c == byte).unwrap() as u32;
            bits = (bits << 6) | value;
            count += 6;
            if count >= 8 {
                count -= 8;
                out.push((bits >> count) as u8);
            }
        }
        out
    }

    #[test]
    fn splits_status_fields_as_the_typescript_did() {
        let (ignored, untracked, changed) =
            parse_status("R  new\0old\0C  copy\0src\0?? a b\0!! dir/\0M  x\0 M\0\0");
        assert_eq!(ignored, ["dir/"]);
        assert_eq!(untracked, ["a b"]);
        assert_eq!(changed, ["new", "copy", "x"]);
    }

    #[test]
    fn windows_gives_back_only_the_cargo_builds_of_a_merged_worker() {
        let found = || {
            [
                ("native/target", "cargo-build"),
                ("node_modules", "lockfile-dependencies"),
            ]
            .map(|(path, reason)| (path.to_owned(), reason.to_owned()))
            .to_vec()
        };
        let mut entries = found();
        assert!(windows_builds(true, &mut entries));
        assert_eq!(entries, found()[..1]);
        // A whole checkout, an idle or unmerged one and an orphan with any output in it stay as they are.
        let mut entries = found();
        assert!(!windows_builds(false, &mut entries));
        assert_eq!(entries, found());
        assert!(windows_builds(false, &mut Vec::new()));
    }

    #[test]
    fn reads_a_linked_worktree_s_git_dir_line() {
        assert_eq!(gitdir_line("gitdir: /a/b\n"), Some("/a/b"));
        assert_eq!(gitdir_line("x\r\ngitdir:  ../c  \n"), Some("../c"));
        assert_eq!(gitdir_line("gitdir: \n"), None);
        assert_eq!(gitdir_line("gitdir:x"), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_session_on_another_drive_or_share_uses_its_whole_path() {
        let temp = Path::new(r"C:\Temp");
        let home = Path::new(r"\\server\users\Lee");
        for (cwd, expected) in [
            (r"D:\Temp\Repo", "--D--Temp-Repo--"),
            (r"\\server\other\Lee\Repo", "---server-other-Lee-Repo--"),
            (r"\\SERVER\Users\lee\Repo", "-Repo"),
        ] {
            assert_eq!(session_name(cwd, temp, home), expected);
        }
    }

    #[test]
    fn stops_an_activity_walk_past_its_budget() {
        let dir = std::env::temp_dir().join(format!("momo-core-activity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        for name in ["a/one", "a/b/two", "three"] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        let mut left = 5;
        assert!(newest_under(&dir, &mut left).1, "five names fit");
        let mut left = 4;
        assert!(!newest_under(&dir, &mut left).1);
        let mut left = 10;
        assert_eq!(newest_under(&dir.join("missing"), &mut left), (0.0, true));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
