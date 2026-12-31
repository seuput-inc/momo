//! `POST /upload`: a file from the phone (a photo, an attachment) lands on the host so an agent can read it (unit 8b;
//! was `src/main/web/uploads.ts`). Stored at `<userData>/web-uploads/<deviceId>/<uuid>/<name>` (dirs 0700, files
//! 0600). Expiry requires 24 hours and proof that every owner was deleted. Revoking a device deletes its folder. A file of any size is taken while
//! the disk has room for it ([`allowance`]): it is written as it arrives ([`Draft`]) and never held in memory. The
//! upload counts as the day's use while the file still exists, so the share needs no ledger and survives a restart. A
//! picture a call names (`take`) is read and deleted at once.
//!
//! One store per `userData` per core process (`open`): the edge's `POST /upload` and main's requests change the same
//! object. Methods (`register`): `web.uploads.store` (+ `bin`), `web.uploads.take` (answers with `bin`),
//! `web.uploads.sweep`, `web.uploads.removeDevice`, `web.uploads.missing` (which of the files a prompt names are gone),
//! and `web.uploads.receive` (the body of a `POST /upload`, as `bin`; what the edge's `Uploads::receive` does, for the
//! parity tests). A refusal is the fault `upload_<status>`.

mod retention;
pub use retention::{Removed, owner};

use momo_base::relock::Relock;
use std::collections::HashMap;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http_body_util::BodyExt as _;
use hyper::HeaderMap;
use hyper::Request;
use hyper::body::{Body, Bytes, Incoming};
use hyper::header::{CONTENT_LENGTH, CONTENT_TYPE};
use memchr::memmem;
use serde::Deserialize;
use serde_json::json;

use super::deps::{BoxFuture, Upload, UploadFailure, Uploads};
use super::now_ms;
use crate::server::{Call, Fault, Registry, Reply};

/// No cap of its own: the disk's room decides.
const UNCAPPED: u64 = i64::MAX as u64;
/// What devices may send of a day although the disk is down to what it keeps for everything else.
const SMALL_BYTES: u64 = 200 * 1024 * 1024;
/// A picture a call names is read into memory whole.
const PICTURE_MAX_BYTES: u64 = 64 * 1024 * 1024;
pub const TTL_MS: i64 = 24 * 60 * 60 * 1000;
/// Upload bodies read at once, every device together. One past it is refused 503 before anything is read.
pub const BODIES_MAX: usize = 8;
/// A body that sends nothing for this long is given up (408): a phone that lost its link mid-upload would otherwise
/// hold its slot and its share of the day until the socket died.
pub const BODY_IDLE_MS: u64 = 60_000;
/// Multipart framing around the file: a request may be a little over the file limit.
const MULTIPART_OVERHEAD_BYTES: u64 = 64 * 1024;
/// Blanks a form may put between a delimiter and its line break; a browser puts none.
const DELIMITER_BLANKS_MAX: usize = 1024;
/// A body's bytes are written to the file this many at a time.
const WRITE_BYTES: usize = 1024 * 1024;
/// A file still arriving, in its upload's folder; `safe_name` never gives a name that starts with a dot.
const PARTIAL: &str = ".partial";
/// The folder of files attached to this computer's own tabs with no path here (ipc.ts FS_UPLOAD_TO_HOST).
pub const LOCAL_DEVICE: &str = "this-computer";
const FOLDER: &str = "web-uploads";

/// The caps; a test lowers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub file_max: u64,
    pub daily_max: u64,
    pub ttl_ms: i64,
    pub bodies_max: usize,
    pub idle_ms: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            file_max: UNCAPPED,
            daily_max: UNCAPPED,
            ttl_ms: TTL_MS,
            bodies_max: BODIES_MAX,
            idle_ms: BODY_IDLE_MS,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LimitParams {
    file_max_bytes: Option<u64>,
    daily_max_bytes: Option<u64>,
    ttl_ms: Option<i64>,
}

impl LimitParams {
    fn limits(&self) -> Limits {
        let default = Limits::default();
        Limits {
            file_max: self.file_max_bytes.unwrap_or(default.file_max),
            daily_max: self.daily_max_bytes.unwrap_or(default.daily_max),
            ttl_ms: self.ttl_ms.unwrap_or(default.ttl_ms),
            ..default
        }
    }
}

fn refuse(status: u16, message: &str) -> UploadFailure {
    UploadFailure {
        status,
        message: message.to_owned(),
    }
}

fn no_space() -> UploadFailure {
    refuse(507, "not enough free disk space")
}

fn io_failure(error: &io::Error) -> UploadFailure {
    if matches!(
        error.kind(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
    ) {
        return no_space();
    }
    eprintln!("momo-core: an upload failed: {error}");
    refuse(500, "internal")
}

/// The disk as a reservation sees it.
#[derive(Clone, Copy)]
struct Disk {
    free: u64,
    total: u64,
    /// What this device's uploads in flight, and those of every other device, hold and have not written yet: `free`
    /// still counts it.
    own: u64,
    others: u64,
}

/// How much more one device may hold on the disk when `mine` bytes are its own, on it or on their way: half of what is
/// left once the volume keeps a hundredth of itself (512 MiB to 2 GiB) for everything else, so no paired device can
/// fill the disk. What any device's upload in flight holds is gone already, so several devices at once cannot either.
/// A small attachment still goes through on a nearly full disk, at most [`SMALL_BYTES`] of them at once and never the
/// last half of what is left.
fn allowance(disk: Disk, mine: u64) -> u64 {
    let keep = (disk.total / 100).clamp(512 * 1024 * 1024, 2 * 1024 * 1024 * 1024);
    let left = disk
        .free
        .saturating_sub(disk.own.saturating_add(disk.others));
    let half = left.saturating_sub(keep).saturating_add(mine) / 2;
    let small = SMALL_BYTES
        .saturating_sub(mine.saturating_add(disk.others))
        .min(left / 2);
    half.saturating_sub(mine).max(small)
}

/// The error code a refusal's page or paired computer shows (`IpcErrorCode`).
pub fn error_code(status: u16) -> Option<&'static str> {
    match status {
        413 => Some("file_too_large"),
        429 => Some("upload_refused"),
        507 => Some("disk_full"),
        _ => None,
    }
}

/// What uploads in flight hold of the disk and of their device's day, and how much of it is written already.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Held {
    bytes: u64,
    written: u64,
}

struct Inner {
    root: PathBuf,
    /// By device, so parallel requests cannot together pass the daily cap, nor every device's together the disk.
    pending: Mutex<HashMap<String, Held>>,
    /// An attachment is registered for a turn or claimed under the same lock as expiry.
    retention: Mutex<()>,
    /// The free and total bytes of the volume a path is on.
    volume: fn(&Path) -> Option<(u64, u64)>,
    /// Counts the reservations given back: a reservation whose file landed while another request read the folder is
    /// counted by neither the folder it read nor the pending bytes it then sees, so that request reads again.
    released: AtomicU64,
    /// Bodies being read now (`Limits::bodies_max`).
    bodies: AtomicUsize,
}

#[derive(Clone)]
pub struct UploadStore {
    inner: Arc<Inner>,
}

static STORES: LazyLock<Mutex<HashMap<PathBuf, Arc<UploadStore>>>> = LazyLock::new(Mutex::default);

fn stores() -> MutexGuard<'static, HashMap<PathBuf, Arc<UploadStore>>> {
    STORES.relock()
}

/// Where the uploads of this `userData` are.
pub fn folder(user_data: &Path) -> PathBuf {
    resolve(&user_data.join(FOLDER))
}

/// The one store of this `userData` in the process.
pub fn open(user_data: &Path) -> Arc<UploadStore> {
    let root = folder(user_data);
    Arc::clone(stores().entry(root.clone()).or_insert_with(|| {
        Arc::new(UploadStore {
            inner: Arc::new(Inner {
                root,
                volume: crate::disk::volume_space,
                pending: Mutex::default(),
                retention: Mutex::default(),
                released: AtomicU64::new(0),
                bodies: AtomicUsize::new(0),
            }),
        })
    }))
}

/// `path.resolve`: against the working folder when relative, `.` and `..` folded away without touching the disk.
fn resolve(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                out.push(component);
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if out
                    .components()
                    .next_back()
                    .is_some_and(|last| matches!(last, Component::Normal(_)))
                {
                    out.pop();
                }
            }
        }
    }
    out
}

/// `path.join(base, tail)` for a name from outside: its own separators and `..` count, a leading `/` does not
/// replace the base.
fn join(base: &Path, tail: &str) -> PathBuf {
    let mut joined = base.as_os_str().to_owned();
    joined.push(std::path::MAIN_SEPARATOR_STR);
    joined.push(tail);
    resolve(Path::new(&joined))
}

/// One path segment safe to create: no separators or control characters, no leading dots, not too long.
pub fn safe_name(raw: &str) -> String {
    safe_name_for(raw, cfg!(windows))
}

