//! Persistent receive slots live directly under the native profile, outside
//! upload, room, scratch, cache and bot retention trees. One receipt is the
//! publication boundary. Only Complete makes a payload addressable.
//!
//! Serialize a slot through extraction, cancellation and owner deletion.
//! Admission has its own short lock so two independent transfers cannot
//! promise the same free bytes. Receipts, including partial reservations,
//! survive reopening the profile and do not depend on a particular link.
use super::{
    Command, Offer, Refusal, Reply, Request, Totals, archive, blocking,
    files::{Dir, stamp},
    owner,
};
use crate::{
    disk::{saves, tree},
    ipc::Caller,
    remotebytes::artifact::is_sha256,
};
use momo_base::relock::Relock;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

// Only a live extraction can claim credit for completed writes. The slot lock
// gives it a single owner. Hold this registry across the free-space sample so
// failed output cannot be removed between counting it and sampling the disk.
static EXTRACTING: LazyLock<Mutex<HashMap<PathBuf, Arc<AtomicU64>>>> =
    LazyLock::new(Default::default);

struct Extraction<'a> {
    dir: &'a Path,
    written: Arc<AtomicU64>,
}

impl<'a> Extraction<'a> {
    fn start(dir: &'a Path) -> Self {
        let written = Arc::new(AtomicU64::new(0));
        EXTRACTING
            .relock()
            .insert(dir.to_owned(), Arc::clone(&written));
        Self { dir, written }
    }
}

/// Bytes a live extraction has put down so far.
pub(super) fn extracted(dir: &Path) -> u64 {
    EXTRACTING
        .relock()
        .get(dir)
        .map_or(0, |written| written.load(Ordering::Relaxed))
}

impl Drop for Extraction<'_> {
    fn drop(&mut self) {
        EXTRACTING.relock().remove(self.dir);
    }
}

const FOLDER: &str = "received-attachments";
pub(super) const LOCK: &str = ".lock";
const STATE: &str = "receipt.json";
const ARCHIVE: &str = "incoming.zip";
const PAYLOAD: &str = "payload";
const RECORD_LIMIT: u64 = 64 * 1024;
// A deletion fence needs no valid offer, even when the receipt was corrupt.
const DELETED: &[u8] = br#""deleted""#;

#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    space: fn(&Path) -> Option<(u64, u64)>,
}

/// The key is opaque and local. A peer never supplies a path, a key, or
/// the authenticated sender and destination arguments to Store::receive.
#[derive(Debug, PartialEq, Eq)]
pub struct Received {
    pub key: String,
    pub directory: PathBuf,
    pub totals: Totals,
}

