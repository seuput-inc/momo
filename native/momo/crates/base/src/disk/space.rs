//! Disk space per workspace (Orca's workspace space analysis, `src/main/workspaces/space-analysis/*` and
//! `src/shared/workspace-disk-space/*` at d75eb51c, MIT; adapted): every worktree main names is measured, with its
//! largest top-level entries, what removing it would free (`reclaimableBytes`: its size, 0 for a main checkout or a
//! plain folder) and one summary per repository. Read only: nothing here removes anything.
//!
//! The walk counts what Momo's other walks count (`sizes.rs`: allocated blocks as `du`, a hard link once per
//! worktree, a link as its own entry, never followed) and shares their file system slots, so a scan never has more
//! than `WALK_THREADS` calls in flight beside a Disk care run. Orca's budgets bound it: one folder listing may hold at
//! most `MAX_SCANNED_ENTRIES` entries and the listings held at once at most `MAX_RETAINED_SCAN_BYTES` (charged as
//! Orca does: a name's UTF-16 bytes plus `ENTRY_OVERHEAD_BYTES`, the parent's path once per listing, released when
//! the listing is done). Past either the worktree reads `error` ("too large to scan safely") instead of a guess.
//! An entry that cannot be read is skipped and counted (`skippedEntryCount`).
//!
//! A worktree inside WSL (`\\wsl$\<distro>\…`, `\\wsl.localhost\<distro>\…`) is measured inside its distribution
//! by `du -k -a -d 1` (Orca's remote measurement) when that distribution already runs; a stopped one reads
//! `unavailable` and is never started for a measurement.
//!
//! The last analysis is kept in `<userData>/disk-care/space.json` (`disk.spaceSnapshot`) so the panel paints at once.

use crate::relock::Relock;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::sizes::{WALK_THREADS, lstat, slot};
use super::tree::{live, write_atomic};
use crate::git::read::blocking;
use crate::server::{Call, Fault, Reply, Scope};

/// Entries one folder listing may hold (Orca's `WORKSPACE_SPACE_MAX_SCANNED_ENTRIES`; it bounds a listing's width,
/// not the walk: a count over the whole walk would grow with its threads).
pub const MAX_SCANNED_ENTRIES: usize = 100_000;
/// Bytes the listings held at once may take (Orca's `WORKSPACE_SPACE_MAX_RETAINED_SCAN_BYTES`).
pub const MAX_RETAINED_SCAN_BYTES: u64 = 64 * 1024 * 1024;
/// What one held entry is charged beside its name (Orca's `WORKSPACE_SPACE_ENTRY_OVERHEAD_BYTES`).
const ENTRY_OVERHEAD_BYTES: u64 = 512;
/// Top-level entries named per worktree; the rest fold into one "Other" (Orca's
/// `WORKSPACE_SPACE_MAX_TOP_LEVEL_ITEMS`).
pub const MAX_TOP_LEVEL_ITEMS: usize = 48;
/// Orca's `DU_TIMEOUT_MS` and `DU_MAX_BUFFER_BYTES` for a measurement inside WSL.
#[cfg_attr(not(windows), allow(dead_code))]
const DU_TIMEOUT_MS: u64 = 120_000;
#[cfg_attr(not(windows), allow(dead_code))]
const DU_MAX_BYTES: usize = 16 * 1024 * 1024;
const SNAPSHOT_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_entries: usize,
    pub max_retained_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_entries: MAX_SCANNED_ENTRIES,
            max_retained_bytes: MAX_RETAINED_SCAN_BYTES,
        }
    }
}

/// Smaller limits for a test or a caller; never above Orca's.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct LimitsParam {
    max_entries: Option<usize>,
    max_retained_bytes: Option<u64>,
}

impl LimitsParam {
    fn resolve(&self) -> Limits {
        let fallback = Limits::default();
        Limits {
            max_entries: self
                .max_entries
                .filter(|n| *n > 0)
                .map_or(fallback.max_entries, |n| n.min(fallback.max_entries)),
            max_retained_bytes: self
                .max_retained_bytes
                .filter(|n| *n > 0)
                .map_or(fallback.max_retained_bytes, |n| {
                    n.min(fallback.max_retained_bytes)
                }),
        }
    }
}

