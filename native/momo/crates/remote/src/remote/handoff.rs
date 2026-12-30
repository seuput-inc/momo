//! A session a paired computer hands to this one (the receiving side of `hand_off` in
//! `agentctl/src/sessions/ipc/lifecycle.rs`; the sending side's record is `sessions::deleted`). One transfer per id the sender
//! made, kept in `<userData>/session-handoffs-in.json` (0600) so that every step answers the same after a crash:
//!
//! - `remote.handoff.put` stores one part of the journal, of a file of its artifacts folder, or of a picture blob it
//!   names, under `<userData>/handoff-in/<id>/`. The first part records the transfer `staged`.
//! - `remote.handoff.commit` lands it: the journal's header names this computer's folder (as stock
//!   `SessionManager.moveTo` rewrites `cwd`), the blobs join stock's blob store, the transfer is recorded `committing`
//!   with its target, the artifacts folder moves beside the target, and the journal is renamed into place last, so
//!   the session exists here exactly when its file does. Then `done`.
//! - `remote.handoff.abort` is the sender asking who owns the session: a committed transfer answers `moved` with its
//!   path; anything else is recorded `aborted` before the answer, and every later part or commit of that id is
//!   refused, so a commit that was still on its way can never land after the sender took the session back.
//!
//! Every step of every transfer runs under one lock, so a commit and an abort of the same id never interleave. A
//! `committing` transfer a crash left behind is resolved by whether its target exists, at the next start and before
//! this computer moves or deletes a session file (`recover`). Orca has no counterpart: its
//! hand-over (`bots-take-over.ts:62-68`) only removes the chat it opened when the bot refuses, which is the rule kept
//! here: a refused transfer leaves nothing behind on either side.

use momo_base::handle;
use momo_base::relock::Relock;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::disk::tree::write_atomic_if;
use crate::git::parse::remote_web_base;
use crate::git::run::Git;
use crate::run::Runner;
use crate::server::{Fault, Registry, Reply};

const RECORD: &str = "session-handoffs-in.json";
const STAGING: &str = "handoff-in";
/// One file of a transfer at most (a journal, an artifact, a blob).
const MAX_FILE_BYTES: u64 = 1 << 30;
/// Folders a sender's project is looked for in, at most.
const MAX_CANDIDATES: usize = 256;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum State {
    Staged,
    /// The journal is being renamed to `target` from `temp`; the artifacts may already be beside `target`.
    Committing {
        target: String,
        temp: String,
    },
    Done {
        path: String,
    },
    Aborted,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Transfer {
    /// The device that sent it: only it may commit or abort it.
    from: String,
    state: State,
}

struct Record {
    file: PathBuf,
    transfers: BTreeMap<String, Transfer>,
}

impl Record {
    /// A damaged record is refused, never read as empty: it holds the aborted ids a late commit must not pass.
    fn load(user_data: &Path) -> Result<Record, Fault> {
        let file = user_data.join(RECORD);
        let transfers = match fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
                Fault::new(
                    "handoff_record",
                    format!("The record of sessions handed to this computer is damaged: {error}"),
                )
            })?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => return Err(io_fault(&error, &file)),
        };
        Ok(Record { file, transfers })
    }

    fn set(&mut self, id: &str, from: &str, state: State) {
        self.transfers.insert(
            id.to_owned(),
            Transfer {
                from: from.to_owned(),
                state,
            },
        );
    }

    /// Records the journal in place at `path` as landed, after this computer's old tombstone of the path (it handed
    /// the session away from there once) is gone from the disk too. Until both are saved the record says `committing`,
    /// so the next start forgets the tombstone again: with `done`, one that came back would hide the session, and the
    /// file would pass for the copy it once left.
    fn land(&mut self, id: &str, from: &str, path: &str) -> Result<(), Fault> {
        crate::hooks::clear_deleted(path)?;
        self.set(id, from, State::Done { path: path.into() });
        self.save()
    }

    /// Keep every terminal decision: a sender can reconnect after arbitrarily many other transfers.
    fn save(&self) -> Result<(), Fault> {
        let bytes = serde_json::to_vec(&self.transfers).map_err(Fault::internal)?;
        write_atomic_if(&self.file, &bytes, Some(0o600), 0o700, &|| true).map(|_| ())
    }
}