/// Owner inventory includes incomplete and damaged slots. Only a completed
/// transfer has a usable directory. The peer never sees these records.
#[derive(Debug, PartialEq, Eq)]
pub struct StoredItem {
    pub key: String,
    pub status: StoredStatus,
    pub directory: Option<PathBuf>,
    /// Logical bytes actually present, including any uncommitted ZIP tail.
    pub stored_bytes: u64,
    /// Allocated blocks on Unix, file lengths on Windows, as in disk care.
    pub disk_bytes: u64,
    pub reserved_bytes: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum StoredStatus {
    Incoming,
    Extracting,
    Complete,
    Missing,
    CleanupPending,
    Corrupt,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
enum Status {
    Incoming(u64),
    Extracting,
    Complete,
    Cancelled,
    Deleted,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    offer: Offer,
    status: Status,
    /// `archive::contents` of the finished payload, for `Store::repack`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contents: Option<String>,
}

pub(super) fn key(sender: &str, destination: &str, id: &str) -> Result<String, Refusal> {
    if sender.is_empty() || destination.is_empty() || !super::super::handoff::valid_id(id) {
        return Err(Refusal::AccessDenied);
    }
    Ok(crate::sha256_hex(
        &serde_json::to_vec(&(sender, destination, id)).map_err(|_| Refusal::InvalidManifest)?,
    ))
}

fn plain(path: &Path, directory: bool) -> Result<bool, Refusal> {
    match fs::symlink_metadata(path) {
        Ok(m)
            if !crate::fs::disk::linked(&m) && if directory { m.is_dir() } else { m.is_file() } =>
        {
            Ok(true)
        }
        Ok(_) => Err(Refusal::UnsafePath),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn directory(path: &Path) -> Result<Dir, Refusal> {
    if !plain(path, true)? {
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            let mut builder = builder;
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            builder
        };
        if let Err(e) = builder.create(path)
            && e.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
    }
    Dir::open(path)
}

// Control files have fixed names inside private directories. Refuse even
// hard links before writing or truncating a resumed archive.
fn writable(path: &Path) -> Result<File, Refusal> {
    let mut opts = File::options();
    opts.create(true).read(true).write(true).truncate(false);
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(&mut opts, 0x0020_0000);
    let file = opts.open(path)?;
    if stamp(&file)?.directory {
        return Err(Refusal::UnsafePath);
    }
    Ok(file)
}

fn lock(dir: &Path) -> Result<File, Refusal> {
    let file = writable(&dir.join(LOCK))?;
    file.lock()?;
    Ok(file)
}

fn durable(path: &Path, bytes: &[u8]) -> Result<(), crate::server::Fault> {
    // Disk-full retries run after the initiating call has dropped its guards.
    let _guard = Dir::open(path.parent().unwrap())
        .and_then(Dir::for_receipts)
        .map_err(|_| crate::server::Fault::new("io", "Invalid attachment directory"))?;
    tree::write_durable(path, |out| out.write_all(bytes))
}

impl Receipt {
    fn new(offer: &Offer) -> Self {
        Self {
            offer: offer.clone(),
            status: Status::Incoming(0),
            contents: None,
        }
    }

    fn save(&self, dir: &Path) -> Result<(), Refusal> {
        let data = serde_json::to_vec(self).map_err(|_| Refusal::Io)?;
        saves::write_kept_with(&dir.join(STATE), &data, durable).map_err(|_| Refusal::Io)?;
        Ok(())
    }

    fn load(dir: &Path) -> Result<Option<Self>, Refusal> {
        let path = dir.join(STATE);
        if saves::waiting_content(&path).is_some() {
            return Err(Refusal::Io);
        }
        if !plain(&path, false)? {
            return Ok(None);
        }
        let file = Dir::open(dir)?.child(STATE)?;
        if stamp(&file)?.bytes > RECORD_LIMIT {
            return Err(Refusal::Integrity);
        }
        let mut bytes = Vec::new();
        file.take(RECORD_LIMIT + 1).read_to_end(&mut bytes)?;
        Self::parse(&bytes).map(Some)
    }

    fn parse(bytes: &[u8]) -> Result<Self, Refusal> {
        if bytes == DELETED {
            return Err(Refusal::Cancelled);
        }
        let receipt: Self = serde_json::from_slice(bytes).map_err(|_| Refusal::Integrity)?;
        receipt.offer.required_bytes()?;
        receipt.remaining()?;
        Ok(receipt)
    }

    fn remaining(&self) -> Result<u64, Refusal> {
        let received = match self.status {
            Status::Incoming(n) => n,
            Status::Extracting => self.offer.archive_bytes,
            _ => return Ok(0),
        };
        // Free bytes already exclude the committed prefix. Leave room for
        // block rounding, directory entries, the receipt and its replacement.
        if received > self.offer.archive_bytes {
            return Err(Refusal::Integrity);
        }
        let overhead = (self.offer.totals.entries + 8) * 8192;
        self.offer
            .required_bytes()?
            .checked_sub(received)
            .and_then(|n| n.checked_add(overhead))
            .ok_or(Refusal::InvalidManifest)
    }

    fn reserved(&self, dir: &Path, active: &HashMap<PathBuf, Arc<AtomicU64>>) -> u64 {
        let written = if self.status == Status::Extracting {
            active
                .get(dir)
                .map_or(0, |n| n.load(Ordering::Relaxed))
                .min(self.offer.totals.bytes)
        } else {
            0
        };
        self.remaining().unwrap_or_default().saturating_sub(written)
    }

    fn complete(&self) -> Reply {
        Reply::Complete {
            sha256: self.offer.sha256.clone(),
            omitted: self.offer.omitted,
        }
    }
}

fn remove_archive(dir: &Path) -> Result<(), Refusal> {
    let archive = dir.join(ARCHIVE);
    if plain(&archive, false)? {
        fs::remove_file(archive)?
    }
    Ok(())
}

fn remove_payload(dir: &Path) -> Result<(), Refusal> {
    let output = dir.join(PAYLOAD);
    if plain(&output, true)? {
        fs::remove_dir_all(output)?
    }
    Ok(())
}

#[derive(Default)]
struct Usage {
    archive: u64,
    payload: bool,
    bytes: u64,
    disk: u64,
}

// Count what is actually on disk, not the offered total. Never follow a
// link added by the owner, or expose the path of an unfinished extraction.
fn usage(dir: &Path) -> Result<Usage, Refusal> {
    let mut usage = Usage {
        payload: plain(&dir.join(PAYLOAD), true)?,
        ..Usage::default()
    };
    let mut pending = Vec::new();
    if usage.payload {
        pending.push(PAYLOAD.to_owned())
    }
    if plain(&dir.join(ARCHIVE), false)? {
        pending.push(ARCHIVE.to_owned())
    }
    while let Some(path) = pending.pop() {
        let (parent, name) = Dir::open(dir)?.parent(&path)?;
        let file = match parent.child(name) {
            Err(Refusal::Link) => continue,
            result => result?,
        };
        let m = file.metadata()?;
        if m.is_file() {
            usage.bytes = usage.bytes.saturating_add(m.len());
            if path == ARCHIVE {
                usage.archive = m.len()
            }
        } else if m.is_dir() {
            parent.children(name, &file, |child| {
                pending.push(format!("{path}/{child}"));
                Ok(())
            })?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            usage.disk = usage.disk.saturating_add(m.blocks().saturating_mul(512));
        }
        #[cfg(windows)]
        {
            usage.disk = usage.bytes;
        }
    }
    Ok(usage)
}

impl Store {
    /// Where a transfer lives. Also names it among the live extractions.
    pub(super) fn slot(&self, key: &str) -> PathBuf {
        self.root.join(key)
    }

    /// Supply the host's own profile, never a request argument.
    pub fn new(profile: &Path) -> Self {
        Self {
            root: profile.join(FOLDER),
            space: crate::disk::volume_space,
        }
    }

    /// Room for a fixture, whatever the test machine has left.
    #[cfg(test)]
    pub(super) fn roomy(profile: &Path) -> Self {
        Self {
            space: |_| Some((1 << 30, 4 << 30)),
            ..Self::new(&profile.canonicalize().unwrap())
        }
    }

    fn init(&self) -> Result<Dir, Refusal> {
        let _profile = Dir::open(self.root.parent().ok_or(Refusal::UnsafePath)?)?;
        directory(&self.root)
    }

    fn records(
        &self,
        mut visit: impl FnMut(String, Result<Receipt, StoredStatus>),
    ) -> Result<(), Refusal> {
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !is_sha256(&name) {
                continue;
            }
            let path = entry.path();
            let Ok(_guard) = Dir::open(&path) else {
                continue;
            };
            // Do not let one damaged slot suppress the rest of the inventory
            // or reserve space for an offer we can no longer resume.
            let record = match Receipt::load(&path) {
                Ok(Some(r)) if !matches!(r.status, Status::Deleted | Status::Cancelled) => Ok(r),
                Ok(Some(_)) | Err(Refusal::Cancelled) => {
                    // A crash or a file held open can interrupt owner cleanup
                    // after the fence. Keep those leftovers visible for retry.
                    if matches!(plain(&path.join(ARCHIVE), false), Ok(false))
                        && matches!(plain(&path.join(PAYLOAD), true), Ok(false))
                    {
                        continue;
                    }
                    Err(StoredStatus::CleanupPending)
                }
                _ => Err(StoredStatus::Corrupt),
            };
            visit(name, record);
        }
        Ok(())
    }

    fn capacity(&self, mine: &str, receipt: &Receipt) -> Result<(), Refusal> {
        let active = EXTRACTING.relock();
        let mut reserved = 0u64;
        self.records(|key, other| {
            if key != mine {
                // A pending disk-full save is not yet published. Still charge
                // its reservation until the durable write catches up.
                let dir = self.root.join(key);
                let other = other.ok().or_else(|| {
                    let bytes = saves::waiting_content(&dir.join(STATE))?;
                    Receipt::parse(&bytes).ok()
                });
                if let Some(other) = other {
                    reserved = reserved.saturating_add(other.reserved(&dir, &active));
                }
            }
        })?;
        let volume = (self.space)(&self.root).ok_or(Refusal::SpaceUnknown)?;
        super::check_space(volume, reserved, receipt.remaining()?)
    }

    pub async fn receive(
        &self,
        sender: &str,
        destination: &str,
        request: Request,
    ) -> Result<Reply, Refusal> {
        let key = key(sender, destination, &request.id)?;
        let store = self.clone();
        blocking(move || store.apply(&key, request, lock)).await
    }

    fn apply(
        &self,
        key: &str,
        request: Request,
        admit: impl FnOnce(&Path) -> Result<File, Refusal>,
    ) -> Result<Reply, Refusal> {
        request.validate()?;
        let _root = self.init()?;
        let dir = self.root.join(key);
        // Begin holds admission from before mkdir through the first receipt.
        // Cancel must wait for that receipt before checking the slot, or it
        // can mistake a new transfer for an abandoned, empty directory.
        let admission = if matches!(
            request.command,
            Command::Begin { .. } | Command::Resume { .. } | Command::Cancel
        ) {
            Some(admit(&self.root)?)
        } else {
            None
        };
        if !plain(&dir, true)? {
            let Command::Begin { offer } = &request.command else {
                return Err(Refusal::RestartRequired);
            };
            let receipt = Receipt::new(offer);
            self.capacity(key, &receipt)?;
            let _guard = directory(&dir)?.for_receipts()?;
            let _slot = lock(&dir)?;
            receipt.save(&dir)?;
            return Ok(Reply::Ready { received: 0 });
        }
        if matches!(request.command, Command::Cancel) {
            // Don't stall unrelated offers while waiting for a busy slot.
            drop(admission);
        }
        let _guard = directory(&dir)?.for_receipts()?;
        let _slot = lock(&dir)?;
        let Some(mut receipt) = Receipt::load(&dir)? else {
            // A crash between mkdir and the first receipt leaves a slot
            // without an owner. Never open or adopt any existing payload.
            let Command::Begin { offer } = &request.command else {
                return Err(Refusal::RestartRequired);
            };
            if plain(&dir.join(ARCHIVE), false)? || plain(&dir.join(PAYLOAD), true)? {
                return Err(Refusal::Integrity);
            }
            let receipt = Receipt::new(offer);
            self.capacity(key, &receipt)?;
            receipt.save(&dir)?;
            return Ok(Reply::Ready { received: 0 });
        };
        if let Command::Begin { offer } | Command::Resume { offer } = &request.command
            && *offer != receipt.offer
        {
            return Err(Refusal::Integrity);
        }
        let received = match receipt.status {
            Status::Incoming(n) => n,
            Status::Extracting => {
                // Crash before the publication record. Only this state owns
                // an unfinished output tree, never infer ownership by name.
                remove_payload(&dir)?;
                receipt.offer.archive_bytes
            }
            Status::Complete => {
                // The owner moved the folder away. The sender may give it a new copy, never this one.
                if !plain(&dir.join(PAYLOAD), true)? {
                    return Err(Refusal::RestartRequired);
                }
                Dir::open(&dir.join(PAYLOAD))?;
                // A crash after publication can leave only the redundant ZIP.
                remove_archive(&dir)?;
                return Ok(receipt.complete());
            }
            Status::Cancelled => {
                remove_archive(&dir)?;
                return Ok(Reply::Cancelled);
            }
            Status::Deleted => return Err(Refusal::Cancelled),
        };
        if matches!(request.command, Command::Cancel) {
            receipt.status = Status::Cancelled;
            receipt.save(&dir)?;
            remove_archive(&dir)?;
            return Ok(Reply::Cancelled);
        }
        let path = dir.join(ARCHIVE);
        if received > 0 && !plain(&path, false)? {
            return Err(Refusal::RestartRequired);
        }
        let mut file = writable(&path)?;
        let len = file.metadata()?.len();
        if received > receipt.offer.archive_bytes || len < received {
            return Err(Refusal::RestartRequired);
        }
        // Drop the unacknowledged tail of a write interrupted before journal commit.
        if len > received {
            file.set_len(received)?
        }
        match &request.command {
            Command::Begin { .. } | Command::Resume { .. } => {
                self.capacity(key, &receipt)?;
                Ok(Reply::Ready { received })
            }
            Command::Part { offset, .. } => {
                if *offset > received {
                    return Err(Refusal::OutOfOrder { expected: received });
                }
                let data = request.part_bytes(&receipt.offer, *offset)?;
                let end = *offset + data.len() as u64;
                file.seek(SeekFrom::Start(*offset))?;
                if *offset < received {
                    if end > received {
                        return Err(Refusal::OutOfOrder { expected: received });
                    }
                    let mut old = vec![0; data.len()];
                    file.read_exact(&mut old)?;
                    if old != data {
                        return Err(Refusal::Integrity);
                    }
                    return Ok(Reply::Ready { received });
                }
                file.write_all(&data)?;
                file.sync_data()?;
                receipt.status = Status::Incoming(end);
                receipt.save(&dir)?;
                Ok(Reply::Ready { received: end })
            }
            Command::Finish => {
                if received != receipt.offer.archive_bytes {
                    return Err(Refusal::OutOfOrder { expected: received });
                }
                let staging = dir.join(PAYLOAD);
                if plain(&staging, true)? {
                    return Err(Refusal::UnsafePath);
                }
                self.capacity(key, &receipt)?;
                receipt.status = Status::Extracting;
                receipt.save(&dir)?;
                fs::create_dir(&staging)?;
                let progress = Extraction::start(&dir);
                match archive::extract(file, &receipt.offer, &staging, &progress.written) {
                    Ok(contents) => receipt.contents = Some(contents),
                    Err(e) => {
                        drop(progress);
                        fs::remove_dir_all(staging)?;
                        return Err(e);
                    }
                }
                receipt.status = Status::Complete;
                receipt.save(&dir)?;
                remove_archive(&dir)?;
                Ok(receipt.complete())
            }
            Command::Cancel => unreachable!(),
        }
    }

    pub async fn list(&self, caller: &Caller) -> Result<Vec<StoredItem>, Refusal> {
        owner(caller)?;
        let store = self.clone();
        blocking(move || {
            let _root = store.init()?;
            let mut results = Vec::new();
            store.records(|key, receipt| {
                let dir = store.root.join(&key);
                let usage = usage(&dir);
                let status = match (&receipt, &usage) {
                    (Err(StoredStatus::CleanupPending), _) => StoredStatus::CleanupPending,
                    (Ok(r), Ok(u)) => match r.status {
                        Status::Incoming(n) if u.archive >= n => StoredStatus::Incoming,
                        Status::Extracting if u.archive == r.offer.archive_bytes => {
                            StoredStatus::Extracting
                        }
                        Status::Complete if u.payload => StoredStatus::Complete,
                        _ => StoredStatus::Missing,
                    },
                    _ => StoredStatus::Corrupt,
                };
                let usage = usage.unwrap_or_default();
                results.push(StoredItem {
                    key,
                    directory: (status == StoredStatus::Complete).then(|| dir.join(PAYLOAD)),
                    status,
                    stored_bytes: usage.bytes,
                    disk_bytes: usage.disk,
                    reserved_bytes: receipt
                        .ok()
                        .map(|r| r.reserved(&dir, &EXTRACTING.relock()))
                        .unwrap_or_default(),
                });
            })?;
            Ok(results)
        })
        .await
    }

    /// Resolve only a completed receipt for the authenticated message scope.
    pub async fn delivered(
        &self,
        sender: &str,
        destination: &str,
        id: &str,
    ) -> Result<Received, Refusal> {
        let key = key(sender, destination, id)?;
        let dir = self.root.join(&key);
        blocking(move || {
            let _guard = Dir::open(&dir)?.for_receipts()?;
            let _slot = lock(&dir)?;
            let receipt = Receipt::load(&dir)?.ok_or(Refusal::RestartRequired)?;
            if receipt.status != Status::Complete {
                return Err(Refusal::RestartRequired);
            }
            let directory = dir.join(PAYLOAD);
            Dir::open(&directory)?;
            Ok(Received {
                key,
                directory,
                totals: receipt.offer.totals,
            })
        })
        .await
    }

    /// A finished copy as the source of another transfer, for the group that keeps it. It holds what
    /// the first sender sent, secrets a person approved included, and the first count of what was
    /// left out. A file changed, added or missing since refuses it. This approves nothing: the
    /// caller hands it only to those the first send was for, which `destination` names.
    pub async fn repack(
        &self,
        sender: &str,
        destination: &str,
        id: &str,
    ) -> Result<super::Packed, Refusal> {
        let dir = self.root.join(key(sender, destination, id)?);
        blocking(move || {
            let receipt = {
                let _guard = Dir::open(&dir)?.for_receipts()?;
                let _slot = lock(&dir)?;
                Receipt::load(&dir)?.ok_or(Refusal::RestartRequired)?
            };
            let (Status::Complete, Some(contents)) = (&receipt.status, &receipt.contents) else {
                return Err(Refusal::RestartRequired);
            };
            archive::repack(&dir.join(PAYLOAD), &receipt.offer, contents)
        })
        .await
    }

    /// Whether `directory`, as an earlier Complete named it, is still a finished copy of this store.
    /// A path from anywhere else is simply not one.
    pub async fn holds(&self, directory: &Path) -> bool {
        let Some(dir) = directory.parent().filter(|dir| {
            directory.file_name().is_some_and(|name| name == PAYLOAD)
                && dir.parent() == Some(&self.root)
                && dir
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(is_sha256)
        }) else {
            return false;
        };
        let dir = dir.to_owned();
        blocking(move || {
            let _guard = Dir::open(&dir)?;
            let complete =
                Receipt::load(&dir)?.is_some_and(|receipt| receipt.status == Status::Complete);
            Ok(complete && plain(&dir.join(PAYLOAD), true)?)
        })
        .await
        .unwrap_or(false)
    }

    pub async fn delete(&self, caller: &Caller, key: &str) -> Result<(), Refusal> {
        owner(caller)?;
        if !is_sha256(key) {
            return Err(Refusal::UnsafePath);
        }
        let dir = self.root.join(key);
        blocking(move || {
            let _guard = Dir::open(&dir)?.for_receipts()?;
            let _slot = lock(&dir)?;
            // Persist the fence before discarding any bytes. Replacing the
            // receipt also supersedes any pending disk-full retry for it.
            let state = dir.join(STATE);
            plain(&state, false)?;
            saves::write_kept_with(&state, DELETED, durable).map_err(|_| Refusal::Io)?;
            remove_archive(&dir)?;
            remove_payload(&dir)
        })
        .await
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