/// One worktree main names.
#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    pub id: String,
    pub path: String,
    /// The repository's main checkout; absent for a folder that is no repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// A main checkout or a plain folder: never reclaimable.
    #[serde(default)]
    pub main: bool,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Ok,
    Missing,
    PermissionDenied,
    /// A WSL distribution that is not running (Windows only).
    #[cfg_attr(not(windows), allow(dead_code))]
    Unavailable,
    Error,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Directory,
    File,
    Symlink,
    Other,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub name: String,
    pub path: String,
    pub kind: Kind,
    pub size_bytes: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Worktree {
    #[serde(flatten)]
    pub target: Target,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub scanned_at: u64,
    pub size_bytes: u64,
    pub reclaimable_bytes: u64,
    pub skipped_entry_count: u64,
    pub top_level_items: Vec<Item>,
    pub omitted_top_level_item_count: usize,
    pub omitted_top_level_size_bytes: u64,
    /// How long its measurement took.
    pub ms: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RepoSummary {
    /// The main checkout, or the folder itself for a plain folder.
    pub repo: String,
    pub name: String,
    pub worktree_count: usize,
    pub scanned_worktree_count: usize,
    pub unavailable_worktree_count: usize,
    pub total_bytes: u64,
    pub reclaimable_bytes: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Analysis {
    pub scanned_at: u64,
    pub total_bytes: u64,
    pub reclaimable_bytes: u64,
    pub worktree_count: usize,
    pub scanned_worktree_count: usize,
    pub unavailable_worktree_count: usize,
    pub repos: Vec<RepoSummary>,
    pub worktrees: Vec<Worktree>,
    /// The whole scan's wall time.
    pub ms: u64,
}

/// What one walk of a worktree's folder found.
#[derive(Debug, Default)]
struct Scanned {
    size_bytes: u64,
    skipped: u64,
    items: Vec<Item>,
}

/// The walk stopped: past a budget, cancelled, or its root cannot be read.
#[derive(Debug)]
enum Stop {
    Capacity(Limits),
    Root(Status, String),
    Cancelled(Fault),
}

impl Stop {
    fn message(limits: &Limits) -> String {
        format!(
            "Too large to scan safely (limit: {} entries in one folder or {} of live scan state)",
            group_digits(limits.max_entries as u64),
            if limits.max_retained_bytes >= 1024 * 1024 {
                format!(
                    "{} MiB",
                    (limits.max_retained_bytes as f64 / (1024.0 * 1024.0) * 10.0).round() / 10.0
                )
            } else {
                format!("{} bytes", group_digits(limits.max_retained_bytes))
            }
        )
    }
}

fn group_digits(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// The listings held at once, shared by every thread of one worktree's walk.
struct Budget {
    limits: Limits,
    retained: Mutex<u64>,
}

fn name_charge(name: &OsStr) -> u64 {
    name.to_string_lossy().encode_utf16().count() as u64 * 2 + ENTRY_OVERHEAD_BYTES
}

fn path_charge(path: &Path) -> u64 {
    path.to_string_lossy().encode_utf16().count() as u64 * 2
}

impl Budget {
    fn new(limits: Limits) -> Budget {
        Budget {
            limits,
            retained: Mutex::new(0),
        }
    }

    /// Takes `charge` more, or refuses past the retained-bytes limit.
    fn take(&self, charge: u64) -> Result<(), Stop> {
        let mut retained = self.retained.relock();
        let next = retained.saturating_add(charge);
        if next > self.limits.max_retained_bytes {
            return Err(Stop::Capacity(self.limits));
        }
        *retained = next;
        Ok(())
    }

    fn release(&self, charge: u64) {
        let mut retained = self.retained.relock();
        *retained = retained.saturating_sub(charge);
    }

    #[cfg(test)]
    fn held(&self) -> u64 {
        *self.retained.relock()
    }
}

/// One entry of a listing: its name and whether the listing says it is a folder or a link.
struct Listed {
    name: std::ffi::OsString,
    dir: bool,
    link: bool,
}

/// A folder's entries, read one at a time so a listing past the entry limit stops without being held whole.
/// The listing is charged to `budget` as it is read; the caller releases the returned charge when it is done.
fn list(
    path: &Path,
    budget: &Budget,
    scope: &Scope,
) -> Result<io::Result<(Vec<Listed>, u64)>, Stop> {
    let reader = match slot(|| std::fs::read_dir(path)) {
        Ok(reader) => reader,
        Err(error) => return Ok(Err(error)),
    };
    let mut entries = Vec::new();
    let mut charged = 0u64;
    let result = (|| {
        for entry in reader {
            live(scope).map_err(Stop::Cancelled)?;
            let Ok(entry) = entry else { continue };
            if entries.len() >= budget.limits.max_entries {
                return Err(Stop::Capacity(budget.limits));
            }
            let name = entry.file_name();
            let charge = name_charge(&name)
                + if entries.is_empty() {
                    path_charge(path)
                } else {
                    0
                };
            budget.take(charge)?;
            charged += charge;
            let (dir, link) = entry
                .file_type()
                .map(|kind| (kind.is_dir() && !kind.is_symlink(), kind.is_symlink()))
                .unwrap_or((false, false));
            entries.push(Listed { name, dir, link });
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(Ok((entries, charged))),
        Err(stop) => {
            budget.release(charged);
            Err(stop)
        }
    }
}

/// Hard links already counted in one worktree.
type Seen = Mutex<HashSet<(u64, u64)>>;

/// Bytes of one entry that is no folder: a hard link counts once per worktree. None: it cannot be read.
fn file_bytes(path: &Path, seen: &Seen) -> Option<u64> {
    let entry = slot(|| lstat(path))?;
    if entry.links > 1 && !seen.relock().insert((entry.dev, entry.ino)) {
        return Some(0);
    }
    Some(entry.bytes)
}

/// Bytes under a folder, depth first; listings stay charged while their entries are still to be read.
fn folder_bytes(
    root: &Path,
    budget: &Budget,
    seen: &Seen,
    scope: &Scope,
) -> Result<(u64, u64), Stop> {
    let mut bytes = 0u64;
    let mut skipped = 0u64;
    // Each frame: the folder's path, its entries left to read (reversed, popped from the end) and its charge.
    let mut stack: Vec<(PathBuf, Vec<Listed>, u64)> = Vec::new();
    let held =
        |stack: &Vec<(PathBuf, Vec<Listed>, u64)>| stack.iter().map(|frame| frame.2).sum::<u64>();
    match list(root, budget, scope) {
        Ok(Ok((mut entries, charge))) => {
            entries.reverse();
            stack.push((root.to_owned(), entries, charge));
        }
        Ok(Err(_)) => return Ok((0, 1)),
        Err(stop) => return Err(stop),
    }
    while let Some(frame) = stack.last_mut() {
        if let Err(fault) = live(scope) {
            budget.release(held(&stack));
            return Err(Stop::Cancelled(fault));
        }
        let Some(entry) = frame.1.pop() else {
            let (_, _, charge) = stack.pop().expect("a frame");
            budget.release(charge);
            continue;
        };
        let path = frame.0.join(&entry.name);
        if entry.dir {
            match list(&path, budget, scope) {
                Ok(Ok((mut entries, charge))) => {
                    entries.reverse();
                    stack.push((path, entries, charge));
                }
                Ok(Err(_)) => skipped += 1,
                Err(stop) => {
                    budget.release(held(&stack));
                    return Err(stop);
                }
            }
        } else {
            match file_bytes(&path, seen) {
                Some(size) => bytes += size,
                None => skipped += 1,
            }
        }
    }
    Ok((bytes, skipped))
}

fn root_status(error: &io::Error) -> Status {
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Status::Missing,
        io::ErrorKind::PermissionDenied => Status::PermissionDenied,
        _ => Status::Error,
    }
}

/// Measures one worktree's folder: its size and each top-level entry's, on `WALK_THREADS` threads.
fn walk(root: &Path, limits: Limits, scope: &Scope) -> Result<Scanned, Stop> {
    let meta = match std::fs::symlink_metadata(root) {
        Ok(meta) => meta,
        Err(error) => return Err(Stop::Root(root_status(&error), error.to_string())),
    };
    let seen: Seen = Mutex::new(HashSet::new());
    if !meta.is_dir() {
        let size = file_bytes(root, &seen).unwrap_or(0);
        return Ok(Scanned {
            size_bytes: size,
            ..Scanned::default()
        });
    }
    let budget = Budget::new(limits);
    let (entries, charge) = match list(root, &budget, scope)? {
        Ok(listed) => listed,
        Err(error) => return Err(Stop::Root(root_status(&error), error.to_string())),
    };
    let next = AtomicUsize::new(0);
    // Per top-level entry: its item and what its walk skipped, or None when it cannot be read.
    type Outcome = Result<Option<(Item, u64)>, Stop>;
    let results: Mutex<Vec<Option<Outcome>>> =
        Mutex::new((0..entries.len()).map(|_| None).collect());
    let failed = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|threads| {
        for _ in 0..WALK_THREADS.min(entries.len().max(1)) {
            threads.spawn(|| {
                loop {
                    if failed.load(Ordering::Relaxed) {
                        return;
                    }
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(entry) = entries.get(index) else {
                        return;
                    };
                    let path = root.join(&entry.name);
                    let measured = if entry.dir {
                        folder_bytes(&path, &budget, &seen, scope)
                            .map(|(bytes, skipped)| Some((Kind::Directory, bytes, skipped)))
                    } else {
                        let kind = if entry.link {
                            Kind::Symlink
                        } else {
                            Kind::File
                        };
                        Ok(file_bytes(&path, &seen).map(|bytes| (kind, bytes, 0)))
                    };
                    if measured.is_err() {
                        failed.store(true, Ordering::Relaxed);
                    }
                    let outcome = measured.map(|found| {
                        found.map(|(kind, size_bytes, skipped)| {
                            let item = Item {
                                name: entry.name.to_string_lossy().into_owned(),
                                path: path.to_string_lossy().into_owned(),
                                kind,
                                size_bytes,
                            };
                            (item, skipped)
                        })
                    });
                    results.relock()[index] = Some(outcome);
                }
            });
        }
    });
    budget.release(charge);
    let mut scanned = Scanned::default();
    for outcome in results.into_inner().unwrap_or_else(PoisonError::into_inner) {
        match outcome {
            Some(Ok(Some((item, skipped)))) => {
                scanned.size_bytes += item.size_bytes;
                scanned.skipped += skipped;
                scanned.items.push(item);
            }
            // An entry that vanished or cannot be read is skipped, as Orca's walk does.
            Some(Ok(None)) => scanned.skipped += 1,
            Some(Err(stop)) => return Err(stop),
            // Not reached: a thread stopped after another failed.
            None => {}
        }
    }
    live(scope).map_err(Stop::Cancelled)?;
    Ok(scanned)
}

/// The largest entries first; past `MAX_TOP_LEVEL_ITEMS` the rest fold into one "Other" (Orca's
/// `compactWorkspaceSpaceItems`). Answers the items, how many folded and their bytes.
pub fn compact(mut items: Vec<Item>) -> (Vec<Item>, usize, u64) {
    items.sort_by(|a, b| {
        b.size_bytes
            .cmp(&a.size_bytes)
            .then_with(|| a.name.cmp(&b.name))
    });
    if items.len() <= MAX_TOP_LEVEL_ITEMS {
        return (items, 0, 0);
    }
    let rest = items.split_off(MAX_TOP_LEVEL_ITEMS - 1);
    let omitted = rest.len();
    let bytes = rest.iter().map(|item| item.size_bytes).sum();
    items.push(Item {
        name: "Other".to_owned(),
        path: String::new(),
        kind: Kind::Other,
        size_bytes: bytes,
    });
    (items, omitted, bytes)
}

/// A WSL worktree: the distribution and the path inside it.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
pub struct WslPath {
    pub distro: String,
    pub linux: String,
}

/// `\\wsl$\<distro>\…` and `\\wsl.localhost\<distro>\…` (either slash, `\\?\UNC\` spelling too); None for any other.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn wsl_path(path: &str) -> Option<WslPath> {
    let unified = path.replace('/', "\\");
    let lower = unified.to_ascii_lowercase();
    let rest = [
        "\\\\?\\unc\\wsl$\\",
        "\\\\?\\unc\\wsl.localhost\\",
        "\\\\wsl$\\",
        "\\\\wsl.localhost\\",
    ]
    .iter()
    .find_map(|prefix| lower.starts_with(prefix).then(|| &unified[prefix.len()..]))?;
    let mut parts = rest.split('\\').filter(|part| !part.is_empty());
    let distro = parts.next()?.to_owned();
    let inner: Vec<&str> = parts.collect();
    Some(WslPath {
        distro,
        linux: format!("/{}", inner.join("/")),
    })
}

/// `du -k -a -d 1 <root>` lines: the root's total and each top-level entry's (kind unknown to `du`).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn parse_du(output: &str, root: &str) -> Option<(u64, Vec<Item>)> {
    let root = root.trim_end_matches('/');
    let root = if root.is_empty() { "/" } else { root };
    let mut total = None;
    let mut items = Vec::new();
    for line in output.lines() {
        let line = line.trim_end_matches('\r');
        let Some((size, path)) = line.split_once('\t') else {
            continue;
        };
        let Ok(kib) = size.trim().parse::<u64>() else {
            continue;
        };
        let path = path.trim_end_matches('/');
        let path = if path.is_empty() { "/" } else { path };
        if path == root {
            total = Some(kib * 1024);
        } else if let Some(name) = path
            .strip_prefix(root)
            .map(|rest| rest.trim_start_matches('/'))
            && !name.is_empty()
            && !name.contains('/')
        {
            items.push(Item {
                name: name.to_owned(),
                path: path.to_owned(),
                kind: Kind::Other,
                size_bytes: kib * 1024,
            });
        }
    }
    total.map(|total| (total, items))
}

/// The names `wsl.exe --list --running --quiet` prints (UTF-16LE, one per line).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn parse_running(bytes: &[u8]) -> Vec<String> {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    String::from_utf16_lossy(&units)
        .lines()
        .map(|line| line.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}' || c == '\0'))
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(windows)]
fn wsl_exe() -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    PathBuf::from(root).join("System32").join("wsl.exe")
}