static LOCK: LazyLock<Mutex<()>> = LazyLock::new(Mutex::default);

fn lock() -> MutexGuard<'static, ()> {
    LOCK.relock()
}

fn io_fault(error: &std::io::Error, path: &Path) -> Fault {
    Fault::new("handoff_io", format!("{}: {error}", path.display()))
}

fn unknown() -> Fault {
    Fault::new(
        "handoff_unknown",
        "This computer has no such hand-over from that computer",
    )
}

fn aborted() -> Fault {
    Fault::new("handoff_aborted", "This hand-over was called off")
}

pub(super) fn valid_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn staging(user_data: &Path, id: &str) -> PathBuf {
    user_data.join(STAGING).join(id)
}

/// Where a part lands in the staging folder: the journal, a file of the artifacts folder by its relative path, or a
/// blob by its SHA-256. Anything else (an absolute path, `..`, a separator of another system) is refused.
fn staged_path(rel: &str) -> Result<PathBuf, Fault> {
    let invalid = || Fault::new("invalid_params", format!("Not a part of a session: {rel}"));
    if rel == "session.jsonl" {
        return Ok(PathBuf::from(rel));
    }
    if let Some(hash) = rel.strip_prefix("blobs/") {
        let hex = hash.len() == 64
            && hash
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c));
        return if hex {
            Ok(Path::new("blobs").join(hash))
        } else {
            Err(invalid())
        };
    }
    let rest = rel.strip_prefix("artifacts/").ok_or_else(invalid)?;
    let mut path = PathBuf::from("artifacts");
    for part in rest.split('/') {
        let plain = !part.is_empty()
            && part != "."
            && part != ".."
            && !part.contains(['\\', ':', '\0'])
            && matches!(
                Path::new(part).components().next(),
                Some(Component::Normal(_))
            );
        if !plain {
            return Err(invalid());
        }
        path.push(part);
    }
    Ok(path)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Of {
    pub user_data: PathBuf,
    /// The sending device, as this computer's link authenticated it.
    pub from: String,
    pub id: String,
}