fn safe_name_for(raw: &str, windows: bool) -> String {
    const MAX_UNITS: usize = 200;
    // Node's path.win32.basename also drops a leading drive on a drive-relative path.
    let raw = match raw.as_bytes() {
        [drive, b':', ..] if windows && drive.is_ascii_alphabetic() => &raw[2..],
        _ => raw,
    };
    let slashed = raw.replace('\\', "/");
    let cleaned: String = slashed
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|ch| !ch.is_control())
        .collect();
    let cleaned = cleaned
        .trim_start_matches('.')
        .trim_matches(super::auth::js_space);
    let units: Vec<u16> = cleaned.encode_utf16().collect();
    let mut name = if units.len() > MAX_UNITS {
        String::from_utf16_lossy(&units[units.len() - MAX_UNITS..])
    } else {
        cleaned.to_owned()
    };
    if windows {
        // A phone or another computer can send a name Win32 cannot create. Check the
        // final segment after shortening, since the cut can expose a device name.
        name = name
            .trim_matches([' ', '.'])
            .replace(['<', '>', ':', '"', '|', '?', '*'], "_");
        let stem = name
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end_matches(' ')
            .to_ascii_lowercase();
        let port = stem
            .strip_prefix("com")
            .or_else(|| stem.strip_prefix("lpt"));
        if matches!(
            stem.as_str(),
            "con" | "prn" | "aux" | "nul" | "conin$" | "conout$" | "clock$"
        ) || port.is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
        {
            if crate::utf16_len(&name) == MAX_UNITS {
                name.remove(0);
            }
            name.insert(0, '_');
        }
    }
    if name.is_empty() {
        "upload".to_owned()
    } else {
        name
    }
}