/// Runs `wsl.exe` with `args` (no shell; nothing interpolated), bounded in time and output.
#[cfg(windows)]
async fn wsl_output(args: &[&str], timeout_ms: u64, scope: &Scope) -> Result<Vec<u8>, String> {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;
    let exe = wsl_exe();
    let mut command = tokio::process::Command::new(&exe);
    command
        .args(args)
        .env("WSLENV", "")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .creation_flags(0x0800_0000);
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    let mut stdout = child.stdout.take().ok_or("no output")?;
    let read = async {
        let mut out = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = stdout.read(&mut chunk).await.map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            if out.len() + n > DU_MAX_BYTES {
                return Err("the measurement's output exceeded its limit".to_owned());
            }
            out.extend_from_slice(&chunk[..n]);
        }
        child.wait().await.map_err(|e| e.to_string())?;
        Ok(out)
    };
    tokio::select! {
        result = tokio::time::timeout(std::time::Duration::from_millis(timeout_ms), read) => {
            result.map_err(|_| format!("WSL did not answer within {} s", timeout_ms / 1000))?
        }
        () = scope.on_cancel() => Err("cancelled".to_owned()),
    }
}

/// The WSL distributions running now (none when `wsl.exe` cannot answer).
#[cfg(windows)]
pub async fn running_distros(scope: &Scope) -> Vec<String> {
    wsl_output(&["--list", "--running", "--quiet"], 10_000, scope)
        .await
        .map(|bytes| parse_running(&bytes))
        .unwrap_or_default()
}

