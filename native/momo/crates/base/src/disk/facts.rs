//! What disk care reads of one worktree before it touches it (was `src/main/disk/worktree-facts.ts`): its files split
//! by what git and the project say about them, when anyone last changed anything in it, whether a git operation is
//! half done, its HEAD, and the working folders of this user's running processes. Read-only.

use std::collections::HashSet;
use std::path::Path;

use serde::Serialize;

use super::regenerable::{self, Disk, Evidence, Regenerable};
use super::tree::under;
use crate::fs::disk::{self, mtime_ms};
use crate::fs::order::js_trim;
use crate::git::read::{blocking, resolve};
use crate::git::run::Git;
use crate::server::{Fault, Scope};

/// git's output kept for a worktree's status and file lists.
const LIST_MAX_BYTES: usize = 64 * 1024 * 1024;
/// Entries an activity walk reads before it gives up and calls the worktree active (fail closed).
const ACTIVITY_WALK_LIMIT: usize = 20_000;
/// Markers git leaves while a rebase, merge, cherry-pick, revert or bisect waits to be finished.
const IN_PROGRESS: [&str; 6] = [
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
        let evidence = Evidence {
            tracked: tracked_set,
            ignored_by,
            source: Disk { root },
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
        IN_PROGRESS
            .into_iter()
            .find(|marker| std::fs::metadata(Path::new(&dir).join(marker)).is_ok())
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

impl Activity {
    fn stamps(&self) -> impl Iterator<Item = &String> {
        self.tracked.iter().chain(&self.untracked_files)
    }
}

/// When anything in the worktree last changed (epoch ms): its HEAD commit, its git dir's HEAD, index and reflog, the
/// folder, every tracked and untracked file, every ignored entry no tool makes again and the newest session file stock
/// omp wrote for it. None (`Infinity`) when the ignored entries hold more than `ACTIVITY_WALK_LIMIT` entries.
pub async fn last_activity(
    git: &Git,
    worktree: &str,
    activity: Activity,
    scope: &Scope,
) -> Result<Option<f64>, Fault> {
    let paths = activity.stamps().chain(&activity.ignored);
    super::tree::relative_entries(paths.map(String::as_str))?;
    let (committed, dir) = tokio::join!(
        git.text(worktree, &["log", "-1", "--format=%ct", "HEAD"]),
        git_dir(git, worktree)
    );
    let dir = dir?;
    let committed = committed.map_or(0.0, |text| js_number(js_trim(&text)));
    let worktree = worktree.to_owned();
    let scope = scope.clone();
    blocking(move || {
        let mut newest = committed * 1000.0;
        let mut stamp = |path: &Path| {
            if let Ok(meta) = std::fs::symlink_metadata(path) {
                newest = newest.max(mtime_ms(&meta));
            }
        };
        stamp(Path::new(&worktree));
        for name in ["HEAD", "index", "logs/HEAD"] {
            stamp(&under(&dir, name));
        }
        for (index, relative) in activity.stamps().enumerate() {
            if index % 256 == 0 {
                super::tree::live(&scope)?;
            }
            stamp(&under(&worktree, relative));
        }
        let mut left = ACTIVITY_WALK_LIMIT;
        for entry in &activity.ignored {
            super::tree::live(&scope)?;
            let path = format!(
                "{}{}{entry}",
                worktree.trim_end_matches(std::path::MAIN_SEPARATOR),
                std::path::MAIN_SEPARATOR
            );
            match newest_under(Path::new(&path), &mut left) {
                Some(time) => newest = newest.max(time),
                None => return Ok(None),
            }
        }
        let name = session_name(&worktree, &activity.temp, &activity.home);
        let sessions = activity.sessions_root.join(name);
        if let Ok(entries) = std::fs::read_dir(sessions) {
            for entry in entries.flatten() {
                if let Ok(meta) = std::fs::metadata(entry.path()) {
                    newest = newest.max(mtime_ms(&meta));
                }
            }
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

/// The newest mtime under `target` (itself included), not following links; none once more than `left` names were
/// read in all. Every name counts, whatever it is.
fn newest_under(target: &Path, left: &mut usize) -> Option<f64> {
    let mut newest = 0.0f64;
    let mut pending = vec![target.to_owned()];
    while let Some(path) = pending.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        newest = newest.max(mtime_ms(&meta));
        if !meta.is_dir() {
            continue;
        }
        let Ok(entries) = disk::entries(&path) else {
            continue;
        };
        for entry in entries {
            if *left == 0 {
                return None;
            }
            *left -= 1;
            pending.push(path.join(&entry.raw));
        }
    }
    Some(newest)
}

/// The evidence that lets a pass nobody asked for drop a folder: a tool's own mark, a tracked lockfile or a declared
/// build. A heading in `.gitignore` is not enough here: `# build env` sits above `.env` files too.
const RECLAIMED: [&str; 5] = [
    "cachedir-tag",
    "lockfile-dependencies",
    "python-bytecode",
    "build-tool-output",
    "next-output",
];

/// Moves what the project makes again (`regenerable`, `RECLAIMED`) out of one linked checkout; `SetAside::free` then
/// deletes it. Only whole ignored folders go. Tracked, changed and untracked files, commits, `.env` files and every
/// other ignored file stay, landed or not. The caller holds the repository lock and the pool's folder claim until this
/// returns. None: kept whole for a reason that can pass (a process in it, a git operation half done, a lock, activity
/// since `cutoff`). `cutoff` none: its work is over, so nothing has to age.
pub async fn set_aside_artifacts(
    git: &Git,
    primary: &str,
    worktree: &str,
    cutoff: Option<u64>,
    scope: &Scope,
) -> Result<Option<SetAside>, Fault> {
    use crate::git::worktree::registered_linked;
    let (repo, real) = registered_linked(git, worktree).await?;
    if repo != primary || real != worktree || in_progress(git, worktree).await?.is_some() {
        return Ok(None);
    }
    let (cut_off, held) = (real.clone(), scope.clone());
    blocking(move || drop_set_aside(Path::new(&cut_off), &held)).await?;
    let files = files(git, worktree).await?;
    let mut entries = Vec::new();
    let mut ignored = Vec::new();
    for entry in files.ignored {
        match entry.regenerable {
            None => ignored.push(entry.path),
            Some(rule)
                if entry.path.ends_with('/') && RECLAIMED.contains(&rule.reason.as_str()) =>
            {
                entries.push((entry.path, rule.reason));
            }
            Some(_) => {}
        }
    }
    if entries.is_empty() {
        return Ok(Some(SetAside::default()));
    }
    if let Some(cutoff) = cutoff {
        let activity = Activity {
            tracked: files.tracked,
            untracked_files: files.untracked_files,
            ignored,
            sessions_root: crate::fs::path::omp_agent_dir().join("sessions"),
            home: crate::paths::momo_home(),
            temp: std::env::temp_dir(),
        };
        if last_activity(git, worktree, activity, scope)
            .await?
            .is_none_or(|time| time >= cutoff as f64)
        {
            return Ok(None);
        }
    }
    if in_progress(git, worktree).await?.is_some()
        || process_folders(scope)
            .await?
            .is_none_or(|dirs| dirs.iter().any(|dir| Path::new(dir).starts_with(worktree)))
    {
        return Ok(None);
    }
    let list = git
        .text(primary, &["worktree", "list", "--porcelain", "-z"])
        .await?;
    if super::cleanup::locked_paths(&list)
        .iter()
        .any(|p| super::cleanup::holds(p, worktree))
    {
        return Ok(None);
    }
    let scope = scope.clone();
    blocking(move || {
        entries.retain(|(entry, reason)| still_reclaimable(&real, entry, reason, cutoff));
        #[cfg(test)]
        tests::judged_idle(&real);
        move_out(Path::new(&real), &entries, &scope)
    })
    .await?
}

/// Whether the folder is still what it was judged to be: a real one reached through no link, untouched since `cutoff`,
/// its tag in place, its packages as their install left them.
fn still_reclaimable(root: &str, entry: &str, reason: &str, cutoff: Option<u64>) -> bool {
    use regenerable::Source;
    let name = entry.trim_end_matches('/');
    let target = under(root, name);
    let aged = |meta: std::fs::Metadata| {
        meta.is_dir() && cutoff.is_none_or(|cutoff| mtime_ms(&meta) < cutoff as f64)
    };
    if !target.canonicalize().is_ok_and(|path| path == target)
        || !target.symlink_metadata().is_ok_and(aged)
    {
        return false;
    }
    match reason {
        "cachedir-tag" => {
            let tag = target.join("CACHEDIR.TAG").symlink_metadata();
            tag.is_ok_and(|meta| meta.is_file())
                && Disk {
                    root: root.to_owned(),
                }
                .cache_dir_tagged(name)
        }
        "lockfile-dependencies" => {
            let untouched = super::saved::installed_untouched(&target);
            if !untouched {
                eprintln!(
                    "[disk-care] kept {}: changed after its install",
                    target.display()
                );
            }
            untouched
        }
        _ => true,
    }
}

/// Also what an older Momo named the Cargo caches it moved out, so a pass finds what one of them left.
const SET_ASIDE: &str = ".momo-cargo-";

/// Where a cache of `worktree` waits for its deletion: beside the checkout, so on its volume and in nobody's `git
/// status`. The name holds a token of a fixed length, then the checkout's name (`set_aside_of`).
fn set_aside(worktree: &Path) -> Result<std::path::PathBuf, Fault> {
    let name = worktree
        .file_name()
        .ok_or_else(|| Fault::internal("A checkout without a name"))?;
    let mut aside = std::ffi::OsString::from(format!("{SET_ASIDE}{}-", super::random_token()?));
    aside.push(name);
    Ok(worktree.with_file_name(aside))
}

/// The checkout `name` was set aside for.
fn set_aside_of(name: &str) -> Option<&str> {
    let (token, checkout) = name.strip_prefix(SET_ASIDE)?.split_at_checked(32)?;
    token
        .bytes()
        .all(|b| b.is_ascii_hexdigit())
        .then(|| checkout.strip_prefix('-'))?
}

/// Whether a process works in one of `folders`; also yes when this system cannot tell.
fn processes_in(folders: &[&Path]) -> bool {
    read_process_folders().is_none_or(|dirs| {
        dirs.iter().any(|dir| {
            folders
                .iter()
                .any(|folder| Path::new(dir).starts_with(folder))
        })
    })
}

/// Caches moved out of their checkout. Nobody reaches them by their old names, so they are deleted without the
/// repository lock and the folder claim, which others wait for. What is not deleted here a later pass finishes.
#[derive(Default)]
pub struct SetAside(Vec<std::path::PathBuf>);

impl SetAside {
    /// The bytes and folders deleted.
    pub async fn free(self, scope: &Scope) -> Result<(u64, usize), Fault> {
        let scope = scope.clone();
        blocking(move || {
            let mut freed = (0, 0);
            for path in self.0 {
                let bytes = super::sizes::measure(&path, None, 0.0, &scope)?.bytes;
                super::tree::remove(&path, true, &scope)?;
                freed.0 += bytes;
                freed.1 += 1;
            }
            Ok(freed)
        })
        .await?
    }
}

/// Moves the caches out of the checkout, or none when somebody came to it since it was judged free. A process can enter
/// a folder at any moment up to its deletion, which takes long, so each goes out first, in one step: from then on
/// nobody can enter it by its name, and who had is found by the folder's new one. Then all of them go back.
fn move_out(
    worktree: &Path,
    entries: &[(String, String)],
    scope: &Scope,
) -> Result<Option<SetAside>, Fault> {
    let mut moved = Vec::new();
    for (entry, _) in entries {
        super::tree::live(scope)?;
        let target = under(&worktree.to_string_lossy(), entry.trim_end_matches('/'));
        let aside = set_aside(worktree)?;
        match std::fs::rename(&target, &aside) {
            Ok(()) => moved.push((target, aside)),
            Err(error) => eprintln!("[disk-care] kept {}: {error}", target.display()),
        }
    }
    let mut folders = vec![worktree];
    folders.extend(moved.iter().map(|(_, aside)| aside.as_path()));
    if moved.is_empty() || !processes_in(&folders) {
        let asides = moved.into_iter().map(|(_, aside)| aside).collect();
        return Ok(Some(SetAside(asides)));
    }
    for (target, aside) in moved {
        // A build that began meanwhile may have made a new one. It stays, and a later pass drops this one.
        if std::fs::symlink_metadata(&target).is_ok() {
            eprintln!("[disk-care] {} was made again", target.display());
        } else if let Err(error) = std::fs::rename(&aside, &target) {
            eprintln!("[disk-care] {} not put back: {error}", target.display());
        }
    }
    Ok(None)
}

/// Finishes what an earlier pass set aside and could not delete (the app ended, a process was in it): of this checkout,
/// whose claim the caller holds, and of checkouts that are gone.
fn drop_set_aside(worktree: &Path, scope: &Scope) {
    let (Some(parent), Some(own)) = (worktree.parent(), worktree.file_name()) else {
        return;
    };
    for entry in std::fs::read_dir(parent).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(checkout) = name.to_str().and_then(set_aside_of) else {
            continue;
        };
        let gone = || {
            let found = std::fs::symlink_metadata(parent.join(checkout));
            found.is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        };
        let due = own == checkout || gone();
        if !due || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path();
        if !processes_in(&[&path])
            && let Err(error) = super::tree::remove(&path, true, scope)
        {
            eprintln!("[disk-care] kept {}: {}", path.display(), error.message);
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
mod tests {
    use super::*;

    type Enter = Box<dyn FnOnce() + Send>;
    static JUDGED_IDLE: std::sync::Mutex<Vec<(String, Enter)>> = std::sync::Mutex::new(Vec::new());

    /// Stands in for somebody who comes to the checkout once it was judged idle.
    pub(super) fn judged_idle(worktree: &str) {
        let hook = {
            let mut hooks = JUDGED_IDLE.lock().unwrap();
            let at = hooks.iter().position(|(at, _)| at == worktree);
            at.map(|at| hooks.remove(at).1)
        };
        if let Some(hook) = hook {
            hook();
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
        JUDGED_IDLE.lock().unwrap().push((
            cwd.to_owned(),
            Box::new({
                let (inside, debug) = (inside.clone(), debug.clone());
                move || {
                    let shell = Command::new("sleep").arg("600").current_dir(debug).spawn();
                    *inside.lock().unwrap() = Some(shell.unwrap());
                }
            }),
        ));
        let (git, scope) = (git(), Scope::detached());
        let primary = main.to_str().unwrap();
        let sweep = || set_aside_artifacts(&git, primary, cwd, Some(u64::MAX), &scope);
        let kept = sweep().await.unwrap().is_none();
        let output = fs::read_to_string(debug.join("app"));
        let mut shell = inside.lock().unwrap().take().unwrap();
        shell.kill().unwrap();
        shell.wait().unwrap();
        assert!(kept);
        assert_eq!(output.unwrap(), "output");
        // An earlier pass that ended halfway left one behind, and so did one for a checkout that is gone.
        for checkout in ["worker", "gone", "main"] {
            let aside = set_aside(&root.join(checkout)).unwrap();
            fs::create_dir(&aside).unwrap();
            fs::write(aside.join("app"), "output").unwrap();
        }
        let aside = sweep().await.unwrap().unwrap();
        assert_eq!(aside.free(&scope).await.unwrap().1, 1);
        assert!(!tree.join("target").exists());
        let left: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| set_aside_of(e.unwrap().file_name().to_str()?).map(str::to_owned))
            .collect();
        assert_eq!(left, ["main"], "another checkout's is not ours to touch");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn disk_care_drops_only_tagged_idle_cargo_targets_in_unlocked_linked_checkouts() {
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
        let sweep = |cutoff| set_aside_artifacts(&git, primary, cwd, cutoff, &scope);
        assert!(sweep(Some(0)).await.unwrap().is_none());
        sh(&main, &["worktree", "lock", cwd]);
        assert!(sweep(None).await.unwrap().is_none());
        sh(&main, &["worktree", "unlock", cwd]);
        let aside = sweep(Some(u64::MAX)).await.unwrap().unwrap();
        let (bytes, count) = aside.free(&scope).await.unwrap();
        assert_eq!(count, 2);
        assert!(bytes > 0);
        assert!(!tree.join("native/momo/target").exists());
        assert!(!tree.join("native/momo/crates/tauri-shell/target").exists());
        assert!(tree.join("manual/target/debug/app").exists());
        assert_eq!(sh(&tree, &["log", "-1", "--format=%s"]), "unmerged");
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
            ".next/BUILD_ID",
            ".next-e2e/build-manifest.json",
            ".next-dev/dev/build-manifest.json",
            "dist/app.js",
            "node_modules/next/package.json",
        ];
        for path in builds {
            put(path, "{}");
        }
        fs::create_dir(tree.join("node_modules/.bin")).unwrap();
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

        // Just written: too young for the idle sweep, but the work here is over.
        let idle = set_aside_artifacts(&git, primary, cwd, Some(0), &scope).await;
        assert!(idle.unwrap().is_none());
        let aside = set_aside_artifacts(&git, primary, cwd, None, &scope).await;
        let (bytes, count) = aside.unwrap().unwrap().free(&scope).await.unwrap();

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
        let aside = set_aside_artifacts(&git, primary, cwd, None, &scope).await;
        let freed = aside.unwrap().unwrap().free(&scope).await.unwrap();
        assert_eq!(freed, (0, 0));
        assert!(tree.join("node_modules/next/patched.js").exists());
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
        assert!(newest_under(&dir, &mut left).is_some(), "five names fit");
        let mut left = 4;
        assert_eq!(newest_under(&dir, &mut left), None);
        let mut left = 10;
        assert_eq!(newest_under(&dir.join("missing"), &mut left), Some(0.0));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