fn entries(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .map(|read| {
            read.filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// `stat(path).mtimeMs`.
fn mtime_ms(path: &Path) -> Option<f64> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    Some(match modified.duration_since(UNIX_EPOCH) {
        Ok(since) => since.as_secs_f64() * 1000.0,
        Err(before) => -before.duration().as_secs_f64() * 1000.0,
    })
}

/// What a device may still send now, and whether the day's cap or the disk says so.
#[derive(Clone, Copy)]
struct Room {
    bytes: u64,
    disk: bool,
}

impl Room {
    fn refusal(self) -> UploadFailure {
        if self.disk {
            no_space()
        } else {
            refuse(429, "daily upload limit reached")
        }
    }
}

/// What an upload in flight has reserved of its device's day, given back when it ends.
struct Reserved {
    inner: Arc<Inner>,
    device: String,
    held: Held,
}

impl Reserved {
    /// `bytes` more of what is held are in the file, so the disk's free space no longer counts them.
    fn wrote(&mut self, bytes: u64) {
        self.held.written += bytes;
        if let Some(all) = self.inner.pending.relock().get_mut(&self.device) {
            all.written += bytes;
        }
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        let mut pending = self.inner.pending.relock();
        self.inner.released.fetch_add(1, Ordering::SeqCst);
        if let Some(all) = pending.get_mut(&self.device) {
            all.bytes = all.bytes.saturating_sub(self.held.bytes);
            all.written = all.written.saturating_sub(self.held.written);
            if all.bytes == 0 {
                pending.remove(&self.device);
            }
        }
    }
}

/// A body being read, counted against `Limits::bodies_max` until it ends.
struct Reading(Arc<Inner>);

impl Drop for Reading {
    fn drop(&mut self) {
        self.0.bodies.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Inner {
    fn device_dir(&self, device: &str) -> PathBuf {
        join(&self.root, device)
    }

    /// Recent bytes count toward the daily quota. Older retained uploads still
    /// count toward the device's disk allowance, even after a restart.
    fn live_bytes(&self, device: &str, now: i64, ttl_ms: i64) -> (u64, u64) {
        let base = self.device_dir(device);
        let (mut live, mut retained) = (0u64, 0u64);
        for folder in entries(&base) {
            let dir = base.join(folder);
            if !retention::directory(&dir) {
                continue;
            }
            let total = if mtime_ms(&dir).is_some_and(|time| now as f64 - time > ttl_ms as f64) {
                &mut retained
            } else {
                &mut live
            };
            // A file still arriving is counted by what it reserved.
            for file in entries(&dir)
                .into_iter()
                .filter(|file| file != PARTIAL && file != retention::OWNERS)
            {
                if let Ok(info) = fs::symlink_metadata(dir.join(file))
                    && info.is_file()
                {
                    *total = total.saturating_add(info.len());
                }
            }
        }
        (live, retained)
    }

    /// The folder of the upload `file` names, when it is this device's.
    fn upload_folder(&self, device: &str, file: &Path) -> Option<PathBuf> {
        let folder = self.device_dir(device);
        // Exactly `<root>/<device>/<uuid>/<name>`, the shape a finished `Draft` has.
        let relative: Vec<Component<'_>> = file.strip_prefix(&folder).ok()?.components().collect();
        let [Component::Normal(upload), Component::Normal(_)] = relative.as_slice() else {
            return None;
        };
        Some(folder.join(upload))
    }

    fn claim(&self, device: &str, file: &str) -> Result<Claimed, UploadFailure> {
        let _guard = self.retention.relock();
        let missing = || refuse(404, "no such upload");
        let path = resolve(Path::new(file));
        let folder = self.upload_folder(device, &path).ok_or_else(missing)?;
        let size = fs::symlink_metadata(&path)
            .ok()
            .filter(fs::Metadata::is_file)
            .ok_or_else(missing)?
            .len();
        self.pin(&folder, "claimed")
            .map_err(|error| io_failure(&error))?;
        Ok(Claimed { path, size, folder })
    }

    /// A finished upload of `device`: the file and its size. Nothing else in the store is one, a link or a file still
    /// arriving least of all.
    fn finished(&self, device: &str, file: &str) -> Option<(PathBuf, u64)> {
        let path = resolve(Path::new(file));
        let folder = self.upload_folder(device, &path)?;
        let real = fs::symlink_metadata(&folder).is_ok_and(|info| info.is_dir());
        let info = fs::symlink_metadata(&path).ok()?;
        (real && info.is_file() && path.file_name()? != PARTIAL).then_some((path, info.len()))
    }

    fn move_into(
        &self,
        device: &str,
        files: &[String],
        into: &Path,
    ) -> Result<Vec<Upload>, UploadFailure> {
        let _guard = self.retention.relock();
        // Every file is looked at before the first one moves.
        let found: Vec<(PathBuf, u64)> = files
            .iter()
            .map(|file| self.finished(device, file))
            .collect::<Option<_>>()
            .ok_or_else(|| refuse(404, "no such upload"))?;
        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
        for (from, _) in &found {
            let folder = into.join(uuid());
            let to = folder.join(from.file_name().unwrap_or_default());
            if let Err(error) = make_private_dirs(&folder).and_then(|()| move_file(from, &to)) {
                let _ = fs::remove_dir_all(&folder);
                for (from, to) in moved.iter().rev() {
                    if move_file(to, from).is_ok()
                        && let Some(folder) = to.parent()
                    {
                        let _ = fs::remove_dir_all(folder);
                    }
                }
                return Err(io_failure(&error));
            }
            moved.push((from.clone(), to));
        }
        let mut uploads = Vec::new();
        for ((from, to), (_, size)) in moved.into_iter().zip(found) {
            if let Some(folder) = from.parent() {
                let _ = fs::remove_dir_all(folder);
            }
            let path = to.to_string_lossy().into_owned();
            if let (Some(told), Some(user_data)) = (WHOLE.get(), self.root.parent()) {
                told(user_data, &path);
            }
            let name = to.file_name().unwrap_or_default();
            uploads.push(Upload {
                name: name.to_string_lossy().into_owned(),
                path,
                size,
            });
        }
        Ok(uploads)
    }

    fn remove_device(&self, device: &str) {
        let _ = fs::remove_dir_all(self.device_dir(device));
    }

    /// The names of `files` inside the store that are no longer there (swept after the TTL, taken, or their
    /// device's folder removed); a path outside the store is no upload and never gone.
    fn missing(&self, files: &[String]) -> Vec<String> {
        files
            .iter()
            .filter_map(|file| {
                let target = resolve(Path::new(file));
                let inside = target
                    .strip_prefix(&self.root)
                    .is_ok_and(|rest| rest.components().next().is_some());
                (inside && fs::symlink_metadata(&target).is_err()).then(|| {
                    target
                        .file_name()
                        .map_or_else(|| file.clone(), |name| name.to_string_lossy().into_owned())
                })
            })
            .collect()
    }
}

static WHOLE: OnceLock<fn(&Path, &str)> = OnceLock::new();

/// `told` hears of each file once it is whole, with the user data folder it is under: the core draws a video before
/// the message that names it is sent.
pub fn on_whole(told: fn(&Path, &str)) {
    let _ = WHOLE.set(told);
}

/// An upload a call took over: the file stays for as long as this does.
pub struct Claimed {
    pub path: PathBuf,
    pub size: u64,
    folder: PathBuf,
}

impl Drop for Claimed {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// A file arriving piece by piece, written as it comes. It has its name only once it is whole ([`Draft::finish`]);
/// dropped before that, what arrived goes and the device has its share of the day back.
pub struct Draft {
    store: UploadStore,
    // Dropped after the folder is gone or the file has its name.
    reserved: Reserved,
    limits: Limits,
    now: i64,
    /// The most the file may come to, as the day and the disk stood when more of it was last reserved.
    room: Room,
    folder: PathBuf,
    name: String,
    file: Option<fs::File>,
    size: u64,
    finished: bool,
}

impl Drop for Draft {
    fn drop(&mut self) {
        if !self.finished {
            self.file = None;
            let _ = fs::remove_dir_all(&self.folder);
            if let Some(device) = self.folder.parent() {
                // Only when no other upload is in it.
                let _ = fs::remove_dir(device);
            }
        }
    }
}

impl Draft {
    pub fn size(&self) -> u64 {
        self.size
    }

    /// More of the file.
    pub async fn write(&mut self, bytes: Vec<u8>) -> Result<(), UploadFailure> {
        let size = self.size + bytes.len() as u64;
        if size > self.limits.file_max {
            return Err(refuse(413, "file too large"));
        }
        if size > self.room.bytes {
            return Err(self.room.refusal());
        }
        if size > self.reserved.held.bytes {
            let more = size - self.reserved.held.bytes;
            let room = self
                .store
                .hold(&self.reserved.device, self.limits, self.now, |room| {
                    if more > room.bytes {
                        Err(room.refusal())
                    } else {
                        Ok(more)
                    }
                })
                .await?;
            self.reserved.held.bytes = size;
            self.room = Room {
                bytes: size + (room.bytes - more),
                ..room
            };
        }
        let Some(mut file) = self.file.take() else {
            return Err(refuse(500, "internal"));
        };
        let file = blocking(move || file.write_all(&bytes).map(|()| file))
            .await
            .map_err(|error| io_failure(&error))?;
        self.file = Some(file);
        self.reserved.wrote(size - self.size);
        self.size = size;
        Ok(())
    }

    /// The whole file under its name.
    pub async fn finish(mut self) -> Result<Upload, UploadFailure> {
        if self.size == 0 {
            return Err(refuse(400, "empty file"));
        }
        let Some(file) = self.file.take() else {
            return Err(refuse(500, "internal"));
        };
        let (from, target) = (self.folder.join(PARTIAL), self.folder.join(&self.name));
        let path = target.to_string_lossy().into_owned();
        blocking(move || {
            // Windows renames no open file.
            drop(file);
            make_private_dirs(&from.with_file_name(retention::OWNERS))?;
            fs::rename(from, target)
        })
        .await
        .map_err(|error| io_failure(&error))?;
        self.finished = true;
        if let (Some(told), Some(user_data)) = (WHOLE.get(), self.store.inner.root.parent()) {
            told(user_data, &path);
        }
        Ok(Upload {
            path,
            name: self.name.clone(),
            size: self.size,
        })
    }
}

/// Renames `from` to `to`; a file another program holds open (Windows) or another volume is copied instead.
fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    if let Err(error) = fs::copy(from, to) {
        let _ = fs::remove_file(to);
        return Err(error);
    }
    // One that stays is the store's to sweep.
    let _ = fs::remove_file(from);
    Ok(())
}

/// `mkdir(folder, { recursive: true, mode: 0o700 })`.
fn make_private_dirs(folder: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)
}

/// `randomUUID()`.
pub fn uuid() -> String {
    let mut bytes = [0; 16];
    if crate::sys::random(&mut bytes).is_err() {
        bytes = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos())
            .to_le_bytes();
    }
    crate::uuid_v4(bytes)
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    match tokio::task::spawn_blocking(work).await {
        Ok(value) => value,
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}

impl UploadStore {
    /// The host resolves the path in its working directory. Compare the spelling even on Windows,
    /// as the page's save contract did, and never let a parent segment reach the copy.
    pub(super) fn owns(&self, device: &str, file: &str) -> bool {
        let mut folder = self.inner.device_dir(device).into_os_string();
        folder.push(std::path::MAIN_SEPARATOR_STR);
        let Some(rest) = folder.to_str().and_then(|prefix| file.strip_prefix(prefix)) else {
            return false;
        };
        !rest.is_empty()
            && Path::new(rest)
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
    }

    /// Holds what `want` asks of the room the device has left, counting its files on disk, what its other uploads in
    /// flight hold, and what every other device's hold of the disk; answers with that room.
    async fn hold(
        &self,
        device: &str,
        limits: Limits,
        now: i64,
        want: impl FnOnce(Room) -> Result<u64, UploadFailure>,
    ) -> Result<Room, UploadFailure> {
        let (mut pending, (live, retained), volume, written) = loop {
            let (seen, written) = {
                let pending = self.inner.pending.relock();
                // Before the disk is read: what is written meanwhile then counts twice, never not at all.
                (self.inner.released.load(Ordering::SeqCst), pending.clone())
            };
            let inner = Arc::clone(&self.inner);
            let name = device.to_owned();
            let (live, volume) = blocking(move || {
                let live = inner.live_bytes(&name, now, limits.ttl_ms);
                // The store's folder may not exist yet.
                (live, inner.root.ancestors().find_map(inner.volume))
            })
            .await;
            let pending = self.inner.pending.relock();
            if self.inner.released.load(Ordering::SeqCst) == seen {
                break (pending, live, volume, written);
            }
        };
        let unwritten = |of: &str| {
            let held = pending.get(of).map_or(0, |held| held.bytes);
            held.saturating_sub(written.get(of).map_or(0, |held| held.written))
        };
        let used = live.saturating_add(pending.get(device).map_or(0, |held| held.bytes));
        let day = limits.daily_max.saturating_sub(used);
        let disk = volume.map_or(UNCAPPED, |(free, total)| {
            let others = pending.keys().filter(|other| *other != device);
            let disk = Disk {
                free,
                total,
                own: unwritten(device),
                others: others.map(|other| unwritten(other)).sum(),
            };
            allowance(disk, used.saturating_add(retained))
        });
        let room = Room {
            bytes: day.min(disk),
            disk: disk < day,
        };
        let bytes = want(room)?;
        pending.entry(device.to_owned()).or_default().bytes += bytes;
        Ok(room)
    }

    /// A file about to arrive, `expected` bytes of it held from the start; refused when the device has no room left.
    pub async fn begin(
        &self,
        now: i64,
        limits: Limits,
        device: &str,
        name: &str,
        expected: u64,
    ) -> Result<Draft, UploadFailure> {
        // Held before anything is read or written.
        let mut reserved = Reserved {
            inner: Arc::clone(&self.inner),
            device: device.to_owned(),
            held: Held::default(),
        };
        let room = self
            .hold(device, limits, now, |room| {
                // The framing counts in a body's declared length, not in the file.
                if room.bytes == 0 || expected.saturating_sub(MULTIPART_OVERHEAD_BYTES) > room.bytes
                {
                    Err(room.refusal())
                } else {
                    Ok(expected)
                }
            })
            .await?;
        reserved.held.bytes = expected;
        let folder = self.inner.device_dir(device).join(uuid());
        let partial = folder.join(PARTIAL);
        let made = folder.clone();
        let file = blocking(move || {
            // Another upload that failed may take the empty device folder away in between.
            make_private_dirs(&made).or_else(|_| make_private_dirs(&made))?;
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            options.open(&partial)
        })
        .await
        .map_err(|error| io_failure(&error))?;
        Ok(Draft {
            store: self.clone(),
            reserved,
            limits,
            now,
            room,
            folder,
            name: safe_name(name),
            file: Some(file),
            size: 0,
            finished: false,
        })
    }

    /// A file a paired computer attached to a prompt of a tab it runs here (`host.files.upload`) or this computer's
    /// own tab attached: the same folder, limits and lifetime as a phone's upload.
    pub async fn store(
        &self,
        now: i64,
        limits: Limits,
        device: &str,
        name: &str,
        bytes: Vec<u8>,
    ) -> Result<Upload, UploadFailure> {
        if bytes.is_empty() {
            return Err(refuse(400, "empty file"));
        }
        let size = bytes.len() as u64;
        if size > limits.file_max {
            return Err(refuse(413, "file too large"));
        }
        let mut draft = self.begin(now, limits, device, name, size).await?;
        draft.write(bytes).await?;
        draft.finish().await
    }

    /// The `POST /upload` body (multipart, field `file`) of a request with these headers, stored.
    pub async fn receive_body<B>(
        &self,
        now: i64,
        limits: Limits,
        device: &str,
        headers: &HeaderMap,
        mut body: B,
    ) -> Result<Upload, UploadFailure>
    where
        B: Body<Data = Bytes> + Unpin,
    {
        let content_type = headers.get(CONTENT_TYPE).map_or_else(String::new, |value| {
            String::from_utf8_lossy(value.as_bytes()).into_owned()
        });
        if !starts_with_ignore_case(&content_type, "multipart/form-data;") {
            return Err(refuse(415, "expected multipart/form-data"));
        }
        let declared = headers.get(CONTENT_LENGTH).and_then(|value| {
            let text = String::from_utf8_lossy(value.as_bytes());
            let text = text.trim();
            if text.is_empty() {
                Some(0.0)
            } else {
                text.parse::<f64>().ok().filter(|number| number.is_finite())
            }
        });
        let limit = limits.file_max.saturating_add(MULTIPART_OVERHEAD_BYTES);
        if declared.is_some_and(|declared| declared > limit as f64) {
            return Err(refuse(413, "file too large"));
        }
        let _reading = self
            .inner
            .bodies
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |reading| {
                (reading < limits.bodies_max).then_some(reading + 1)
            })
            .map(|_| Reading(Arc::clone(&self.inner)))
            .map_err(|_| refuse(503, "too many uploads at once"))?;
        let expected = declared.map_or(0, |declared| declared.max(0.0) as u64);
        let idle = Duration::from_millis(limits.idle_ms);
        let malformed = || refuse(400, "malformed upload");
        let mut form = Form::new(&content_type).map_err(|()| malformed())?;
        let mut draft = None;
        // Bytes of the file read and not yet written.
        let mut waiting = Vec::new();
        loop {
            let Ok(next) = tokio::time::timeout(idle, body.frame()).await else {
                return Err(refuse(408, "upload stalled"));
            };
            let Some(frame) = next else {
                break;
            };
            let Ok(frame) = frame else {
                return Err(malformed());
            };
            let Ok(chunk) = frame.into_data() else {
                continue;
            };
            for event in form.push(&chunk).map_err(|()| malformed())? {
                match event {
                    FormEvent::File(name) => {
                        draft = Some(self.begin(now, limits, device, &name, expected).await?);
                    }
                    FormEvent::Bytes(bytes) => waiting.extend_from_slice(&bytes),
                }
            }
            if waiting.len() >= WRITE_BYTES
                && let Some(draft) = &mut draft
            {
                draft.write(std::mem::take(&mut waiting)).await?;
            }
        }
        if !form.ended() {
            return Err(malformed());
        }
        let mut draft = draft.ok_or_else(|| refuse(400, "missing file field"))?;
        if !waiting.is_empty() {
            draft.write(waiting).await?;
        }
        draft.finish().await
    }

    /// `file`, an upload of this device that a call names, for that call to read; it is gone once the claim is. 404
    /// when it is not this device's or no longer there.
    pub async fn claim(&self, device: &str, file: &str) -> Result<Claimed, UploadFailure> {
        let inner = Arc::clone(&self.inner);
        let (device, file) = (device.to_owned(), file.to_owned());
        blocking(move || inner.claim(&device, &file)).await
    }

    /// `files`, finished uploads of this device, moved to a folder each of `into`, which keeps them past the store's
    /// lifetime: all of them or, when one is not this device's, is gone or cannot be moved, none.
    pub async fn move_into(
        &self,
        device: &str,
        files: Vec<String>,
        into: PathBuf,
    ) -> Result<Vec<Upload>, UploadFailure> {
        let inner = Arc::clone(&self.inner);
        let device = device.to_owned();
        blocking(move || inner.move_into(&device, &files, &into)).await
    }

    /// Whether `file` is a finished upload of this device.
    pub async fn holds(&self, device: &str, file: &str) -> bool {
        let inner = Arc::clone(&self.inner);
        let (device, file) = (device.to_owned(), file.to_owned());
        blocking(move || inner.finished(&device, &file).is_some()).await
    }

    /// The bytes of `file`, an upload of this device that a call names, and the upload is gone. 404 when it is not
    /// this device's or no longer there.
    pub async fn take(&self, device: &str, file: &str) -> Result<Vec<u8>, UploadFailure> {
        let claimed = self.claim(device, file).await?;
        if claimed.size > PICTURE_MAX_BYTES {
            return Err(refuse(413, "file too large"));
        }
        blocking(move || fs::read(&claimed.path))
            .await
            .map_err(|_| refuse(404, "no such upload"))
    }

    /// A caller without the desktop session snapshot cannot authorize expiry.
    pub async fn sweep(&self, now: i64, ttl_ms: i64) -> usize {
        self.sweep_deleted(now, ttl_ms, Default::default())
            .await
            .count
    }

    /// Delete everything a device uploaded (it was revoked).
    pub async fn remove_device(&self, device: &str) {
        let inner = Arc::clone(&self.inner);
        let device = device.to_owned();
        blocking(move || inner.remove_device(&device)).await;
    }

    /// The names of `files` inside the store that are gone: a prompt naming one is not sent.
    pub async fn missing(&self, files: Vec<String>) -> Vec<String> {
        let inner = Arc::clone(&self.inner);
        blocking(move || inner.missing(&files)).await
    }
}

/// How much of a refused upload's body is read out before the socket is let go: a little over what the edge ever takes.
const REFUSED_DRAIN_MAX_BYTES: usize = 64 * 1024 * 1024;

impl Uploads for UploadStore {
    fn receive(
        &self,
        device_id: &str,
        request: Request<Incoming>,
    ) -> BoxFuture<'_, Result<Upload, UploadFailure>> {
        let device = device_id.to_owned();
        Box::pin(async move {
            let (parts, mut body) = request.into_parts();
            let limits = Limits::default();
            let stored = self
                .receive_body(now_ms(), limits, &device, &parts.headers, &mut body)
                .await;
            if stored.is_err() {
                // What a refused upload did not read is read out, as node's server dumped it: a socket closed with
                // unread data resets, and the page then never sees the 413 or 429. A body that stalls is let go.
                let idle = Duration::from_millis(limits.idle_ms);
                let mut left = REFUSED_DRAIN_MAX_BYTES;
                while let Ok(Some(Ok(frame))) = tokio::time::timeout(idle, body.frame()).await {
                    let read = frame.data_ref().map_or(0, Bytes::len);
                    if read >= left {
                        break;
                    }
                    left -= read;
                }
            }
            stored
        })
    }
}

fn starts_with_ignore_case(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len()
        && text.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// The parameters of a header value, `;`-separated, a quoted value read whole.
fn params(value: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = value;
    while !rest.is_empty() {
        let (item, tail) = match split_outside_quotes(rest) {
            Some(at) => (&rest[..at], &rest[at + 1..]),
            None => (rest, ""),
        };
        rest = tail;
        if let Some((key, raw)) = item.split_once('=') {
            let raw = raw.trim();
            let value = match raw.strip_prefix('"') {
                Some(quoted) => {
                    let mut text = String::new();
                    let mut chars = quoted.chars();
                    while let Some(ch) = chars.next() {
                        match ch {
                            '"' => break,
                            '\\' => text.extend(chars.next()),
                            other => text.push(other),
                        }
                    }
                    text
                }
                None => raw.to_owned(),
            };
            out.push((key.trim().to_ascii_lowercase(), value));
        }
    }
    out
}

fn split_outside_quotes(text: &str) -> Option<usize> {
    let mut quoted = false;
    let mut escaped = false;
    for (at, ch) in text.char_indices() {
        match ch {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => return Some(at),
            _ => {}
        }
    }
    None
}

/// What a form's next bytes held.
#[derive(Debug, PartialEq, Eq)]
enum FormEvent {
    /// The entry named `file` starts, with this file name.
    File(String),
    /// More of that entry.
    Bytes(Vec<u8>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum At {
    /// Before the first delimiter; whether what is held starts the body.
    Preamble {
        start: bool,
    },
    /// Right after a delimiter: another entry, or the end.
    Delimiter,
    Headers,
    /// In an entry's value; whether it is the wanted file's.
    Value {
        file: bool,
    },
    End,
}

/// A multipart form read as it arrives: only what may still be a delimiter, or an entry's headers, is held. The first
/// entry named `file` counts, when it is a file and not a plain value. An error is a body that is no such form.
struct Form {
    delimiter: Vec<u8>,
    /// The delimiter with the line break that ends a value.
    next: Vec<u8>,
    held: Vec<u8>,
    at: At,
    /// An entry named `file` was met; a second one is passed over.
    met: bool,
    /// Bytes that are no part of the file: headers and other entries.
    other: u64,
}

impl Form {
    fn new(content_type: &str) -> Result<Form, ()> {
        let boundary = params(content_type.split_once(';').map_or("", |(_, rest)| rest))
            .into_iter()
            .find_map(|(key, value)| (key == "boundary").then_some(value))
            .filter(|boundary| !boundary.is_empty())
            .ok_or(())?;
        let delimiter = format!("--{boundary}").into_bytes();
        Ok(Form {
            next: [b"\r\n".as_slice(), &delimiter].concat(),
            delimiter,
            held: Vec::new(),
            at: At::Preamble { start: true },
            met: false,
            other: 0,
        })
    }

    fn ended(&self) -> bool {
        self.at == At::End
    }

    /// Bytes that belong to no file: past the framing's allowance the body is refused.
    fn skip(&mut self, bytes: usize) -> Result<(), ()> {
        self.other += bytes as u64;
        (self.other <= MULTIPART_OVERHEAD_BYTES)
            .then_some(())
            .ok_or(())
    }

    fn push(&mut self, chunk: &[u8]) -> Result<Vec<FormEvent>, ()> {
        let mut events = Vec::new();
        if self.at == At::End {
            return Ok(events);
        }
        self.held.extend_from_slice(chunk);
        loop {
            match self.at {
                At::Preamble { start } => {
                    let found = if start && self.held.starts_with(&self.delimiter) {
                        Some(self.delimiter.len())
                    } else {
                        memmem::find(&self.held, &self.next).map(|at| at + self.next.len())
                    };
                    let Some(end) = found else {
                        if start && self.held.len() < self.delimiter.len() {
                            return Ok(events);
                        }
                        self.at = At::Preamble { start: false };
                        let keep = self.held.len().min(self.next.len() - 1);
                        let gone = self.held.len() - keep;
                        self.held.drain(..gone);
                        self.skip(gone)?;
                        return Ok(events);
                    };
                    self.held.drain(..end);
                    self.at = At::Delimiter;
                }
                At::Delimiter => {
                    if self.held.starts_with(b"--") {
                        self.held = Vec::new();
                        self.at = At::End;
                        return Ok(events);
                    }
                    let blank = self
                        .held
                        .iter()
                        .take_while(|byte| matches!(byte, b' ' | b'\t'))
                        .count();
                    if blank > DELIMITER_BLANKS_MAX {
                        return Err(());
                    }
                    match self.held.get(blank..).unwrap_or_default() {
                        [b'\r', b'\n', ..] => {
                            self.held.drain(..blank + 2);
                            self.skip(blank + 2)?;
                            self.at = At::Headers;
                        }
                        [] | [b'\r'] | [b'-'] => return Ok(events),
                        _ => return Err(()),
                    }
                }
                At::Headers => {
                    let (length, end) = if self.held.starts_with(b"\r\n") {
                        (0, 2)
                    } else if let Some(at) = memmem::find(&self.held, b"\r\n\r\n") {
                        (at, at + 4)
                    } else if self.held.len() as u64 > MULTIPART_OVERHEAD_BYTES {
                        return Err(());
                    } else {
                        return Ok(events);
                    };
                    self.skip(end)?;
                    let entry = entry_of(&self.held[..length])?;
                    self.held.drain(..end);
                    let mut file = false;
                    if entry.0 == "file" && !self.met {
                        self.met = true;
                        if let Some(name) = entry.1 {
                            file = true;
                            events.push(FormEvent::File(name));
                        }
                    }
                    self.at = At::Value { file };
                }
                At::Value { file } => {
                    let found = memmem::find(&self.held, &self.next);
                    // The last bytes may start a delimiter the next chunk ends.
                    let end = found
                        .unwrap_or_else(|| self.held.len().saturating_sub(self.next.len() - 1));
                    let after = self.held.split_off(end);
                    let bytes = std::mem::replace(&mut self.held, after);
                    if !file {
                        self.skip(bytes.len())?;
                    } else if !bytes.is_empty() {
                        events.push(FormEvent::Bytes(bytes));
                    }
                    if found.is_none() {
                        return Ok(events);
                    }
                    self.held.drain(..self.next.len());
                    self.at = At::Delimiter;
                }
                At::End => return Ok(events),
            }
        }
    }
}

/// An entry's name and, for a file, its file name.
fn entry_of(headers: &[u8]) -> Result<(String, Option<String>), ()> {
    let disposition = String::from_utf8_lossy(headers)
        .split("\r\n")
        .map(|line| line.split_once(':').ok_or(()))
        .collect::<Result<Vec<_>, ()>>()?
        .into_iter()
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-disposition"))
        .map(|(_, value)| value.to_owned())
        .ok_or(())?;
    let kind = disposition.split(';').next().unwrap_or("").trim();
    if !kind.eq_ignore_ascii_case("form-data") {
        return Err(());
    }
    let mut fields = params(disposition.split_once(';').map_or("", |(_, rest)| rest));
    let mut field = |key: &str| {
        let at = fields.iter().position(|(name, _)| name == key)?;
        Some(fields.swap_remove(at).1)
    };
    Ok((field("name").ok_or(())?, field("filename")))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Params {
    user_data: PathBuf,
    #[serde(default)]
    device_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    file: String,
    #[serde(default)]
    now: Option<i64>,
    #[serde(default)]
    content_type: Option<String>,
    #[serde(default)]
    content_length: Option<f64>,
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    limits: LimitParams,
}

impl Params {
    fn of(call: &Call) -> Result<Params, Fault> {
        call.params()
    }

    fn now(&self) -> i64 {
        self.now.unwrap_or_else(now_ms)
    }
}

fn fault(failure: &UploadFailure) -> Fault {
    Fault::new(
        format!("upload_{}", failure.status),
        failure.message.clone(),
    )
}

async fn write_upload(
    params: &Params,
    device: &str,
    bytes: Vec<u8>,
) -> Result<Upload, UploadFailure> {
    open(&params.user_data)
        .store(
            params.now(),
            params.limits.limits(),
            device,
            &params.name,
            bytes,
        )
        .await
}

pub async fn store(call: Call) -> Result<Reply, Fault> {
    let params = Params::of(&call)?;
    let upload = write_upload(&params, &params.device_id, call.bin.unwrap_or_default())
        .await
        .map_err(|failure| fault(&failure))?;
    Reply::json(&json!({ "path": upload.path, "name": upload.name, "size": upload.size }))
}

async fn attach_here(call: Call) -> Result<Reply, Fault> {
    let params = Params::of(&call)?;
    match write_upload(&params, LOCAL_DEVICE, call.bin.unwrap_or_default()).await {
        Ok(upload) => Reply::json(&json!({ "ok": true, "path": upload.path })),
        Err(failure) => {
            let mut result = json!({ "ok": false, "error": failure.message });
            if let Some(code) = error_code(failure.status) {
                result["code"] = json!(code);
            }
            Reply::json(&result)
        }
    }
}

async fn take(call: Call) -> Result<Reply, Fault> {
    let params = Params::of(&call)?;
    let bytes = open(&params.user_data)
        .take(&params.device_id, &params.file)
        .await
        .map_err(|failure| fault(&failure))?;
    Ok(Reply::json(&json!({}))?.with_bin(bytes))
}

async fn sweep(call: Call) -> Result<Reply, Fault> {
    let params = Params::of(&call)?;
    let removed = open(&params.user_data)
        .sweep(params.now(), params.limits.limits().ttl_ms)
        .await;
    Reply::json(&json!({ "removed": removed }))
}

async fn remove_device(call: Call) -> Result<Reply, Fault> {
    let params = Params::of(&call)?;
    open(&params.user_data)
        .remove_device(&params.device_id)
        .await;
    Reply::json(&json!({}))
}

async fn missing(call: Call) -> Result<Reply, Fault> {
    let params = Params::of(&call)?;
    let missing = open(&params.user_data).missing(params.files).await;
    Reply::json(&json!({ "missing": missing }))
}

/// The edge's `receive` over a body main hands in: `contentType` and `contentLength` as the request's headers
/// gave them (`contentLength` absent when the request declared none).
async fn receive(mut call: Call) -> Result<Reply, Fault> {
    let params = Params::of(&call)?;
    let mut headers = HeaderMap::new();
    if let Some(value) = params
        .content_type
        .as_deref()
        .and_then(|value| value.parse().ok())
    {
        headers.insert(CONTENT_TYPE, value);
    }
    if let Some(length) = params.content_length {
        headers.insert(
            CONTENT_LENGTH,
            length
                .to_string()
                .parse()
                .map_err(|_| Fault::new("invalid_params", "contentLength is not a header value"))?,
        );
    }
    let body = http_body_util::Full::new(Bytes::from(call.bin.take().unwrap_or_default()));
    let upload = open(&params.user_data)
        .receive_body(
            params.now(),
            params.limits.limits(),
            &params.device_id,
            &headers,
            body,
        )
        .await
        .map_err(|failure| fault(&failure))?;
    Reply::json(&json!({ "path": upload.path, "name": upload.name, "size": upload.size }))
}

pub fn register(registry: &mut Registry) {
    registry.add("web.uploads.store", |call| Box::pin(store(call)));
    registry.add("web.uploads.attachHere", |call| Box::pin(attach_here(call)));
    registry.add("web.uploads.take", |call| Box::pin(take(call)));
    registry.add("web.uploads.sweep", |call| Box::pin(sweep(call)));
    registry.add("web.uploads.removeDevice", |call| {
        Box::pin(remove_device(call))
    });
    registry.add("web.uploads.missing", |call| Box::pin(missing(call)));
    registry.add("web.uploads.receive", |call| Box::pin(receive(call)));
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static COUNT: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "momo-core-uploads-{}-{}",
                std::process::id(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// `unwrap` for a refusal, which carries no `Debug`.
    trait Fine<T> {
        fn fine(self) -> T;
    }

    impl<T> Fine<T> for Result<T, UploadFailure> {
        fn fine(self) -> T {
            match self {
                Ok(value) => value,
                Err(failure) => panic!("refused {}: {}", failure.status, failure.message),
            }
        }
    }

    const GIB: u64 = 1024 * 1024 * 1024;

    const SMALL: Limits = Limits {
        file_max: 1000,
        daily_max: 2500,
        ttl_ms: TTL_MS,
        bodies_max: 2,
        idle_ms: 1_000,
    };

    /// A browser's form body: one part, `name` the field, `file` its file name.
    fn form(field: &str, file: &str, bytes: &[u8]) -> (String, Vec<u8>) {
        let boundary = "----WebKitFormBoundaryTest";
        let mut body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"{file}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        (format!("multipart/form-data; boundary={boundary}"), body)
    }

    fn headers(content_type: &str, length: Option<usize>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, content_type.parse().unwrap());
        if let Some(length) = length {
            headers.insert(CONTENT_LENGTH, length.to_string().parse().unwrap());
        }
        headers
    }

    async fn receive(
        store: &UploadStore,
        device: &str,
        (content_type, body): (String, Vec<u8>),
        declare: bool,
    ) -> Result<Upload, UploadFailure> {
        let length = declare.then_some(body.len());
        store
            .receive_body(
                now_ms(),
                SMALL,
                device,
                &headers(&content_type, length),
                http_body_util::Full::new(Bytes::from(body)),
            )
            .await
    }

    fn status<T>(result: &Result<T, UploadFailure>) -> u16 {
        match result {
            Ok(_) => 0,
            Err(failure) => failure.status,
        }
    }

    #[test]
    fn windows_uploads_keep_one_usable_filename_from_the_sending_device() {
        for (raw, expected) in [
            ("스풋게임즈/스풋?.txt", "스풋_.txt"),
            (r"C:\스풋\보고서 09:20.pdf", "보고서 09_20.pdf"),
            (r#"a<b>"c|d*e. "#, "a_b__c_d_e"),
            (" . . ", "upload"),
            ("NUL .txt", "_NUL .txt"),
            ("Con.log.bak", "_Con.log.bak"),
            ("LPT³.png", "_LPT³.png"),
            ("com1", "_com1"),
            ("COM10", "COM10"),
            ("한글 이름.png", "한글 이름.png"),
        ] {
            assert_eq!(safe_name_for(raw, true), expected, "{raw:?}");
        }
        let long = format!("xCON.{}.txt", "가".repeat(192));
        let stored = safe_name_for(&long, true);
        assert!(stored.starts_with('_') && stored.ends_with(".txt"));
        assert_eq!(crate::utf16_len(&stored), 200);
        assert_eq!(safe_name_for("스풋?.txt", false), "스풋?.txt");
        assert_eq!(safe_name_for("NUL.txt", false), "NUL.txt");
    }

    #[test]
    fn a_name_is_one_safe_path_segment() {
        for (raw, expected) in [
            ("photo.jpg", "photo.jpg"),
            ("../../etc/passwd", "passwd"),
            ("C:\\Users\\me\\a b.png", "a b.png"),
            (".hidden", "hidden"),
            ("...", "upload"),
            ("a\0b\nc.txt", "abc.txt"),
            ("", "upload"),
            ("/", "upload"),
            ("dir/", "dir"),
            ("  spaced  ", "spaced"),
            ("\u{feff}bom.txt\u{feff}", "bom.txt"),
            ("\u{85}x", "x"),
            ("한글 이름.png", "한글 이름.png"),
        ] {
            assert_eq!(safe_name(raw), expected, "{raw:?}");
        }
        assert_eq!(safe_name(&"x".repeat(300)).len(), 200);
        let long = format!("{}z", "😀".repeat(150));
        assert_eq!(safe_name(&long).encode_utf16().count(), 200);
        assert!(safe_name(&long).ends_with('z'));
    }

    #[tokio::test]
    async fn a_file_lands_under_device_uuid_name_with_owner_only_modes() {
        let scratch = Scratch::new();
        let store = open(&scratch.0);
        let stored = receive(&store, "dev1", form("file", "pic.png", &[1, 2, 3]), true)
            .await
            .fine();
        assert_eq!((stored.name.as_str(), stored.size), ("pic.png", 3));
        let path = PathBuf::from(&stored.path);
        assert!(path.starts_with(scratch.0.join(FOLDER).join("dev1")));
        assert_eq!(fs::read(&path).unwrap(), [1, 2, 3]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o600);
            assert_eq!(mode(path.parent().unwrap()), 0o700);
            assert_eq!(mode(path.parent().unwrap().parent().unwrap()), 0o700);
        }
        assert!(
            Arc::ptr_eq(&store, &open(&scratch.0)),
            "one store per userData"
        );
    }

    #[tokio::test]
    async fn a_name_never_leaves_its_folder() {
        let scratch = Scratch::new();
        let stored = receive(
            &open(&scratch.0),
            "dev1",
            form("file", "../../evil.sh", &[1]),
            true,
        )
        .await
        .fine();
        assert_eq!(stored.name, "evil.sh");
        assert!(PathBuf::from(&stored.path).starts_with(scratch.0.join(FOLDER).join("dev1")));
    }

    #[tokio::test]
    async fn a_file_over_the_cap_is_refused_by_its_declared_length_and_by_what_arrives() {
        let scratch = Scratch::new();
        let store = open(&scratch.0);
        let big = receive(&store, "dev1", form("file", "big.bin", &[0; 1001]), true).await;
        assert_eq!(status(&big), 413);
        assert_eq!(big.err().unwrap().message, "file too large");
        let huge = receive(
            &store,
            "dev1",
            form("file", "huge.bin", &vec![0; 101_000]),
            false,
        )
        .await;
        assert_eq!(status(&huge), 413);
        assert!(!scratch.0.join(FOLDER).join("dev1").exists());
        // Past the cap but within the multipart framing's allowance: the file itself is judged.
        let framed = receive(&store, "dev1", form("file", "f.bin", &[0; 1001]), false).await;
        assert_eq!(status(&framed), 413);
    }

    #[tokio::test]
    async fn a_body_that_is_not_a_multipart_form_is_refused() {
        let scratch = Scratch::new();
        let store = open(&scratch.0);
        let json = store
            .receive_body(
                now_ms(),
                SMALL,
                "dev1",
                &headers("application/json", Some(2)),
                http_body_util::Full::new(Bytes::from_static(b"{}")),
            )
            .await;
        assert_eq!(
            (status(&json), json.err().unwrap().message.as_str()),
            (415, "expected multipart/form-data")
        );
        let other = receive(&store, "dev1", form("other", "a.txt", &[1]), true).await;
        assert_eq!(
            (status(&other), other.err().unwrap().message.as_str()),
            (400, "missing file field")
        );
        let (content_type, mut body) = form("file", "a.txt", &[1]);
        body.truncate(body.len() - 8);
        let cut = receive(&store, "dev1", (content_type.clone(), body), true).await;
        assert_eq!(
            (status(&cut), cut.err().unwrap().message.as_str()),
            (400, "malformed upload")
        );
        let no_boundary = receive(
            &store,
            "dev1",
            ("multipart/form-data; charset=utf-8".to_owned(), Vec::new()),
            true,
        )
        .await;
        assert_eq!(status(&no_boundary), 400);
        let plain = receive(
            &store,
            "dev1",
            (
                content_type,
                b"------WebKitFormBoundaryTest\r\nContent-Disposition: form-data; name=\"file\"\r\n\r\ntext\r\n------WebKitFormBoundaryTest--\r\n"
                    .to_vec(),
            ),
            true,
        )
        .await;
        assert_eq!(
            (status(&plain), plain.err().unwrap().message.as_str()),
            (400, "missing file field")
        );
    }

    #[tokio::test]
    async fn a_device_may_upload_its_day_and_a_restart_does_not_reset_it() {
        let scratch = Scratch::new();
        let store = open(&scratch.0);
        let chunk = [0; 900];
        receive(&store, "dev1", form("file", "a", &chunk), true)
            .await
            .fine();
        receive(&store, "dev1", form("file", "b", &chunk), true)
            .await
            .fine();
        let third = receive(&store, "dev1", form("file", "c", &chunk), true).await;
        assert_eq!(
            (status(&third), third.err().unwrap().message.as_str()),
            (429, "daily upload limit reached")
        );
        receive(&store, "dev2", form("file", "a", &chunk), true)
            .await
            .fine();
        let restarted = UploadStore {
            inner: Arc::new(Inner {
                root: store.inner.root.clone(),
                volume: store.inner.volume,
                pending: Mutex::default(),
                retention: Mutex::default(),
                released: AtomicU64::new(0),
                bodies: AtomicUsize::new(0),
            }),
        };
        let again = receive(&restarted, "dev1", form("file", "c", &chunk), true).await;
        assert_eq!(status(&again), 429);
        // A file that only fits once the room is counted: 2 x 900 used, 700 left.
        let store3 = open(&Scratch::new().0);
        receive(&store3, "d", form("file", "a", &chunk), true)
            .await
            .fine();
        receive(&store3, "d", form("file", "b", &chunk), true)
            .await
            .fine();
        let small = receive(&store3, "d", form("file", "c", &[0; 701]), true).await;
        assert_eq!(status(&small), 429);
        receive(&store3, "d", form("file", "c", &[0; 700]), true)
            .await
            .fine();
    }

    #[tokio::test]
    async fn parallel_uploads_cannot_together_pass_the_daily_cap() {
        let scratch = Scratch::new();
        let store = open(&scratch.0);
        let results = futures_join(
            (0..4)
                .map(|index| {
                    let store = Arc::clone(&store);
                    tokio::spawn(async move {
                        receive(
                            &store,
                            "dev1",
                            form("file", &format!("p{index}"), &[0; 900]),
                            true,
                        )
                        .await
                    })
                })
                .collect(),
        )
        .await;
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 2);
    }

    async fn futures_join<T: Send + 'static>(tasks: Vec<tokio::task::JoinHandle<T>>) -> Vec<T> {
        let mut out = Vec::new();
        for task in tasks {
            out.push(task.await.unwrap());
        }
        out
    }

    #[tokio::test]
    async fn store_keeps_a_file_a_paired_computer_attached_under_the_same_rules() {
        let scratch = Scratch::new();
        let store = open(&scratch.0);
        let kept = store
            .store(now_ms(), SMALL, LOCAL_DEVICE, "clip.bin", vec![1, 0, 2])
            .await
            .fine();
        assert!(kept.path.contains(LOCAL_DEVICE));
        assert_eq!(fs::read(&kept.path).unwrap(), [1, 0, 2]);
        let empty = store.store(now_ms(), SMALL, "d", "e", Vec::new()).await;
        assert_eq!(
            (status(&empty), empty.err().unwrap().message.as_str()),
            (400, "empty file")
        );
        let big = store.store(now_ms(), SMALL, "d", "b", vec![0; 1001]).await;
        assert_eq!(status(&big), 413);
        store
            .store(now_ms(), SMALL, "d", "a", vec![0; 1000])
            .await
            .fine();
        store
            .store(now_ms(), SMALL, "d", "b", vec![0; 1000])
            .await
            .fine();
        let spent = store.store(now_ms(), SMALL, "d", "c", vec![0; 1000]).await;
        assert_eq!(status(&spent), 429);
    }

    #[tokio::test]
    async fn finished_uploads_of_one_device_move_out_together_or_not_at_all() {
        let scratch = Scratch::new();
        let store = open(&scratch.0);
        let into = scratch.0.join("kept");
        let mut paths = Vec::new();
        for (device, name) in [("dev1", "a b.png"), ("dev1", "clip.mp4"), ("dev2", "x.png")] {
            let kept = store.store(now_ms(), SMALL, device, name, vec![7; 9]).await;
            paths.push(kept.fine().path);
        }
        let outside = scratch.0.join("private.txt");
        fs::write(&outside, "secret").unwrap();
        let folder = Path::new(&paths[0]).parent().unwrap().to_owned();
        fs::write(folder.join(PARTIAL), "half").unwrap();
        let mut refused = vec![
            paths[2].clone(),
            outside.to_string_lossy().into_owned(),
            folder.join(PARTIAL).to_string_lossy().into_owned(),
            folder.to_string_lossy().into_owned(),
            folder
                .join("../../../private.txt")
                .to_string_lossy()
                .into_owned(),
        ];
        if crate::fs::disk::test_symlink(&outside, &folder.join("link.txt")) {
            refused.push(folder.join("link.txt").to_string_lossy().into_owned());
        }
        for other in refused {
            assert!(!store.holds("dev1", &other).await, "{other}");
            let files = vec![paths[0].clone(), other];
            let answer = store.move_into("dev1", files, into.clone()).await;
            assert_eq!(status(&answer), 404);
        }
        // Nothing of a refused list moved.
        assert!(store.holds("dev1", &paths[0]).await && !into.exists());
        let moved = store
            .move_into("dev1", paths[..2].to_vec(), into.clone())
            .await
            .fine();
        assert_eq!((moved[0].name.as_str(), moved[0].size), ("a b.png", 9));
        assert_eq!(fs::read(&moved[1].path).unwrap(), [7; 9]);
        assert!(
            moved
                .iter()
                .all(|file| Path::new(&file.path).starts_with(&into))
        );
        assert!(!folder.exists());
    }

    #[tokio::test]
    async fn expiry_keeps_legacy_unknown_forked_and_claimed_uploads_even_with_a_deleted_owner() {
        let scratch = Scratch::new();
        let store = open(&scratch.0);
        let now = now_ms();
        let later = now + TTL_MS + 60_000;
        for kind in ["legacy", "unknown", "fork", "claimed", "unexpected"] {
            let upload = store
                .store(now, Limits::default(), "phone", kind, vec![4])
                .await
                .fine();
            let path = Path::new(&upload.path);
            let dir = path.parent().unwrap();
            if kind == "legacy" {
                fs::remove_dir(dir.join(retention::OWNERS)).unwrap();
            }
            let register =
                |session| store.for_turn(vec![upload.path.clone()], vec![], "omp", session);
            register(Some(kind.into())).await.unwrap();
            let mut claim = None;
            match kind {
                "unknown" => {
                    register(None).await.unwrap();
                }
                "fork" => store.keep_for_fork("omp", kind.into()).await.unwrap(),
                "claimed" => claim = Some(store.claim("phone", &upload.path).await.fine()),
                "unexpected" => fs::write(dir.join("extra"), [0]).unwrap(),
                _ => {}
            }
            let removed = store
                .sweep_deleted(later, TTL_MS, [owner("omp", kind)].into())
                .await;
            assert_eq!(removed, Removed::default(), "{kind}");
            assert_eq!(fs::read(path).unwrap(), [4]);
            drop(claim);
        }
    }

    #[tokio::test]
    async fn old_uploads_still_limit_disk_use_after_the_daily_cap_resets() {
        let scratch = Scratch::new();
        let store = on_a_small_disk(&scratch);
        let now = now_ms();
        store
            .store(now, Limits::default(), "phone", "retained", vec![1; 1000])
            .await
            .fine();
        let later = now + TTL_MS + 60_000;
        let draft = store
            .begin(later, Limits::default(), "phone", "next", 1)
            .await
            .fine();
        assert_eq!(draft.room.bytes, (9 * GIB - 1000) / 2);
        assert_eq!(store.inner.live_bytes("phone", later, TTL_MS), (0, 1000));
    }

    #[cfg(unix)]
    fn age(path: &Path, to: i64) {
        let at = UNIX_EPOCH + std::time::Duration::from_millis(to as u64);
        fs::File::open(path).unwrap().set_modified(at).unwrap();
    }

    #[tokio::test]
    async fn expiry_preserves_unknown_attachments_and_active_uploads() {
        let scratch = Scratch::new();
        let store = open(&scratch.0);
        let now = now_ms();
        let upload = store
            .store(now, Limits::default(), "phone", "private.txt", vec![1])
            .await
            .fine();
        let mut draft = store
            .begin(now, Limits::default(), "phone", "sending", 1)
            .await
            .fine();
        draft.write(vec![2]).await.fine();
        assert_eq!(store.sweep(now + TTL_MS + 60_000, TTL_MS).await, 0);
        assert_eq!(
            store
                .sweep_deleted(
                    now + TTL_MS + 60_000,
                    TTL_MS,
                    [owner("omp", "other")].into()
                )
                .await,
            Removed::default()
        );
        assert_eq!(fs::read(upload.path).unwrap(), [1]);
        assert_eq!(fs::read(draft.finish().await.fine().path).unwrap(), [2]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_expired_deleted_owners_go_and_a_revoked_device_loses_everything() {
        let scratch = Scratch::new();
        let store = open(&scratch.0);
        let now = 1_900_000_000_000;
        let old = store
            .store(now, Limits::default(), "dev1", "old", vec![1])
            .await
            .fine();
        let fresh = store
            .store(now, Limits::default(), "dev1", "fresh", vec![1])
            .await
            .fine();
        let folder = |upload: &Upload| PathBuf::from(&upload.path).parent().unwrap().to_path_buf();
        age(&folder(&old), now - TTL_MS - 5_000);
        age(&folder(&fresh), now);
        for upload in [&old, &fresh] {
            store
                .for_turn(
                    vec![upload.path.clone()],
                    vec![],
                    "omp",
                    Some("session".into()),
                )
                .await
                .unwrap();
        }
        let removed = store
            .sweep_deleted(now + 1_000, TTL_MS, [owner("omp", "session")].into())
            .await;
        assert_eq!(removed, Removed { count: 1, bytes: 1 });
        assert!(!PathBuf::from(&old.path).exists());
        assert!(PathBuf::from(&fresh.path).exists());
        // Bytes of a folder past the TTL no longer count against the day.
        age(&folder(&fresh), now - TTL_MS - 5_000);
        assert_eq!(store.inner.live_bytes("dev1", now, TTL_MS), (0, 1));
        store.remove_device("dev1").await;
        assert!(!scratch.0.join(FOLDER).join("dev1").exists());
        store.remove_device("dev1").await;
    }

    #[tokio::test]
    async fn a_call_takes_its_devices_upload_once_and_the_upload_is_gone() {
        let scratch = Scratch::new();
        let store = open(&scratch.0);
        let stored = receive(&store, "dev1", form("file", "image.jpeg", &[7, 8, 9]), true)
            .await
            .fine();
        assert_eq!(status(&store.take("dev2", &stored.path).await), 404);
        assert!(PathBuf::from(&stored.path).exists());
        assert_eq!(store.take("dev1", &stored.path).await.fine(), [7, 8, 9]);
        assert!(!PathBuf::from(&stored.path).parent().unwrap().exists());
        let again = store.take("dev1", &stored.path).await;
        assert_eq!(
            (status(&again), again.err().unwrap().message.as_str()),
            (404, "no such upload")
        );
        let root = scratch.0.join(FOLDER);
        for path in [
            root.join("dev1"),
            root.join("dev1/uuid"),
            root.join("dev1/..").join("dev2/x/y"),
            root.join("dev1/a/b/c"),
        ] {
            assert_eq!(
                status(&store.take("dev1", &path.to_string_lossy()).await),
                404,
                "{path:?}"
            );
        }
    }

    /// A body that sends its first bytes and then nothing more, as a phone whose link went mid-upload.
    struct Stalled(Option<Bytes>);

    impl Body for Stalled {
        type Data = Bytes;
        type Error = std::convert::Infallible;

        fn poll_frame(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Result<hyper::body::Frame<Bytes>, Self::Error>>> {
            match self.0.take() {
                Some(head) => std::task::Poll::Ready(Some(Ok(hyper::body::Frame::data(head)))),
                None => std::task::Poll::Pending,
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn bodies_past_the_bound_are_refused_and_a_stalled_one_gives_its_slot_back() {
        let scratch = Scratch::new();
        let store = open(&scratch.0);
        let (content_type, body) = form("file", "a.bin", &[1; 10]);
        let head = Bytes::from(body[..20].to_vec());
        let stalled = |device: &'static str| {
            let (store, content_type, head) =
                (Arc::clone(&store), content_type.clone(), head.clone());
            tokio::spawn(async move {
                store
                    .receive_body(
                        now_ms(),
                        SMALL,
                        device,
                        &headers(&content_type, None),
                        Stalled(Some(head)),
                    )
                    .await
            })
        };
        let reading = [stalled("dev1"), stalled("dev2")];
        while store.inner.bodies.load(Ordering::SeqCst) < SMALL.bodies_max {
            tokio::task::yield_now().await;
        }
        let busy = receive(&store, "dev3", form("file", "b.bin", &[2]), true).await;
        assert_eq!(
            (status(&busy), busy.err().unwrap().message.as_str()),
            (503, "too many uploads at once")
        );
        for task in reading {
            let given_up = task.await.unwrap();
            assert_eq!(
                (status(&given_up), given_up.err().unwrap().message.as_str()),
                (408, "upload stalled")
            );
        }
        assert_eq!(store.inner.bodies.load(Ordering::SeqCst), 0);
        assert!(!scratch.0.join(FOLDER).join("dev1").exists());
        // Their slots and their share of the day are back.
        receive(&store, "dev1", form("file", "b.bin", &[2]), true)
            .await
            .fine();
    }

    #[tokio::test]
    async fn missing_names_the_uploads_that_are_gone_and_nothing_outside_the_store() {
        let scratch = Scratch::new();
        let store = open(&scratch.0);
        let kept = store
            .store(now_ms(), SMALL, "dev1", "kept.pdf", vec![1])
            .await
            .fine();
        let taken = store
            .store(now_ms(), SMALL, "dev1", "계약서.docx", vec![2])
            .await
            .fine();
        store.take("dev1", &taken.path).await.fine();
        let root = scratch.0.join(FOLDER);
        let swept = root.join("dev2").join("some-uuid").join("swept.txt");
        let path = |path: &Path| path.to_string_lossy().into_owned();
        assert_eq!(
            store
                .missing(vec![
                    kept.path.clone(),
                    taken.path.clone(),
                    path(&swept),
                    path(&scratch.0.join("elsewhere.txt")),
                    path(&root),
                    path(&root.join("..").join("outside.txt")),
                ])
                .await,
            ["계약서.docx", "swept.txt"]
        );
    }

    /// The form fed `step` bytes at a time: the file's name and bytes, or None without one.
    fn read_form(
        content_type: &str,
        body: &[u8],
        step: usize,
    ) -> Result<Option<(String, Vec<u8>)>, ()> {
        let mut form = Form::new(content_type)?;
        let mut file: Option<(String, Vec<u8>)> = None;
        for chunk in body.chunks(step) {
            for event in form.push(chunk)? {
                match event {
                    FormEvent::File(name) => file = Some((name, Vec::new())),
                    FormEvent::Bytes(bytes) => file.as_mut().unwrap().1.extend(bytes),
                }
            }
        }
        form.ended().then_some(file).ok_or(())
    }

    #[test]
    fn a_form_is_read_as_a_browser_writes_it_however_it_is_cut() {
        let body = b"preamble\r\n--b\r\nContent-Disposition: form-data; name=\"note\"\r\n\r\nhi\r\n--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a \\\"q\\\".txt\"\r\nContent-Type: text/plain\r\n\r\nline1\r\n--not\r\nline2\r\n--b--\r\nepilogue";
        for step in 1..=body.len() {
            assert_eq!(
                read_form("multipart/form-data; boundary=\"b\"", body, step),
                Ok(Some((
                    "a \"q\".txt".to_owned(),
                    b"line1\r\n--not\r\nline2".to_vec()
                ))),
                "{step}"
            );
        }
        let of = |body| read_form("multipart/form-data; boundary=b", body, 3);
        assert_eq!(of(b"--b--"), Ok(None));
        assert_eq!(of(b"nothing"), Err(()));
        assert_eq!(read_form("multipart/form-data;", b"--b--", 9), Err(()));
    }

    #[test]
    fn a_value_that_is_no_file_cannot_grow_without_end() {
        let mut form = Form::new("multipart/form-data; boundary=b").unwrap();
        form.push(b"--b\r\nContent-Disposition: form-data; name=\"note\"\r\n\r\n")
            .unwrap();
        let chunk = [b'x'; 1024];
        assert!((0..70).any(|_| form.push(&chunk).is_err()));
        assert!(form.held.len() < 4096);
    }

    #[test]
    fn what_follows_a_delimiter_cannot_grow_without_end() {
        let start = |first: &[u8]| {
            let mut form = Form::new("multipart/form-data; boundary=b").unwrap();
            form.push(first).map(|_| form)
        };
        // A few blanks are allowed, as the format says.
        let mut form = start(b"--b \t").unwrap();
        form.push(b" \r\nContent-Disposition: form-data; name=\"file\"; filename=\"a\"\r\n\r\nx")
            .unwrap();
        let chunk = [b' '; 512];
        let mut form = start(b"--b").unwrap();
        assert!((0..3).any(|_| form.push(&chunk).is_err()));
        assert!(form.held.len() <= DELIMITER_BLANKS_MAX + chunk.len());
        assert!(start(&[b"--b".as_slice(), &[b'\t'; 4096], b"\r\n"].concat()).is_err());
        // Nor can an entry's headers, ended or not.
        let headers = [b"--b\r\nX: ".as_slice(), &[b'x'; 70 * 1024]].concat();
        assert!(start(&headers).is_err());
        assert!(start(&[&headers, b"\r\n\r\n".as_slice()].concat()).is_err());
    }

    #[tokio::test]
    async fn a_body_of_blanks_is_refused_before_it_ends() {
        let scratch = Scratch::new();
        let store = open(&scratch.0);
        let mut body = b"--b".to_vec();
        body.resize(4096, b' ');
        let refused = receive(
            &store,
            "dev1",
            ("multipart/form-data; boundary=b".into(), body),
            false,
        )
        .await;
        assert_eq!(status(&refused), 400);
    }

    #[test]
    fn a_device_never_gets_the_disk_and_a_small_file_still_fits_a_full_one() {
        let room = |free, own, others, mine| {
            let disk = Disk {
                free,
                total: 500 * GIB,
                own,
                others,
            };
            allowance(disk, mine)
        };
        assert_eq!(room(102 * GIB, 0, 0, 0), 50 * GIB);
        // What it already sent counts in its half, so the share does not shrink as it sends, written or on its way.
        assert_eq!(room(82 * GIB, 0, 0, 20 * GIB), 30 * GIB);
        assert_eq!(room(102 * GIB, 20 * GIB, 0, 20 * GIB), 30 * GIB);
        // What another device's upload still has to write is not there to give.
        assert_eq!(room(102 * GIB, 0, 60 * GIB, 0), 20 * GIB);
        assert_eq!(room(102 * GIB, 0, 200 * GIB, 0), 0);
        // On a full disk small files go through, together and never to its end.
        assert_eq!(room(GIB, 0, 0, 0), SMALL_BYTES);
        assert_eq!(room(GIB, 0, SMALL_BYTES / 2, 0), SMALL_BYTES / 2);
        assert_eq!(room(GIB, 0, SMALL_BYTES, 0), 0);
        assert_eq!(room(GIB / 4, 0, 0, 0), GIB / 8);
        assert_eq!(room(0, 0, 0, 0), 0);
    }

    /// A store on a disk of 100 GiB with 10 GiB free, of which 1 GiB is kept for everything else.
    fn on_a_small_disk(scratch: &Scratch) -> UploadStore {
        UploadStore {
            inner: Arc::new(Inner {
                root: folder(&scratch.0),
                volume: |_| Some((10 * GIB, 100 * GIB)),
                pending: Mutex::default(),
                retention: Mutex::default(),
                released: AtomicU64::new(0),
                bodies: AtomicUsize::new(0),
            }),
        }
    }

    #[tokio::test]
    async fn devices_uploading_at_once_cannot_together_reserve_more_than_the_disk_has() {
        let scratch = Scratch::new();
        let store = on_a_small_disk(&scratch);
        // Each alone may hold 4.5 GiB.
        let begun = futures_join(
            (0..6)
                .map(|index| {
                    let store = store.clone();
                    tokio::spawn(async move {
                        let device = format!("dev{index}");
                        store
                            .begin(now_ms(), Limits::default(), &device, "a.mov", 4 * GIB)
                            .await
                    })
                })
                .collect(),
        )
        .await;
        for refused in begun.iter().filter(|begun| begun.is_err()) {
            assert_eq!(status(refused), 507);
        }
        let held = |store: &UploadStore| -> u64 {
            let pending = store.inner.pending.relock();
            pending.values().map(|held| held.bytes).sum()
        };
        assert_eq!(held(&store), 4 * GIB, "the second would need 4 of 5 GiB");
        // A growing upload meets the same room as a declared one.
        let mut growing = store
            .begin(now_ms(), Limits::default(), "growing", "b.mov", 0)
            .await
            .fine();
        assert_eq!(growing.room.bytes, 5 * GIB / 2);
        growing.write(vec![1; 1000]).await.fine();
        assert_eq!(held(&store), 4 * GIB + 1000);
        drop(growing);
        // Given back, it is there for the next device.
        drop(begun);
        assert_eq!(held(&store), 0);
        store
            .begin(now_ms(), Limits::default(), "late", "c.mov", 4 * GIB)
            .await
            .fine();
    }

    #[tokio::test]
    async fn a_file_arrives_in_pieces_and_a_dropped_one_leaves_nothing() {
        let scratch = Scratch::new();
        let store = open(&scratch.0);
        let device = scratch.0.join(FOLDER).join("dev1");
        let mut draft = store
            .begin(now_ms(), SMALL, "dev1", "clip.mp4", 0)
            .await
            .fine();
        draft.write(vec![1; 600]).await.fine();
        let held = store.inner.pending.relock()["dev1"];
        // The disk's free space already lacks what is written.
        assert_eq!((held.bytes, held.written), (600, 600));
        assert_eq!(store.inner.live_bytes("dev1", now_ms(), TTL_MS), (0, 0));
        assert_eq!(status(&draft.write(vec![1; 500]).await), 413);
        drop(draft);
        assert!(!device.exists());
        assert!(store.inner.pending.relock().is_empty());

        let mut draft = store
            .begin(now_ms(), SMALL, "dev1", "clip.mp4", 0)
            .await
            .fine();
        draft.write(vec![1; 600]).await.fine();
        draft.write(vec![2; 400]).await.fine();
        let kept = draft.finish().await.fine();
        assert_eq!((kept.name.as_str(), kept.size), ("clip.mp4", 1000));
        assert_eq!(fs::read(&kept.path).unwrap()[599..601], [1, 2]);
        assert_eq!(store.inner.live_bytes("dev1", now_ms(), TTL_MS), (1000, 0));
        let claimed = store.claim("dev1", &kept.path).await.fine();
        assert_eq!(claimed.size, 1000);
        assert!(claimed.path.exists());
        drop(claimed);
        assert!(!Path::new(&kept.path).exists());
    }

    #[tokio::test]
    async fn an_upload_larger_than_the_old_limit_is_written_as_it_arrives() {
        let scratch = Scratch::new();
        let store = open(&scratch.0);
        let bytes: Vec<u8> = (0..30 * 1024 * 1024u32)
            .map(|at| at.to_le_bytes()[1])
            .collect();
        let (content_type, body) = form("file", "record.mov", &bytes);
        let kept = store
            .receive_body(
                now_ms(),
                Limits::default(),
                "dev1",
                &headers(&content_type, Some(body.len())),
                http_body_util::Full::new(Bytes::from(body)),
            )
            .await
            .fine();
        assert_eq!(kept.size, bytes.len() as u64);
        assert!(fs::read(&kept.path).unwrap() == bytes);
    }
}