/// A WSL worktree measured inside its distribution, or why it could not be.
#[cfg(windows)]
async fn walk_wsl(wsl: &WslPath, scope: &Scope) -> Result<Scanned, Stop> {
    let running = wsl_output(&["--list", "--running", "--quiet"], 10_000, scope)
        .await
        .map(|bytes| parse_running(&bytes))
        .unwrap_or_default();
    if !running
        .iter()
        .any(|name| name.eq_ignore_ascii_case(&wsl.distro))
    {
        return Err(Stop::Root(
            Status::Unavailable,
            format!("WSL distribution {} is not running", wsl.distro),
        ));
    }
    let output = wsl_output(
        &[
            "--distribution",
            wsl.distro.as_str(),
            "--cd",
            "/",
            "--exec",
            "/usr/bin/du",
            "-k",
            "-a",
            "-d",
            "1",
            "--",
            wsl.linux.as_str(),
        ],
        DU_TIMEOUT_MS,
        scope,
    )
    .await
    .map_err(|message| Stop::Root(Status::Unavailable, message))?;
    live(scope).map_err(Stop::Cancelled)?;
    let text = String::from_utf8_lossy(&output);
    let (size_bytes, items) = parse_du(&text, &wsl.linux).ok_or_else(|| {
        Stop::Root(
            Status::Missing,
            format!("{} was not found in {}", wsl.linux, wsl.distro),
        )
    })?;
    Ok(Scanned {
        size_bytes,
        skipped: 0,
        items,
    })
}