impl Of {
    fn check(&self) -> Result<(), Fault> {
        if valid_id(&self.id) && !self.from.is_empty() && self.user_data.is_absolute() {
            Ok(())
        } else {
            Err(Fault::new(
                "invalid_params",
                "A hand-over needs its id and its sender",
            ))
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Put {
    #[serde(flatten)]
    pub of: Of,
    pub rel: String,
    pub offset: u64,
}

pub fn put(put: &Put, bytes: &[u8]) -> Result<Value, Fault> {
    let Put { of, rel, offset } = put;
    of.check()?;
    let target = staging(&of.user_data, &of.id).join(staged_path(rel)?);
    let _lock = lock();
    let mut record = Record::load(&of.user_data)?;
    match record.transfers.get(&of.id) {
        Some(transfer) if transfer.from != of.from => return Err(unknown()),
        Some(Transfer {
            state: State::Aborted,
            ..
        }) => return Err(aborted()),
        Some(Transfer {
            state: State::Staged,
            ..
        }) => {}
        // A part sent again after the commit landed (its answer was lost): already here.
        Some(_) => return Ok(json!({ "received": offset + bytes.len() as u64 })),
        None => {
            record.set(&of.id, &of.from, State::Staged);
            record.save()?;
        }
    }
    let end = offset.saturating_add(bytes.len() as u64);
    if end > MAX_FILE_BYTES {
        return Err(Fault::new(
            "file_too_large",
            "A file of this session is too large to hand over",
        ));
    }
    if let Some(dir) = target.parent() {
        fs::create_dir_all(dir).map_err(|error| io_fault(&error, dir))?;
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&target)
        .map_err(|error| io_fault(&error, &target))?;
    let had = file
        .metadata()
        .map_err(|error| io_fault(&error, &target))?
        .len();
    // A part sent again lands where it did; one past the end means a part went missing.
    if *offset > had {
        return Err(Fault::new(
            "invalid_params",
            "A part of the session arrived out of order",
        ));
    }
    file.set_len(*offset)
        .map_err(|error| io_fault(&error, &target))?;
    file.seek(SeekFrom::Start(*offset))
        .map_err(|error| io_fault(&error, &target))?;
    file.write_all(bytes)
        .map_err(|error| io_fault(&error, &target))?;
    Ok(json!({ "received": end }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Commit {
    #[serde(flatten)]
    pub of: Of,
    /// The journal's name on the sender (`<time>_<session id>.jsonl`), kept here.
    pub file_name: String,
    /// This computer's folder for the session's project (`remote.handoff.folder`).
    pub cwd: String,
    /// Stock's session folder for `cwd` (`SessionManager.getDefaultSessionDir`) and its blob store (`getBlobsDir`).
    pub session_dir: PathBuf,
    pub blobs_dir: PathBuf,
}

impl Commit {
    /// Where the journal lands. Refused when the names the sender gave are not ones stock would use.
    pub fn target(&self) -> Result<PathBuf, Fault> {
        let name = &self.file_name;
        let plain_name = name.ends_with(".jsonl")
            && !name.starts_with('.')
            && !name.contains(['/', '\\', ':', '\0']);
        if !plain_name
            || !self.session_dir.is_absolute()
            || !self.blobs_dir.is_absolute()
            || !Path::new(&self.cwd).is_absolute()
        {
            return Err(Fault::new(
                "invalid_params",
                "A hand-over needs a session file name and absolute folders",
            ));
        }
        Ok(self.session_dir.join(name))
    }
}

/// The artifacts folder stock keeps beside a journal: its path without `.jsonl` (`deleteSessionWithArtifacts`).
fn artifacts_of(target: &Path) -> PathBuf {
    target.with_extension("")
}

/// The journal with its header's `cwd` set to `cwd`, as stock's `SessionManager.moveTo` sets `#header.cwd`; every other
/// line, the title slot stock keeps first at its fixed size among them, stays byte for byte. Refused when no session
/// header follows that slot, or the header names another session than its file (`<time>_<id>.jsonl`, or the fake
/// omp's `<id>.jsonl`).
fn with_cwd(journal: &[u8], cwd: &str, file_name: &str) -> Result<Vec<u8>, Fault> {
    let corrupt = |why: &str| {
        Fault::new(
            "handoff_corrupt",
            format!("The handed session is not whole: {why}"),
        )
    };
    let mut start = 0;
    loop {
        let end = journal[start..]
            .iter()
            .position(|&byte| byte == b'\n')
            .map_or(journal.len(), |at| start + at);
        let mut entry: Value =
            serde_json::from_slice(&journal[start..end]).map_err(|_| corrupt("no header"))?;
        match entry.get("type").and_then(Value::as_str) {
            Some("title") if start == 0 && end < journal.len() => {
                start = end + 1;
                continue;
            }
            Some("session") => {}
            _ => return Err(corrupt("no header")),
        }
        if let Some(id) = entry.get("id").and_then(Value::as_str)
            && !file_name.ends_with(&format!("_{id}.jsonl"))
            && file_name != format!("{id}.jsonl")
        {
            return Err(corrupt("its file names another session"));
        }
        entry["cwd"] = json!(cwd);
        let mut out = journal[..start].to_vec();
        out.extend(serde_json::to_vec(&entry).map_err(Fault::internal)?);
        out.extend_from_slice(&journal[end..]);
        return Ok(out);
    }
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let dest = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else {
            fs::copy(entry.path(), &dest)?;
        }
    }
    Ok(())
}

/// A folder moved; across volumes (the profile and `~/.omp` on different disks) copied, then removed.
fn move_dir(from: &Path, to: &Path) -> Result<(), Fault> {
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_dir(from, to).map_err(|error| io_fault(&error, to))?;
    fs::remove_dir_all(from).map_err(|error| io_fault(&error, from))
}

/// Undoes a commit that did not reach its rename: the temp journal goes, and the artifacts go back to the staging
/// folder (or away, when the transfer is called off).
fn unwind(staged: &Path, target: &Path, temp: &Path, keep: bool) -> Result<(), Fault> {
    match fs::remove_file(temp) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(io_fault(&error, temp));
        }
        _ => {}
    }
    let moved = artifacts_of(target);
    if moved.is_dir() {
        let back = staged.join("artifacts");
        if keep && !back.exists() {
            move_dir(&moved, &back)?;
        } else {
            fs::remove_dir_all(&moved).map_err(|error| io_fault(&error, &moved))?;
        }
    }
    Ok(())
}

/// A `committing` transfer: done when its journal is in place, else unwound to `staged` (or away, `keep` false).
/// Returns the session's path when it landed.
fn resolve(
    record: &mut Record,
    of: &Of,
    target: &str,
    temp: &str,
    keep: bool,
) -> Result<Option<String>, Fault> {
    if Path::new(target).is_file() {
        // The journal in place is what decides; a landing not recorded now says `committing` and resolves the same.
        let _ = record.land(&of.id, &of.from, target);
        return Ok(Some(target.to_owned()));
    }
    unwind(
        &staging(&of.user_data, &of.id),
        Path::new(target),
        Path::new(temp),
        keep,
    )?;
    record.set(&of.id, &of.from, State::Staged);
    record.save()?;
    Ok(None)
}

/// Records every transfer whose journal is in place as landed. The file alone says so while the record still reads
/// `committing`, so this runs before the file may move or go: once at the app's start, and before this
/// computer moves, deletes or hands on a session. An error leaves such a transfer `committing`: the caller must then
/// leave the file where it is.
pub fn recover(user_data: &Path) -> Result<(), Fault> {
    let _lock = lock();
    let mut record = match Record::load(user_data) {
        // A damaged record answers no sender, so none takes its session back.
        Err(fault) if fault.code == "handoff_record" => return Ok(()),
        record => record?,
    };
    let landed: Vec<(String, String, String)> = record
        .transfers
        .iter()
        .filter_map(|(id, transfer)| match &transfer.state {
            State::Committing { target, .. } if Path::new(target).is_file() => {
                Some((id.clone(), transfer.from.clone(), target.clone()))
            }
            _ => None,
        })
        .collect();
    // Each is tried: the caller waits for all of them, and a tab may open the ones that are listed again.
    let mut settled = Ok(());
    for (id, from, path) in landed {
        settled = settled.and(record.land(&id, &from, &path));
    }
    settled
}

fn landed(path: &str) -> Value {
    json!({ "sessionPath": path })
}

/// Where the transfer landed already, or `None` when it is staged and may land now. Any other transfer is refused.
fn landed_at(record: &mut Record, of: &Of) -> Result<Option<String>, Fault> {
    let Some(transfer) = record.transfers.get(&of.id).cloned() else {
        return Err(unknown());
    };
    if transfer.from != of.from {
        return Err(unknown());
    }
    match transfer.state {
        State::Aborted => Err(aborted()),
        State::Done { path } => Ok(Some(path)),
        State::Committing { target, temp } => resolve(record, of, &target, &temp, true),
        State::Staged => Ok(None),
    }
}

/// Asked before a file at the target may go to make room: the answer of a transfer that landed already, whose file
/// that is, or `None` when this one may land now. `recover` comes first, for every transfer: a tombstone that came
/// back after a failed save would make another landing's file look like room to make.
pub fn answered(commit: &Commit) -> Result<Option<Value>, Fault> {
    commit.of.check()?;
    recover(&commit.of.user_data)?;
    let _lock = lock();
    let mut record = Record::load(&commit.of.user_data)?;
    Ok(landed_at(&mut record, &commit.of)?.map(|path| landed(&path)))
}

pub fn commit(commit: &Commit) -> Result<Value, Fault> {
    let Commit {
        of,
        file_name,
        cwd,
        session_dir,
        blobs_dir,
    } = commit;
    of.check()?;
    let target = commit.target()?;
    let _lock = lock();
    let mut record = Record::load(&of.user_data)?;
    if let Some(path) = landed_at(&mut record, of)? {
        return Ok(landed(&path));
    }
    let staged = staging(&of.user_data, &of.id);
    let artifacts = artifacts_of(&target);
    if target.exists() || artifacts.exists() {
        return Err(Fault::new(
            "session_exists",
            "This computer already has that session",
        ));
    }
    let journal_file = staged.join("session.jsonl");
    let journal = fs::read(&journal_file).map_err(|_| {
        Fault::new(
            "handoff_incomplete",
            "The session's journal has not arrived",
        )
    })?;
    let journal = with_cwd(&journal, cwd, file_name)?;
    let blobs = staged.join("blobs");
    if blobs.is_dir() {
        for entry in fs::read_dir(&blobs).map_err(|error| io_fault(&error, &blobs))? {
            let entry = entry.map_err(|error| io_fault(&error, &blobs))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let bytes = fs::read(entry.path()).map_err(|error| io_fault(&error, &entry.path()))?;
            if crate::sha256_hex(&bytes) != name {
                return Err(Fault::new(
                    "handoff_corrupt",
                    "A picture of the session arrived damaged",
                ));
            }
            let dest = blobs_dir.join(&name);
            if !dest.exists() {
                write_atomic_if(&dest, &bytes, None, 0o700, &|| true)?;
            }
        }
    }
    let temp = session_dir.join(format!(".{file_name}.{}.handoff", of.id));
    let (target_text, temp_text) = (
        target.to_string_lossy().into_owned(),
        temp.to_string_lossy().into_owned(),
    );
    record.set(
        &of.id,
        &of.from,
        State::Committing {
            target: target_text.clone(),
            temp: temp_text.clone(),
        },
    );
    record.save()?;
    let landing = (|| {
        fs::create_dir_all(session_dir).map_err(|error| io_fault(&error, session_dir))?;
        fs::write(&temp, &journal).map_err(|error| io_fault(&error, &temp))?;
        let staged_artifacts = staged.join("artifacts");
        if staged_artifacts.is_dir() {
            move_dir(&staged_artifacts, &artifacts)?;
        }
        fs::rename(&temp, &target).map_err(|error| io_fault(&error, &target))
    })();
    if let Err(fault) = landing {
        // Nothing of it stays in the session folder; the parts wait for another commit or the abort.
        let _ = resolve(&mut record, of, &target_text, &temp_text, true);
        return Err(fault);
    }
    let _ = record.land(&of.id, &of.from, &target_text);
    let _ = fs::remove_dir_all(&staged);
    Ok(landed(&target_text))
}

pub fn abort(of: &Of) -> Result<Value, Fault> {
    of.check()?;
    let _lock = lock();
    let mut record = Record::load(&of.user_data)?;
    match record.transfers.get(&of.id).cloned() {
        Some(transfer) if transfer.from != of.from => return Err(unknown()),
        Some(Transfer {
            state: State::Done { path },
            ..
        }) => {
            return Ok(json!({ "state": "moved", "sessionPath": path }));
        }
        Some(Transfer {
            state: State::Aborted,
            ..
        }) => return Ok(json!({ "state": "aborted" })),
        Some(Transfer {
            state: State::Committing { target, temp },
            ..
        }) => {
            if let Some(path) = resolve(&mut record, of, &target, &temp, false)? {
                return Ok(json!({ "state": "moved", "sessionPath": path }));
            }
        }
        Some(Transfer {
            state: State::Staged,
            ..
        })
        | None => {}
    }
    // Saved before the answer: once the sender hears `aborted` it runs the session again, and no part or commit of
    // this id may land after that.
    record.set(&of.id, &of.from, State::Aborted);
    record.save()?;
    let _ = fs::remove_dir_all(staging(&of.user_data, &of.id));
    Ok(json!({ "state": "aborted" }))
}

/// `origin`'s web base (`https://host/owner/repo`, lower case), the project's identity across computers.
pub async fn origin_of(git: &Git, cwd: &str) -> Option<String> {
    let output = git
        .capped(cwd, &["config", "--get", "remote.origin.url"], 4096)
        .await
        .ok()
        .filter(|output| output.code == 0 && !output.truncated)?;
    remote_web_base(output.text().trim()).map(|base| base.to_lowercase())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OriginParams {
    git: Runner,
    cwd: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderParams {
    pub git: Runner,
    /// The folder the session works in on the sender.
    pub cwd: String,
    /// The sender's `origin` of that folder (`remote.handoff.origin`); null when it has none.
    pub origin: Option<String>,
    /// This computer's project folders, in the order to try them.
    pub candidates: Vec<String>,
}

/// This computer's folder for the sender's project: the same path when it is a folder here (of the same repository
/// when the sender's has an origin), else the first project folder here whose origin is the same. None: the project
/// is not on this computer, and the hand-over is refused before anything moves.
pub async fn folder(params: FolderParams, git: &Git) -> Option<String> {
    let FolderParams {
        cwd,
        origin,
        candidates,
        ..
    } = params;
    let wanted = origin.map(|origin| origin.to_lowercase());
    let tried = std::iter::once(cwd.clone()).chain(candidates.into_iter().take(MAX_CANDIDATES));
    for candidate in tried {
        if !Path::new(&candidate).is_absolute() || !Path::new(&candidate).is_dir() {
            continue;
        }
        let same = match &wanted {
            None => candidate == cwd,
            Some(wanted) => origin_of(git, &candidate).await.as_deref() == Some(wanted.as_str()),
        };
        if same {
            return Some(candidate);
        }
    }
    None
}

async fn blocking(
    work: impl FnOnce() -> Result<Value, Fault> + Send + 'static,
) -> Result<Reply, Fault> {
    Reply::json(&crate::remotebytes::blocking(work).await??)
}

pub(super) fn register(registry: &mut Registry) {
    handle!(registry, "remote.handoff.put", |call| async move {
        let part: Put = call.params()?;
        let bytes = call.bin.unwrap_or_default();
        blocking(move || put(&part, &bytes)).await
    });
    handle!(registry, "remote.handoff.commit", |call| async move {
        let landing: Commit = call.params()?;
        blocking(move || commit(&landing)).await
    });
    handle!(registry, "remote.handoff.abort", |call| async move {
        let of: Of = call.params()?;
        blocking(move || abort(&of)).await
    });
    handle!(registry, "remote.handoff.origin", |call| async move {
        let OriginParams { git, cwd } = call.params()?;
        let git = Git::new(git, call.scope);
        Reply::json(&json!({ "origin": origin_of(&git, &cwd).await }))
    });
    handle!(registry, "remote.handoff.folder", |call| async move {
        let params: FolderParams = call.params()?;
        let git = Git::new(params.git.clone(), call.scope);
        Reply::json(&json!({ "folder": folder(params, &git).await }))
    });
}

#[cfg(test)]
mod tests;
