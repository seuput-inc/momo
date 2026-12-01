//! Who made a worktree, for the cleanup rules that delete by it (`rules.rs`: finished automation run, released
//! orchestration worker). A path says nothing of that: a person may make a worktree of their own where a routine's
//! run or an agent child had one. So the maker is written down when the worktree is made, bound to that very
//! checkout: a random token in its own git dir (`<common>/worktrees/<name>/momo-provenance`, which `git worktree add`
//! makes new and `git worktree remove` or `prune` deletes with it) and the same token in `<userData>/disk-care/
//! provenance.json` beside the maker (`automation-run` and the schedule, or `orchestration-worker` and the child's
//! tab) and, for a worker, when its tab was released. A rule counts a workspace as the maker's only while its git dir
//! still holds the token the ledger names; a worktree made later at the same path has a git dir of its own and no
//! token, so it is nobody's.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::tree::write_atomic;
use crate::git::read::blocking;
use crate::git::run::Git;
use crate::run::Runner;
use crate::server::{Call, Fault, Registry, Reply, Scope};

/// The token's file in a worktree's own git dir.
const MARKER: &str = "momo-provenance";
/// Entries the ledger keeps; the oldest go first.
const KEPT: usize = 2_000;

/// One worktree a maker made.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// Its real path when it was made.
    pub path: String,
    /// Its own git dir (`<common>/worktrees/<name>`), real.
    pub admin: String,
    pub token: String,
    /// `automation-run` or `orchestration-worker`.
    pub kind: String,
    /// The schedule (a routine's run) or the child's tab (a worker).
    pub owner: String,
    pub created_at: u64,
    /// When the worker's tab was released; none while it runs (or for a routine's run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released_at: Option<u64>,
}

pub const AUTOMATION_RUN: &str = "automation-run";
pub const ORCHESTRATION_WORKER: &str = "orchestration-worker";

fn read_ledger(file: &Path) -> Result<Vec<Entry>, Fault> {
    match std::fs::read(file) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| Fault::new("corrupt", format!("{}: {error}", file.display()))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(super::tree::fault(&error, "open", file)),
    }
}

fn write_ledger(file: &Path, entries: &[Entry]) -> Result<(), Fault> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| super::tree::fault(&error, "mkdir", parent))?;
    }
    let bytes =
        serde_json::to_vec_pretty(entries).map_err(|error| Fault::new("io", error.to_string()))?;
    write_atomic(file, &bytes, 0o600, 0o700, &Scope::detached()).map(|_| ())
}

/// Read, change and write the ledger under one lock.
fn update(file: &Path, change: impl FnOnce(&mut Vec<Entry>)) -> Result<(), Fault> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _held = LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut entries = read_ledger(file)?;
    change(&mut entries);
    // A worktree whose git dir is gone is gone: its entry can never match again.
    entries.retain(|entry| Path::new(&entry.admin).is_dir());
    if entries.len() > KEPT {
        entries.drain(..entries.len() - KEPT);
    }
    write_ledger(file, &entries)
}

fn token() -> Result<String, Fault> {
    let mut raw = [0u8; 16];
    crate::sys::random(&mut raw).map_err(|error| Fault::new("io", error.to_string()))?;
    Ok(crate::hex(&raw))
}

/// Writes down that `owner` (of `kind`) made the worktree at `path` just now: its token into its git dir and the
/// ledger. Refused unless `path` is a registered linked worktree.
pub async fn mark(
    git: &Git,
    file: &Path,
    path: &str,
    kind: &str,
    owner: &str,
) -> Result<Entry, Fault> {
    if kind != AUTOMATION_RUN && kind != ORCHESTRATION_WORKER {
        return Err(Fault::new(
            "invalid_params",
            format!("{kind:?} makes no worktree"),
        ));
    }
    let identity = super::removal::identity(git, path).await?;
    let entry = Entry {
        path: identity.path,
        admin: identity.admin,
        token: token()?,
        kind: kind.to_owned(),
        owner: owner.to_owned(),
        created_at: crate::clock::now_ms(),
        released_at: None,
    };
    let file = file.to_owned();
    let written = entry.clone();
    blocking(move || {
        std::fs::write(Path::new(&written.admin).join(MARKER), &written.token)
            .map_err(|error| super::tree::fault(&error, "open", Path::new(&written.admin)))?;
        update(&file, |entries| {
            entries.retain(|entry| entry.admin != written.admin);
            entries.push(written.clone());
        })
    })
    .await??;
    Ok(entry)
}

/// The worker `owner`'s tab was released: its worktrees count as a released worker's from now.
pub fn release(file: &Path, kind: &str, owner: &str, now: u64) -> Result<(), Fault> {
    update(file, |entries| {
        for entry in entries.iter_mut().filter(|entry| {
            entry.kind == kind && entry.owner == owner && entry.released_at.is_none()
        }) {
            entry.released_at = Some(now);
        }
    })
}

/// The ledger's entry for the worktree whose own git dir is `admin`, only while that git dir still holds the entry's
/// token: the very checkout the maker made.
pub fn maker_of(entries: &[Entry], admin: &str) -> Option<Entry> {
    let held = std::fs::read_to_string(Path::new(admin).join(MARKER)).ok()?;
    entries
        .iter()
        .find(|entry| entry.admin == admin && entry.token == held.trim())
        .cloned()
}

/// The ledger, read for one plan; an unreadable one is empty, so nothing counts as anyone's.
pub fn ledger(file: Option<&str>) -> Vec<Entry> {
    file.map(PathBuf::from)
        .and_then(|file| read_ledger(&file).ok())
        .unwrap_or_default()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MarkParams {
    git: Runner,
    file: String,
    path: String,
    kind: String,
    owner: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReleaseParams {
    file: String,
    kind: String,
    owner: String,
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("disk.provenanceMark", |call| Box::pin(mark_call(call)));
    registry.add("disk.provenanceRelease", |call| {
        Box::pin(async move {
            let params: ReleaseParams = call.params()?;
            let now = crate::clock::now_ms();
            blocking(move || release(Path::new(&params.file), &params.kind, &params.owner, now))
                .await??;
            Reply::json(&())
        })
    });
}

async fn mark_call(call: Call) -> Result<Reply, Fault> {
    let params: MarkParams = call.params()?;
    let git = Git::new(params.git, call.scope.clone());
    Reply::json(
        &mark(
            &git,
            Path::new(&params.file),
            &params.path,
            &params.kind,
            &params.owner,
        )
        .await?,
    )
}