async fn measure(target: &Target, limits: Limits, scope: &Scope) -> Result<Scanned, Stop> {
    #[cfg(windows)]
    if let Some(wsl) = wsl_path(&target.path) {
        return walk_wsl(&wsl, scope).await;
    }
    let path = PathBuf::from(&target.path);
    let scope = scope.clone();
    blocking(move || walk(&path, limits, &scope))
        .await
        .map_err(Stop::Cancelled)?
}

fn row(
    target: Target,
    scanned_at: u64,
    started: Instant,
    result: Result<Scanned, Stop>,
) -> Result<Worktree, Fault> {
    let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let empty = |target: Target, status, error| Worktree {
        target,
        status,
        error: Some(error),
        scanned_at,
        size_bytes: 0,
        reclaimable_bytes: 0,
        skipped_entry_count: 0,
        top_level_items: Vec::new(),
        omitted_top_level_item_count: 0,
        omitted_top_level_size_bytes: 0,
        ms,
    };
    Ok(match result {
        Ok(scanned) => {
            let (top_level_items, omitted_count, omitted_bytes) = compact(scanned.items);
            let reclaimable_bytes = if target.main { 0 } else { scanned.size_bytes };
            Worktree {
                target,
                status: Status::Ok,
                error: None,
                scanned_at,
                size_bytes: scanned.size_bytes,
                reclaimable_bytes,
                skipped_entry_count: scanned.skipped,
                top_level_items,
                omitted_top_level_item_count: omitted_count,
                omitted_top_level_size_bytes: omitted_bytes,
                ms,
            }
        }
        Err(Stop::Capacity(limits)) => empty(target, Status::Error, Stop::message(&limits)),
        Err(Stop::Root(status, message)) => empty(target, status, message),
        Err(Stop::Cancelled(fault)) => return Err(fault),
    })
}

/// Sums the rows per repository and over all, in the order main named them.
pub fn summarize(worktrees: Vec<Worktree>, scanned_at: u64, ms: u64) -> Analysis {
    let mut repos: Vec<RepoSummary> = Vec::new();
    for worktree in &worktrees {
        let key = worktree
            .target
            .repo
            .clone()
            .unwrap_or_else(|| worktree.target.path.clone());
        let index = match repos.iter().position(|repo| repo.repo == key) {
            Some(index) => index,
            None => {
                let name = worktree
                    .target
                    .repo_name
                    .clone()
                    .unwrap_or_else(|| base_name(&key));
                repos.push(RepoSummary {
                    repo: key,
                    name,
                    worktree_count: 0,
                    scanned_worktree_count: 0,
                    unavailable_worktree_count: 0,
                    total_bytes: 0,
                    reclaimable_bytes: 0,
                });
                repos.len() - 1
            }
        };
        let repo = &mut repos[index];
        repo.worktree_count += 1;
        if worktree.status == Status::Ok {
            repo.scanned_worktree_count += 1;
        } else {
            repo.unavailable_worktree_count += 1;
        }
        repo.total_bytes += worktree.size_bytes;
        repo.reclaimable_bytes += worktree.reclaimable_bytes;
    }
    Analysis {
        scanned_at,
        total_bytes: worktrees.iter().map(|w| w.size_bytes).sum(),
        reclaimable_bytes: worktrees.iter().map(|w| w.reclaimable_bytes).sum(),
        worktree_count: worktrees.len(),
        scanned_worktree_count: worktrees.iter().filter(|w| w.status == Status::Ok).count(),
        unavailable_worktree_count: worktrees.iter().filter(|w| w.status != Status::Ok).count(),
        repos,
        worktrees,
        ms,
    }
}

fn base_name(path: &str) -> String {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_owned()
}

/// Measures every target, one worktree at a time (each on `WALK_THREADS` threads).
pub async fn analyze(
    targets: Vec<Target>,
    limits: Limits,
    scope: &Scope,
) -> Result<Analysis, Fault> {
    let started = Instant::now();
    let scanned_at = crate::clock::now_ms();
    let mut rows = Vec::with_capacity(targets.len());
    let mut seen_paths = HashSet::new();
    for target in targets {
        if !seen_paths.insert(target.path.clone()) {
            continue;
        }
        live(scope)?;
        let one = Instant::now();
        let result = measure(&target, limits, scope).await;
        rows.push(row(target, scanned_at, one, result)?);
    }
    let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(summarize(rows, scanned_at, ms))
}

/// What `space.json` holds: the last analysis and the agents' history, as their last scan answered them.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub version: u32,
    pub analysis: Analysis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<super::history_usage::HistoryUsage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScanParams {
    worktrees: Vec<Target>,
    /// Where the answer is kept (`<userData>/disk-care/space.json`); none keeps nothing.
    #[serde(default)]
    snapshot: Option<String>,
    #[serde(default)]
    limits: LimitsParam,
    /// The agents' history folders to measure too (`disk.historyUsage`'s params).
    #[serde(default)]
    history: Option<super::history_usage::Params>,
}

#[derive(Deserialize)]
struct SnapshotParams {
    snapshot: String,
}

/// `disk.spaceScan`: measures the worktrees (and, when asked, the agents' history) and keeps the answer.
pub(super) async fn scan(call: Call) -> Result<Reply, Fault> {
    let params: ScanParams = call.params()?;
    let file = params.snapshot.filter(|file| !file.is_empty());
    Reply::json(
        &measure_and_keep(
            params.worktrees,
            params.limits.resolve(),
            params.history,
            file.map(PathBuf::from),
            &call.scope,
        )
        .await?,
    )
}

pub async fn measure_and_keep(
    worktrees: Vec<Target>,
    limits: Limits,
    history: Option<super::history_usage::Params>,
    file: Option<PathBuf>,
    scope: &Scope,
) -> Result<Snapshot, Fault> {
    let analysis = analyze(worktrees, limits, scope).await?;
    let history = match history {
        Some(history) => Some(super::history_usage::measure(history, scope).await?),
        None => None,
    };
    let snapshot = Snapshot {
        version: SNAPSHOT_VERSION,
        analysis,
        history,
    };
    if let Some(file) = file {
        let bytes = serde_json::to_vec(&snapshot).map_err(Fault::internal)?;
        let scope = scope.clone();
        blocking(move || write_atomic(&file, &bytes, 0o600, 0o700, &scope)).await??;
    }
    Ok(snapshot)
}

/// `disk.spaceSnapshot`: the kept answer, or null when there is none or it is of another version.
pub(super) async fn read_snapshot(call: Call) -> Result<Reply, Fault> {
    let SnapshotParams { snapshot } = call.params()?;
    Reply::json(&kept_snapshot(PathBuf::from(snapshot)).await?)
}

pub async fn kept_snapshot(snapshot: PathBuf) -> Result<Option<Snapshot>, Fault> {
    blocking(move || {
        std::fs::read(&snapshot)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Snapshot>(&bytes).ok())
            .filter(|kept| kept.version == SNAPSHOT_VERSION)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tree(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("momo-space-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(dir: &Path, relative: &str, bytes: usize) {
        let path = dir.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![7u8; bytes]).unwrap();
    }

    fn lstat_bytes(path: &Path) -> u64 {
        lstat(path).unwrap().bytes
    }

    #[test]
    fn measures_each_top_level_entry_and_their_sum() {
        let dir = tree("top");
        write(&dir, "src/a.rs", 5_000);
        write(&dir, "src/deep/b.rs", 9_000);
        write(&dir, "node_modules/x/index.js", 70_000);
        write(&dir, "README.md", 1_200);
        let scanned = walk(&dir, Limits::default(), &Scope::detached()).unwrap();
        let by_name = |name: &str| {
            scanned
                .items
                .iter()
                .find(|i| i.name == name)
                .unwrap()
                .clone()
        };
        assert_eq!(
            by_name("src").size_bytes,
            lstat_bytes(&dir.join("src/a.rs")) + lstat_bytes(&dir.join("src/deep/b.rs"))
        );
        assert_eq!(by_name("src").kind, Kind::Directory);
        assert_eq!(by_name("README.md").kind, Kind::File);
        assert_eq!(
            by_name("node_modules").size_bytes,
            lstat_bytes(&dir.join("node_modules/x/index.js"))
        );
        assert_eq!(
            scanned.size_bytes,
            scanned.items.iter().map(|i| i.size_bytes).sum::<u64>()
        );
        assert_eq!(scanned.skipped, 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_wider_than_the_entry_limit_stops_the_worktree() {
        let dir = tree("wide");
        for i in 0..6 {
            write(&dir, &format!("wide/f{i}"), 10);
        }
        write(&dir, "narrow/one", 10);
        let limits = Limits {
            max_entries: 5,
            max_retained_bytes: MAX_RETAINED_SCAN_BYTES,
        };
        assert!(matches!(
            walk(&dir, limits, &Scope::detached()),
            Err(Stop::Capacity(_))
        ));
        // Exactly the limit passes.
        let limits = Limits {
            max_entries: 6,
            max_retained_bytes: MAX_RETAINED_SCAN_BYTES,
        };
        assert!(walk(&dir, limits, &Scope::detached()).is_ok());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn listings_held_past_the_retained_bytes_limit_stop_the_worktree() {
        let dir = tree("deep");
        // Ten nested folders, each listing charged while the walk is below it.
        let mut relative = String::new();
        for depth in 0..10 {
            relative.push_str(&format!("level-{depth}/"));
        }
        write(&dir, &format!("{relative}leaf"), 10);
        let per_listing = ENTRY_OVERHEAD_BYTES;
        let tight = Limits {
            max_entries: MAX_SCANNED_ENTRIES,
            max_retained_bytes: per_listing * 4,
        };
        let stopped = walk(&dir, tight, &Scope::detached());
        assert!(matches!(stopped, Err(Stop::Capacity(_))));
        let message = Stop::message(&tight);
        assert!(
            message.starts_with("Too large to scan safely (limit: 100,000 entries"),
            "{message}"
        );
        // A walk with room releases every charge it took: the budget ends empty.
        let budget = Budget::new(Limits::default());
        let seen = Mutex::new(HashSet::new());
        folder_bytes(&dir, &budget, &seen, &Scope::detached()).unwrap();
        assert_eq!(budget.held(), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_wide_but_shallow_tree_within_both_limits_is_measured() {
        let dir = tree("ok");
        for i in 0..200 {
            write(&dir, &format!("many/file-{i:03}"), 100);
        }
        let limits = Limits {
            max_entries: 200,
            max_retained_bytes: 200 * (ENTRY_OVERHEAD_BYTES + 64) + 4096,
        };
        let scanned = walk(&dir, limits, &Scope::detached()).unwrap();
        assert_eq!(scanned.items.len(), 1);
        assert!(scanned.size_bytes >= 200 * 100);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn compacts_past_the_top_level_limit_into_other() {
        let items: Vec<Item> = (0..60)
            .map(|i| Item {
                name: format!("e{i:02}"),
                path: format!("/w/e{i:02}"),
                kind: Kind::File,
                size_bytes: 1000 + i,
            })
            .collect();
        let (kept, omitted, bytes) = compact(items);
        assert_eq!(kept.len(), MAX_TOP_LEVEL_ITEMS);
        assert_eq!(omitted, 60 - (MAX_TOP_LEVEL_ITEMS - 1));
        let other = kept.last().unwrap();
        assert_eq!(other.name, "Other");
        assert_eq!(other.kind, Kind::Other);
        assert_eq!(other.size_bytes, bytes);
        assert_eq!(bytes, (0..13).map(|i| 1000 + i).sum::<u64>());
        assert_eq!(kept[0].size_bytes, 1059);
        // At the limit nothing folds.
        let at = (0..MAX_TOP_LEVEL_ITEMS)
            .map(|i| Item {
                name: format!("{i}"),
                path: String::new(),
                kind: Kind::File,
                size_bytes: 1,
            })
            .collect();
        let (kept, omitted, _) = compact(at);
        assert_eq!((kept.len(), omitted), (MAX_TOP_LEVEL_ITEMS, 0));
    }

    #[cfg(unix)]
    #[test]
    fn a_hard_link_counts_once_and_a_link_is_its_own_entry() {
        let dir = tree("links");
        write(&dir, "a/big", 50_000);
        fs::hard_link(dir.join("a/big"), dir.join("same")).unwrap();
        std::os::unix::fs::symlink(dir.join("a"), dir.join("to-a")).unwrap();
        let scanned = walk(&dir, Limits::default(), &Scope::detached()).unwrap();
        let big = lstat_bytes(&dir.join("a/big"));
        assert_eq!(scanned.size_bytes, big + lstat_bytes(&dir.join("to-a")));
        let link = scanned.items.iter().find(|i| i.name == "to-a").unwrap();
        assert_eq!(link.kind, Kind::Symlink);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn rows_read_missing_and_main_checkouts_reclaim_nothing() {
        let dir = tree("rows");
        write(&dir, "w1/x", 4_000);
        write(&dir, "main/y", 4_000);
        let target = |id: &str, path: PathBuf, main: bool| Target {
            id: id.to_owned(),
            path: path.to_string_lossy().into_owned(),
            repo: Some(dir.join("main").to_string_lossy().into_owned()),
            repo_name: Some("main".to_owned()),
            name: None,
            branch: None,
            main,
        };
        let analysis = analyze(
            vec![
                target("main", dir.join("main"), true),
                target("w1", dir.join("w1"), false),
                target("gone", dir.join("gone"), false),
            ],
            Limits::default(),
            &Scope::detached(),
        )
        .await
        .unwrap();
        let by_id = |id: &str| {
            analysis
                .worktrees
                .iter()
                .find(|w| w.target.id == id)
                .unwrap()
        };
        assert_eq!(by_id("main").status, Status::Ok);
        assert_eq!(by_id("main").reclaimable_bytes, 0);
        assert!(by_id("main").size_bytes > 0);
        assert_eq!(by_id("w1").reclaimable_bytes, by_id("w1").size_bytes);
        assert_eq!(by_id("gone").status, Status::Missing);
        assert_eq!(analysis.repos.len(), 1);
        assert_eq!(analysis.repos[0].worktree_count, 3);
        assert_eq!(analysis.repos[0].unavailable_worktree_count, 1);
        assert_eq!(analysis.reclaimable_bytes, by_id("w1").size_bytes);
        assert_eq!(analysis.unavailable_worktree_count, 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_cancelled_walk_reports_nothing() {
        let dir = tree("cancel");
        write(&dir, "a/b", 10);
        let (scope, _gone) = Scope::watched();
        scope.cancel();
        assert!(matches!(
            walk(&dir, Limits::default(), &scope),
            Err(Stop::Cancelled(_))
        ));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_wsl_paths_du_lines_and_the_running_list() {
        assert_eq!(
            wsl_path(r"\\wsl.localhost\Ubuntu\home\me\repo"),
            Some(WslPath {
                distro: "Ubuntu".into(),
                linux: "/home/me/repo".into()
            })
        );
        assert_eq!(
            wsl_path("//wsl$/Debian/srv/x/"),
            Some(WslPath {
                distro: "Debian".into(),
                linux: "/srv/x".into()
            })
        );
        assert_eq!(
            wsl_path(r"\\?\UNC\wsl.localhost\Ubuntu\home"),
            Some(WslPath {
                distro: "Ubuntu".into(),
                linux: "/home".into()
            })
        );
        assert_eq!(wsl_path(r"C:\work\repo"), None);
        assert_eq!(wsl_path(r"\\server\share\x"), None);

        let du = "12\t/home/me/repo/src\n4\t/home/me/repo/README.md\n8\t/home/me/repo/src/deep\n20\t/home/me/repo\n";
        let (total, items) = parse_du(du, "/home/me/repo/").unwrap();
        assert_eq!(total, 20 * 1024);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "src");
        assert_eq!(items[0].size_bytes, 12 * 1024);
        assert_eq!(parse_du("garbage", "/x"), None);

        let listed: Vec<u8> = "Ubuntu\r\nDebian\r\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(parse_running(&listed), vec!["Ubuntu", "Debian"]);
    }
}
