//! `fs.mutate`: the Files panel's writes inside a workspace. Create an empty file or a folder, rename an entry in
//! place, move entries into another folder of the project, write an edited text file, or say what to move to the
//! trash (main does that through Electron, on the path this answer validated). An existing target is `exists`, never
//! overwritten; a write whose file changed since the editor loaded it is `changed_on_disk` unless forced. A move
//! answers each entry on its own, so the panel's undo moves back exactly the entries that moved (F02).

use crate::relock::Relock;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use serde_json::Value;

use super::disk;
use super::error::{Codes, NodeError};
use super::order::js_trim;
use crate::server::{Fault, Reply};

struct Params {
    /// The workspace root as main holds it.
    root: String,
    /// The request as the renderer or a peer sent it; validated here. A `write`'s content is the call's `bin`.
    request: Value,
    /// The request's `parent` (create) or `path` (the rest), resolved and confined here; `null` when it escapes
    /// the workspace or is not a string.
    resolved: Option<String>,
    /// The most a write may save (`FS_WRITE_MAX_BYTES`).
    max_write_bytes: u64,
    /// A `move`'s items, each resolved and confined here as `resolved` is.
    resolved_items: Vec<ResolvedItem>,
}

struct ResolvedItem {
    /// The entry to move; `null` when it escapes the workspace.
    path: Option<String>,
    /// The folder it moves into; `null` when it escapes the workspace.
    parent: Option<String>,
    /// An undo's entry as it moved (`Moved::id`): the move is refused when the entry there now is another one.
    id: Option<String>,
    /// An undo's folder the entry left (`Moved::parent_id`): the move is refused when `parent` is another folder now.
    parent_id: Option<String>,
}

/// The most entries one `move` takes: a selection of the panel's tree, which lists at most 2,000 files.
const MAX_MOVE_ITEMS: usize = 2000;

/// `IpcFsMutation`, as its zod schema accepted it.
enum Mutation {
    /// A new file or folder `name` in the resolved `parent`.
    Create { folder: bool, name: String },
    /// An operation on the existing entry the resolved `path` names.
    Existing(Existing),
    /// Move `count` entries, each into its own folder, keeping its name.
    Move { count: usize },
}

enum Existing {
    Rename {
        name: String,
    },
    Trash,
    Write {
        expected_mtime_ms: f64,
        /// SHA-256 of the bytes the editor read or last wrote (`fs.readText` `version`); absent from an older client,
        /// which is held to the time alone.
        expected_version: Option<String>,
        force: bool,
    },
}

/// The zod schema's verdict: an object whose `op` names a variant with the right field types (unknown keys are
/// ignored, `force` is absent or a boolean, `content` is the call's `bin`).
fn parse(request: &Value, has_content: bool) -> Option<Mutation> {
    let request = request.as_object()?;
    let string = |key: &str| request.get(key)?.as_str().map(str::to_owned);
    Some(match request.get("op")?.as_str()? {
        op @ ("createFile" | "createFolder") => {
            string("parent")?;
            Mutation::Create {
                folder: op == "createFolder",
                name: string("name")?,
            }
        }
        "rename" => {
            string("path")?;
            Mutation::Existing(Existing::Rename {
                name: string("name")?,
            })
        }
        "trash" => {
            string("path")?;
            Mutation::Existing(Existing::Trash)
        }
        "move" => {
            let items = request.get("items")?.as_array()?;
            if items.is_empty() || items.len() > MAX_MOVE_ITEMS {
                return None;
            }
            for item in items {
                let item = item.as_object()?;
                item.get("path")?.as_str()?;
                item.get("parent")?.as_str()?;
                for key in ["id", "parentId"] {
                    match item.get(key) {
                        None | Some(Value::Null) | Some(Value::String(_)) => {}
                        Some(_) => return None,
                    }
                }
            }
            Mutation::Move { count: items.len() }
        }
        "write" => {
            string("path")?;
            let force = match request.get("force") {
                None => false,
                Some(Value::Bool(force)) => *force,
                Some(_) => return None,
            };
            if !has_content {
                return None;
            }
            let expected_version = match request.get("expectedVersion") {
                None | Some(Value::Null) => None,
                Some(Value::String(version)) => Some(version.clone()),
                Some(_) => return None,
            };
            Mutation::Existing(Existing::Write {
                expected_mtime_ms: request.get("expectedMtimeMs")?.as_f64()?,
                expected_version,
                force,
            })
        }
        _ => return None,
    })
}

/// One path segment a person typed: no separators, no `.`/`..`, no control characters, nothing to trim, at most
/// 255 UTF-16 units.
fn valid_entry_name(name: &str) -> bool {
    let units = name.encode_utf16().count();
    js_trim(name) == name
        && units > 0
        && units <= 255
        && name != "."
        && name != ".."
        && !name
            .chars()
            .any(|c| c == '/' || c == '\\' || c.is_control())
}

fn is_separator(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

/// `path.join(dir, name)` for a resolved folder and a valid entry name.
fn join(dir: &str, name: &str) -> String {
    if dir.ends_with(is_separator) {
        format!("{dir}{name}")
    } else {
        format!("{dir}{MAIN_SEPARATOR}{name}")
    }
}

/// `path.join(path.dirname(entry), name)`: the sibling `name` of a resolved entry that is not a root.
fn sibling(entry: &str, name: &str) -> String {
    let parent = entry.rfind(is_separator).map_or(0, |at| at + 1);
    format!("{}{name}", &entry[..parent])
}

/// Whether canonical `path` is `root` or lies under it, by whole components: `/ab` is not under `/a`, and every
/// path of the volume is under a root that is the volume's own (`/`, `C:\`), whose spelling already ends in a
/// separator (the TypeScript appended one more and so refused every save in such a workspace).
fn within(root: &std::path::Path, path: &std::path::Path) -> bool {
    path.starts_with(root)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Done {
    /// The created, renamed, written or to-be-trashed entry.
    abs: String,
    /// Main moves `abs` to the trash.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    trash: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    mtime_ms: Option<f64>,
    /// After `write`: SHA-256 of the bytes now on disk, which the next save expects.
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
}

/// One entry of a `move`: where it went (`to`, the entry itself when it was already there), or why it stayed.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Moved {
    /// The entry as resolved here; `null` when it escaped the workspace.
    from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<String>,
    /// The moved entry's identity (`identity`, the root its saves came from: `root_of`), which its undo names.
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    /// The identity of the folder the entry left, which its undo names so it never lands in another folder that took
    /// that folder's name (the F02 release review, blocker 5).
    #[serde(skip_serializing_if = "Option::is_none")]
    parent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<std::borrow::Cow<'static, str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize)]
struct MoveDone {
    moves: Vec<Moved>,
}

fn done(abs: String) -> Result<Reply, Fault> {
    Reply::json(&Done {
        abs,
        trash: false,
        mtime_ms: None,
        version: None,
    })
}

fn escapes() -> Fault {
    Fault::new("path_escapes_workspace", "Path escapes the workspace")
}

fn invalid_name() -> Fault {
    Fault::new("invalid_name", "Invalid name")
}

fn fs_fault(error: NodeError) -> Fault {
    error.fault(Codes::Fs)
}

/// An empty file (never over an existing one) or a folder named `name` in `parent`.
fn create(parent: Option<String>, folder: bool, name: &str) -> Result<Reply, Fault> {
    if !valid_entry_name(name) {
        return Err(invalid_name());
    }
    let dir = parent.ok_or_else(escapes)?;
    if !disk::stat(&dir).map_err(fs_fault)?.is_dir() {
        return Err(Fault::new("not_a_directory", "Not a directory"));
    }
    let abs = join(&dir, name);
    if folder {
        std::fs::create_dir(&abs)
            .map_err(|error| fs_fault(NodeError::new(&error, "mkdir", Some(&abs))))?;
    } else {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&abs)
            .map_err(|error| fs_fault(NodeError::new(&error, "open", Some(&abs))))?;
    }
    done(abs)
}

/// What a write must find on disk before it replaces the file.
enum Expected {
    /// The bytes the editor read or last wrote, by their SHA-256.
    Version(String),
    /// An older client's modification time.
    Mtime(f64),
    /// The conflict bar's Overwrite.
    Any,
}

/// The files this process is writing now: a second Momo writer of the same file waits for the first, then finds the
/// first's bytes on disk and is `changed_on_disk` (two writers never both win).
static WRITING: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<PathBuf, Arc<std::sync::Mutex<()>>>>,
> = std::sync::LazyLock::new(Default::default);

fn changed_on_disk() -> Fault {
    Fault::new(
        "changed_on_disk",
        "The file changed on disk since it was opened",
    )
}

/// The same file, unchanged, by what its metadata says (identity, size, time).
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        a.dev() == b.dev() && a.ino() == b.ino()
    };
    #[cfg(not(unix))]
    let identity = true;
    identity && a.len() == b.len() && disk::mtime_ms(a) == disk::mtime_ms(b)
}

/// The mark of an identity whose birth time the filesystem does not keep: such an identity confirms no file.
const UNKNOWN_BIRTH: &str = ":?";

/// An entry's identity as a move answers it, its undo names it and a save records it: its number on the volume
/// (`dev:ino`, Windows `volume:index`) and its birth time (`stamp`, `UNKNOWN_BIRTH` where the filesystem keeps none).
/// The system gives a freed number to the next new file (at once on Linux), so a number alone is no file; the birth
/// time tells a later file that got it from the one that had it (the review of 1 Dec 2026, B3).
fn identity(number: String, stamp: Option<String>) -> String {
    match stamp {
        Some(stamp) => format!("{number}:{stamp}"),
        None => format!("{number}{UNKNOWN_BIRTH}"),
    }
}

/// A Unix birth time as `seconds.nanoseconds`, as `timespec` holds it (seconds rounded down, before 1970 too).
#[cfg(unix)]
fn unix_stamp(seconds: i64, nanos: u32) -> String {
    format!("{seconds}.{nanos:09}")
}

#[cfg(unix)]
fn system_stamp(time: std::time::SystemTime) -> String {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(since) => unix_stamp(since.as_secs() as i64, since.subsec_nanos()),
        Err(before) => {
            let before = before.duration();
            match before.subsec_nanos() {
                0 => unix_stamp(-(before.as_secs() as i64), 0),
                nanos => unix_stamp(-(before.as_secs() as i64) - 1, 1_000_000_000 - nanos),
            }
        }
    }
}

/// What the saves since gave new identities: each file's identity now to the identity it had when it was first
/// saved (its root), one step whatever the number of saves (B4). A move answers an entry's root (`root_of`), and its
/// undo takes the entry it finds when that entry's root is the one named (`same_entry`), so a file edited and saved
/// after its move still goes back (F02's undo, F01's save). A save moves its file's record to its new identity and
/// drops the old one, which no live file holds any more, so the records are one per file saved, none ever dropped while
/// its file lives: a later file that gets a recorded number is another identity by its birth time, and its own saves
/// never touch this file's record. This process's only: after a restart such an undo is refused as `entry_changed`.
static SAVED_FROM: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, String>>,
> = std::sync::LazyLock::new(Default::default);

/// A save gave the file whose identity was `from` the identity `new`. Identities without a birth time are not
/// recorded: no undo takes them.
fn record_save(from: String, new: String) {
    if from.ends_with(UNKNOWN_BIRTH) || new.ends_with(UNKNOWN_BIRTH) || from == new {
        return;
    }
    let mut saved_from = SAVED_FROM.relock();
    let root = saved_from.remove(&from).unwrap_or(from);
    saved_from.insert(new, root);
}

/// The identity the entry whose identity is now `id` had when it was first saved; itself when it was never saved.
fn root_of(id: String) -> String {
    let saved_from = SAVED_FROM.relock();
    saved_from.get(&id).cloned().unwrap_or(id)
}

/// The entry whose identity is `id` is the one a move answered as `expect`: the same root. An identity without a
/// birth time confirms nothing: a later file may hold its number (B3).
fn same_entry(id: &str, expect: &str) -> bool {
    !id.ends_with(UNKNOWN_BIRTH)
        && !expect.ends_with(UNKNOWN_BIRTH)
        && root_of(id.to_owned()) == expect
}

/// An open file's identity (`identity`), and how many hard links it has.
fn identity_of(file: &std::fs::File) -> std::io::Result<(String, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        let stamp = meta.created().ok().map(system_stamp);
        Ok((
            identity(format!("{}:{}", meta.dev(), meta.ino()), stamp),
            meta.nlink(),
        ))
    }
    #[cfg(not(unix))]
    {
        let (volume, index, links, born) = crate::sys::file_identity_born(file)?;
        Ok((
            identity(format!("{volume}:{index}"), windows_stamp(born)),
            u64::from(links),
        ))
    }
}

/// A Windows creation time (`FILETIME`), none where the volume keeps none.
#[cfg(not(unix))]
fn windows_stamp(born: u64) -> Option<String> {
    (born != 0).then(|| born.to_string())
}

/// The identity of the entry `name` in the open folder `dir`, a link itself and not what it points to.
#[cfg(unix)]
fn identity_at(dir: &rustix::fd::OwnedFd, name: &str, stat: &rustix::fs::Stat) -> String {
    #[cfg(target_os = "macos")]
    let stamp = {
        let _ = (dir, name);
        Some(unix_stamp(stat.st_birthtime, stat.st_birthtime_nsec as u32))
    };
    #[cfg(target_os = "linux")]
    let stamp = rustix::fs::statx(
        dir,
        name,
        rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
        rustix::fs::StatxFlags::BTIME,
    )
    .ok()
    .filter(|statx| statx.stx_mask & rustix::fs::StatxFlags::BTIME.bits() != 0)
    .map(|statx| unix_stamp(statx.stx_btime.tv_sec, statx.stx_btime.tv_nsec));
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let stamp = {
        let _ = (dir, name);
        None
    };
    identity(format!("{}:{}", stat.st_dev, stat.st_ino), stamp)
}

/// Gives the save's temp file `out` (at `temp`) what the file `real` it replaces carries besides its bytes (defect 05,
/// the owner's decision not to drop any silently): its owner and group (before the mode, which a change of owner would
/// strip of its set-id bits), its mode, on Linux its extended attributes (a POSIX ACL among them), on macOS exactly its
/// ACL, its extended attributes, flags and birth time (`sys::copy_metadata`). An error is one it could not carry, and
/// the save stops.
#[cfg(unix)]
fn carry_metadata(
    real: &Path,
    temp: &Path,
    out: &std::fs::File,
    before: &std::fs::Metadata,
) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let made = out.metadata()?;
    if (made.uid(), made.gid()) != (before.uid(), before.gid()) {
        std::os::unix::fs::fchown(out, Some(before.uid()), Some(before.gid()))?;
    }
    out.set_permissions(std::fs::Permissions::from_mode(before.mode() & 0o7777))?;
    #[cfg(target_os = "linux")]
    copy_xattrs(real, out)?;
    #[cfg(target_os = "macos")]
    crate::sys::copy_metadata(real, temp, out, before)?;
    let _ = (real, temp);
    Ok(())
}

/// Linux: every extended attribute of `real` the new file does not already hold alike (its SELinux label, an ACL its
/// folder gave it) is set on `out`; a filesystem without them has none to carry.
#[cfg(target_os = "linux")]
fn copy_xattrs(real: &Path, out: &std::fs::File) -> std::io::Result<()> {
    use rustix::io::Errno;
    /// One xattr call's answer, growing the buffer while it is too small for it.
    fn sized(
        mut read: impl FnMut(&mut [u8]) -> rustix::io::Result<usize>,
    ) -> rustix::io::Result<Vec<u8>> {
        let mut buffer = vec![0; 256];
        loop {
            match read(&mut buffer) {
                Ok(length) => {
                    buffer.truncate(length);
                    return Ok(buffer);
                }
                Err(Errno::RANGE) if buffer.len() < 1 << 24 => buffer.resize(buffer.len() * 4, 0),
                Err(error) => return Err(error),
            }
        }
    }
    let names = match sized(|buffer| rustix::fs::listxattr(real, buffer)) {
        Ok(names) => names,
        Err(Errno::NOTSUP) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for name in names
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
    {
        let value = sized(|buffer| rustix::fs::getxattr(real, name, buffer))?;
        if sized(|buffer| rustix::fs::fgetxattr(out, name, buffer)).is_ok_and(|held| held == value)
        {
            continue;
        }
        rustix::fs::fsetxattr(out, name, &value, rustix::fs::XattrFlags::empty())?;
    }
    Ok(())
}

/// Replaces the regular file `real` (its real path) with `content` only while it still holds what `expected` names
/// (F01, the review of 1 Dec 2026): the new bytes go to a temp file in the same folder, are flushed to the disk, and
/// take the file's place by one rename after the file is checked once more; any failure (a full disk, a quota, a
/// killed process) leaves the original as it was and removes the temp file this call made. The modification time
/// answered is the new bytes' own, read from the temp file before the rename (on Windows from the file just after the
/// replace, which merges into it). What no check can close is another program replacing the file in the moment
/// between the last check and the rename.
///
/// What the rename could not keep is never dropped silently (the re-review of 1 Dec 2026, defects 04 and 05; the
/// owner's decision): a file its owner made read-only (a mode, an attribute, an ACL that denies writing) is not saved
/// (`read_only`), and neither is one with other hard links (`hard_linked`), which the new file would split from. The
/// new file takes what the old one carries besides its bytes: on Unix its owner, group and mode, on Linux its extended
/// attributes (a POSIX ACL among them), on macOS exactly its ACL, its extended attributes, flags and birth time
/// (`carry_metadata`); on Windows
/// `ReplaceFileW` puts it in place with the old one's ACL, attributes, creation time and alternate data streams. A save
/// that cannot carry them fails (`metadata_not_kept`) and leaves the file as it was. Bytes are read only to compare a
/// `Version` and only up to `cap`, the most an editor reads: a file grown past it cannot hold the version (defect 15).
fn write_file(
    real: &Path,
    content: &[u8],
    expected: &Expected,
    cap: u64,
) -> Result<(f64, String), Fault> {
    let spelled = disk::spelled(real);
    let io = |op: &'static str| {
        let spelled = spelled.clone();
        move |error: std::io::Error| fs_fault(NodeError::new(&error, op, Some(&spelled)))
    };
    let lock = {
        let mut writing = WRITING.relock();
        writing.entry(real.to_path_buf()).or_default().clone()
    };
    let held = lock.relock();
    let result = (|| {
        // A folder is no file to save, before anything opens it as one (defect 26).
        let before = std::fs::metadata(real).map_err(io("stat"))?;
        if !before.is_file() {
            return Err(Fault::new("not_a_file", "Not a file"));
        }
        let read_only = || Fault::new("read_only", "The file is read-only");
        // On Windows the file is opened for writing, though only read: the read-only attribute and an ACL that denies
        // writing both refuse it, where the replace would have gone through anyway.
        #[cfg(windows)]
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(real)
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::PermissionDenied => read_only(),
                _ => io("open")(error),
            })?;
        #[cfg(not(windows))]
        let mut file = std::fs::File::open(real).map_err(io("open"))?;
        let (old_id, links) = identity_of(&file).map_err(io("stat"))?;
        if links > 1 {
            return Err(Fault::new(
                "hard_linked",
                "The file has other hard links; saving would separate it from them",
            ));
        }
        #[cfg(unix)]
        if rustix::fs::access(real, rustix::fs::Access::WRITE_OK).is_err() {
            return Err(read_only());
        }
        let unchanged = match expected {
            Expected::Any => true,
            Expected::Mtime(mtime) => disk::mtime_ms(&before) == *mtime,
            Expected::Version(_) if before.len() > cap => false,
            Expected::Version(version) => {
                let mut current = Vec::with_capacity(before.len() as usize);
                std::io::Read::read_to_end(&mut file, &mut current).map_err(io("read"))?;
                crate::sha256_hex(&current) == *version
            }
        };
        drop(file);
        if !unchanged {
            return Err(changed_on_disk());
        }
        let parent = real
            .parent()
            .ok_or_else(|| Fault::new("invalid_path", "No folder"))?;
        let mut suffix = [0_u8; 6];
        crate::sys::random(&mut suffix).map_err(io("open"))?;
        // A short name of its own, whatever the file's (a 255-character name stays saveable, defect 16).
        let temp = parent.join(format!(".momo-save-{}", crate::hex(&suffix)));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            options.mode(before.permissions().mode() & 0o7777);
        }
        // Only a temp file this call made is ever removed: a name that was taken is someone else's (defect 11).
        let out = options.open(&temp).map_err(io("open"))?;
        let written = (|mut out: std::fs::File| {
            std::io::Write::write_all(&mut out, content).map_err(io("write"))?;
            #[cfg(unix)]
            carry_metadata(real, &temp, &out, &before).map_err(|_| {
                Fault::new(
                    "metadata_not_kept",
                    "The file's owner, permissions or attributes could not be kept",
                )
            })?;
            out.sync_all().map_err(io("fsync"))?;
            #[cfg(unix)]
            let after = out.metadata().map_err(io("stat"))?;
            #[cfg(unix)]
            let (new_id, _) = identity_of(&out).map_err(io("stat"))?;
            // Closed before Windows replaces with it (and on Unix as soon as it is in place).
            drop(out);
            // The file still the one the check read: never over bytes someone wrote meanwhile, never a name brought
            // back after it was deleted or renamed.
            let now = std::fs::symlink_metadata(real).map_err(|_| changed_on_disk())?;
            if !same_file(&before, &now) {
                return Err(changed_on_disk());
            }
            #[cfg(unix)]
            {
                std::fs::rename(&temp, real).map_err(io("rename"))?;
                if let Ok(folder) = std::fs::File::open(parent) {
                    let _ = folder.sync_all();
                }
            }
            // The replace merges the old file's ACL, attributes and streams into the new one, so its time and
            // identity are read after it, from the file now at the name.
            #[cfg(windows)]
            let (after, new_id) = {
                crate::sys::replace_file(real, &temp).map_err(io("rename"))?;
                let saved = std::fs::File::open(real).map_err(io("open"))?;
                let after = saved.metadata().map_err(io("stat"))?;
                (after, identity_of(&saved).map_err(io("stat"))?.0)
            };
            record_save(old_id, new_id);
            Ok(disk::mtime_ms(&after))
        })(out);
        if written.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        written.map(|mtime| (mtime, crate::sha256_hex(content)))
    })();
    drop(held);
    let mut writing = WRITING.relock();
    if Arc::strong_count(&lock) <= 2 {
        writing.remove(real);
    }
    result
}

/// Where one entry of a `move` went, with the identities its undo names.
#[derive(Debug)]
struct MovedTo {
    /// The new path, or the source when it was already there.
    to: String,
    /// The entry's identity.
    id: Option<String>,
    /// The identity of the folder it left.
    parent_id: Option<String>,
}

/// An undo whose old folder is another folder now (renamed away, another one given its name).
fn folder_changed() -> Fault {
    Fault::new(
        "folder_changed",
        "The folder it came from is another folder now",
    )
}

/// Move the resolved `source` into the resolved folder `dest`, keeping its name. The source moves as itself (a link
/// moves, not what it points to) but must sit in a folder of the project, the destination must be a folder of the
/// project (through links too), a folder never moves into itself, and nothing already at the target is ever replaced.
/// An undo names the entry (`expect`) and the folder it left (`expect_parent`, which `dest` must still be).
fn move_into(
    real_root: &std::path::Path,
    root: &str,
    source: Option<&str>,
    dest: Option<&str>,
    expect: Option<&str>,
    expect_parent: Option<&str>,
) -> Result<MovedTo, Fault> {
    let (source, dest) = (source.ok_or_else(escapes)?, dest.ok_or_else(escapes)?);
    if source == root {
        return Err(Fault::new(
            "invalid_path",
            "The project folder itself can't move",
        ));
    }
    let parent = &source[..source.rfind(is_separator).map_or(0, |at| at + 1)];
    let name = &source[parent.len()..];
    let gone = || Fault::new("file_not_found", "File not found");
    #[cfg(unix)]
    {
        use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags};
        // Both folders are opened once and every check and the move itself go through those handles, so a folder
        // swapped for a link meanwhile can never be where the entry lands (the review of 1 Dec 2026).
        let open_dir = |path: &str| {
            rustix::fs::open(
                if path.is_empty() { "." } else { path },
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|errno| fs_fault(NodeError::new(&errno.into(), "open", Some(path))))
        };
        let from_dir = open_dir(parent)?;
        let folder_identity = |dir: &rustix::fd::OwnedFd| {
            rustix::fs::fstat(dir)
                .map(|stat| format!("{}:{}", stat.st_dev, stat.st_ino))
                .map_err(|errno| fs_fault(NodeError::new(&errno.into(), "stat", None)))
        };
        let parent_id = folder_identity(&from_dir)?;
        let real_parent = dir_path(&from_dir)?;
        if !within(real_root, &real_parent) {
            return Err(escapes());
        }
        let from =
            rustix::fs::statat(&from_dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| gone())?;
        let id = root_of(identity_at(&from_dir, name, &from));
        if expect.is_some_and(|expect| !same_entry(&id, expect)) {
            return Err(Fault::new(
                "entry_changed",
                "Another entry is at this place now",
            ));
        }
        let to_dir = open_dir(dest).map_err(|fault| {
            if fault.code == "io" && disk::stat(dest).is_ok_and(|meta| !meta.is_dir()) {
                Fault::new("not_a_directory", "Not a directory")
            } else {
                fault
            }
        })?;
        // The folder is checked through the handle the entry moves into, so it cannot change between check and move.
        if let Some(expect) = expect_parent
            && folder_identity(&to_dir)? != expect
        {
            return Err(folder_changed());
        }
        let real_dest = dir_path(&to_dir)?;
        if !within(real_root, &real_dest) {
            return Err(escapes());
        }
        let is_dir =
            rustix::fs::FileType::from_raw_mode(from.st_mode) == rustix::fs::FileType::Directory;
        if is_dir && real_dest.starts_with(real_parent.join(name)) {
            return Err(Fault::new(
                "invalid_path",
                "A folder can't move into itself",
            ));
        }
        // Already in that folder (another spelling of the folder itself, as on a case-insensitive disk); a hard link
        // of the same file in another folder is no such case and meets the existing name below.
        if real_dest == real_parent {
            return Ok(MovedTo {
                to: source.to_owned(),
                id: Some(id),
                parent_id: Some(parent_id),
            });
        }
        let target = join(dest, name);
        // Never over an entry that is there, even one made between any check and this call.
        rustix::fs::renameat_with(&from_dir, name, &to_dir, name, RenameFlags::NOREPLACE).map_err(
            |errno| {
                if errno == rustix::io::Errno::EXIST {
                    Fault::new("exists", "A file with that name already exists")
                } else {
                    fs_fault(NodeError::with_dest(
                        &errno.into(),
                        "rename",
                        Some(source),
                        Some(&target),
                    ))
                }
            },
        )?;
        Ok(MovedTo {
            to: target,
            id: Some(id),
            parent_id: Some(parent_id),
        })
    }
    #[cfg(not(unix))]
    {
        let from = disk::lstat(source).map_err(|_| gone())?;
        // The entry itself (a link never followed): its volume and index are its identity, which an undo names, so
        // a file that took the moved one's name is never moved back in its place (the review of 1 Dec 2026, 12).
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_SHARE_READ: u32 = 0x1;
        const FILE_SHARE_WRITE: u32 = 0x2;
        let folder_identity = |file: &std::fs::File, path: &str| {
            crate::sys::file_identity(file)
                .map(|(volume, index, _)| format!("{volume}:{index}"))
                .map_err(|error| fs_fault(NodeError::new(&error, "stat", Some(path))))
        };
        let id = {
            let entry = std::fs::OpenOptions::new()
                .access_mode(0)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(source)
                .map_err(|_| gone())?;
            let (volume, index, _, born) = crate::sys::file_identity_born(&entry)
                .map_err(|error| fs_fault(NodeError::new(&error, "stat", Some(source))))?;
            root_of(identity(format!("{volume}:{index}"), windows_stamp(born)))
        };
        if expect.is_some_and(|expect| !same_entry(&id, expect)) {
            return Err(Fault::new(
                "entry_changed",
                "Another entry is at this place now",
            ));
        }
        let real_parent = disk::realpath(parent).map_err(fs_fault)?;
        if !within(real_root, &real_parent) {
            return Err(escapes());
        }
        let parent_id = {
            let folder = std::fs::OpenOptions::new()
                .access_mode(0)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(parent)
                .map_err(|error| fs_fault(NodeError::new(&error, "open", Some(parent))))?;
            folder_identity(&folder, parent)?
        };
        // The destination folder stays open, shared for reading and writing but not for deleting, until the entry is
        // in it: it cannot be renamed away (and another folder given its name) between the check below and the move.
        let to_dir = std::fs::OpenOptions::new()
            .access_mode(0)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(dest)
            .map_err(|error| fs_fault(NodeError::new(&error, "open", Some(dest))))?;
        if let Some(expect) = expect_parent
            && folder_identity(&to_dir, dest)? != expect
        {
            return Err(folder_changed());
        }
        let real_dest = disk::realpath(dest).map_err(fs_fault)?;
        if !within(real_root, &real_dest) {
            return Err(escapes());
        }
        if !disk::stat(dest).map_err(fs_fault)?.is_dir() {
            return Err(Fault::new("not_a_directory", "Not a directory"));
        }
        if from.is_dir() && real_dest.starts_with(real_parent.join(name)) {
            return Err(Fault::new(
                "invalid_path",
                "A folder can't move into itself",
            ));
        }
        if real_dest == real_parent {
            return Ok(MovedTo {
                to: source.to_owned(),
                id: Some(id),
                parent_id: Some(parent_id),
            });
        }
        let target = join(dest, name);
        // A hard link of the same file already at the name: MoveFileExW reports success and moves nothing, so it would
        // read as moved. Any entry there is a taken name.
        if disk::lstat(&target).is_ok() {
            return Err(Fault::new("exists", "A file with that name already exists"));
        }
        // MoveFileExW without MOVEFILE_REPLACE_EXISTING: an entry there is refused, never replaced.
        crate::sys::rename_no_replace(std::path::Path::new(source), std::path::Path::new(&target))
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    Fault::new("exists", "A file with that name already exists")
                } else {
                    fs_fault(NodeError::with_dest(
                        &error,
                        "rename",
                        Some(source),
                        Some(&target),
                    ))
                }
            })?;
        drop(to_dir);
        Ok(MovedTo {
            to: target,
            id: Some(id),
            parent_id: Some(parent_id),
        })
    }
}

/// The real path of an open folder (macOS `F_GETPATH`, Linux `/proc/self/fd`).
#[cfg(unix)]
fn dir_path(dir: &rustix::fd::OwnedFd) -> Result<PathBuf, Fault> {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStringExt;
        rustix::fs::getpath(dir)
            .map(|path| PathBuf::from(std::ffi::OsString::from_vec(path.into_bytes())))
            .map_err(|errno| fs_fault(NodeError::new(&errno.into(), "open", None)))
    }
    #[cfg(not(target_os = "macos"))]
    {
        use rustix::fd::AsRawFd;
        std::fs::read_link(format!("/proc/self/fd/{}", dir.as_raw_fd()))
            .map_err(|error| fs_fault(NodeError::new(&error, "open", None)))
    }
}

/// Every item of a `move`, in order; one that fails never stops the rest.
fn move_each(root: &str, items: &[ResolvedItem]) -> Result<Reply, Fault> {
    let real_root = disk::realpath(root).map_err(fs_fault)?;
    let moves = items
        .iter()
        .map(|item| {
            match move_into(
                &real_root,
                root,
                item.path.as_deref(),
                item.parent.as_deref(),
                item.id.as_deref(),
                item.parent_id.as_deref(),
            ) {
                Ok(moved) => Moved {
                    from: item.path.clone(),
                    to: Some(moved.to),
                    id: moved.id,
                    parent_id: moved.parent_id,
                    code: None,
                    error: None,
                },
                Err(fault) => Moved {
                    from: item.path.clone(),
                    to: None,
                    id: None,
                    parent_id: None,
                    code: Some(fault.code),
                    error: Some(fault.message),
                },
            }
        })
        .collect();
    Reply::json(&MoveDone { moves })
}

fn mutate_resolved(params: Params, bytes: Option<Vec<u8>>) -> Result<Reply, Fault> {
    let Some(mutation) = parse(&params.request, bytes.is_some()) else {
        return Err(Fault::new("invalid_path", "Invalid file operation"));
    };
    let existing = match mutation {
        Mutation::Create { folder, name } => return create(params.resolved, folder, &name),
        Mutation::Move { count } => {
            if params.resolved_items.len() != count {
                return Err(Fault::new("invalid_path", "Invalid file operation"));
            }
            return move_each(&params.root, &params.resolved_items);
        }
        Mutation::Existing(existing) => existing,
    };
    let source = params.resolved.ok_or_else(escapes)?;
    if source == params.root {
        return Err(Fault::new(
            "invalid_path",
            "The project folder itself can't change here",
        ));
    }
    if disk::lstat(&source).is_err() {
        return Err(Fault::new("file_not_found", "File not found"));
    }
    match existing {
        Existing::Trash => {
            // The entry itself may be a link (it goes, not what it points to), but its folder is followed to where
            // it really is, must lie in the project, and is the path main hands the trash: a folder swapped for a
            // link after this check is not followed out of the project (the review of 1 Dec 2026).
            let at = source.rfind(is_separator).map_or(0, |at| at + 1);
            let real_root = disk::realpath(&params.root).map_err(fs_fault)?;
            let real_parent = disk::realpath(&source[..at]).map_err(fs_fault)?;
            if !within(&real_root, &real_parent) {
                return Err(escapes());
            }
            Reply::json(&Done {
                abs: disk::spelled(&real_parent.join(&source[at..])),
                trash: true,
                mtime_ms: None,
                version: None,
            })
        }
        Existing::Write {
            expected_mtime_ms,
            expected_version,
            force,
        } => {
            // Through a symlink only when its target is inside the project too.
            let real_root = disk::realpath(&params.root).map_err(fs_fault)?;
            let real_source = disk::realpath(&source).map_err(fs_fault)?;
            if !within(&real_root, &real_source) {
                return Err(escapes());
            }
            let content = bytes.unwrap_or_default();
            if content.len() as u64 > params.max_write_bytes {
                return Err(Fault::new(
                    "file_too_large",
                    "The file is too large to save here",
                ));
            }
            let expected = if force {
                Expected::Any
            } else if let Some(version) = expected_version {
                Expected::Version(version)
            } else {
                Expected::Mtime(expected_mtime_ms)
            };
            let (mtime_ms, version) =
                write_file(&real_source, &content, &expected, params.max_write_bytes)?;
            Reply::json(&Done {
                abs: source,
                trash: false,
                mtime_ms: Some(mtime_ms),
                version: Some(version),
            })
        }
        Existing::Rename { name } => {
            if !valid_entry_name(&name) {
                return Err(invalid_name());
            }
            let target = sibling(&source, &name);
            if target == source {
                return done(source);
            }
            // A case-only rename finds the source itself on a case-insensitive disk; anything else there is taken.
            if disk::lstat(&target).is_ok() {
                let from = disk::lstat(&source).map_err(fs_fault)?;
                let to = disk::lstat(&target).map_err(fs_fault)?;
                if !disk::same_entry(&from, &to, &source, &target) {
                    return Err(Fault::new("exists", "A file with that name already exists"));
                }
            }
            std::fs::rename(&source, &target).map_err(|error| {
                fs_fault(NodeError::with_dest(
                    &error,
                    "rename",
                    Some(&source),
                    Some(&target),
                ))
            })?;
            done(target)
        }
    }
}

/// Resolve and apply one workspace edit. A trash request returns the checked path for the OS.
pub(super) fn local_edit(root: String, mut request: Value) -> Result<Value, Fault> {
    let target = if matches!(request["op"].as_str(), Some("createFile" | "createFolder")) {
        &request["parent"]
    } else {
        &request["path"]
    };
    let resolved = target
        .as_str()
        .and_then(|s| super::workspace::within(&root, s).ok());
    let content = if request["op"] == "write" {
        match request.get_mut("content").map(Value::take) {
            Some(Value::String(s)) => Some(s.into_bytes()),
            _ => None,
        }
    } else {
        None
    };
    let items = request["items"]
        .as_array()
        .filter(|items| request["op"] == "move" && items.len() <= MAX_MOVE_ITEMS);
    let resolved_items = items
        .into_iter()
        .flatten()
        .map(|item| {
            let within = |key: &str| super::workspace::within(&root, item[key].as_str()?).ok();
            ResolvedItem {
                path: within("path"),
                parent: within("parent"),
                id: item["id"].as_str().map(str::to_owned),
                parent_id: item["parentId"].as_str().map(str::to_owned),
            }
        })
        .collect();
    let names: Vec<_> = items
        .into_iter()
        .flatten()
        .map(|item| item["path"].clone())
        .collect();
    let params = Params {
        root: root.clone(),
        request,
        resolved: resolved.clone(),
        resolved_items,
        max_write_bytes: super::workspace::WRITE_MAX as u64,
    };
    let answer = mutate_resolved(params, content)?;
    let mut result: Value = serde_json::from_str(answer.result.get()).map_err(Fault::internal)?;
    if let Some(moves) = result.get_mut("moves").and_then(Value::as_array_mut) {
        for (moved, path) in moves.iter_mut().zip(names) {
            let object = moved.as_object_mut().expect("move result");
            object.remove("from");
            object.insert("path".into(), path);
            if let Some(to) = moved["to"].as_str() {
                moved["to"] = super::workspace::relative(&root, to).into();
            } else if moved["code"] == "io" {
                moved.as_object_mut().unwrap().remove("code");
            }
        }
    } else {
        let object = result.as_object_mut().expect("edit result");
        let abs = object
            .remove("abs")
            .ok_or_else(|| Fault::internal("Missing edited path"))?;
        let path = if object.remove("trash").is_some() {
            // Trash the checked real path but report the user's own spelling inside the workspace.
            object.insert("trashPath".into(), abs);
            resolved.as_deref().ok_or_else(escapes)?
        } else {
            abs.as_str()
                .ok_or_else(|| Fault::internal("Invalid edited path"))?
        };
        result["path"] = super::workspace::relative(&root, path).into();
    }
    result["ok"] = true.into();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_names_as_the_typescript_did() {
        for good in ["a.ts", "...", "a b", "é", "😀", &"x".repeat(255)] {
            assert!(valid_entry_name(good), "{good:?}");
        }
        for bad in [
            "",
            ".",
            "..",
            " x",
            "x\u{feff}",
            "a/b",
            "a\\b",
            "a\u{7}",
            "a\u{85}b",
            &"x".repeat(256),
            &"😀".repeat(128),
        ] {
            assert!(!valid_entry_name(bad), "{bad:?}");
        }
        assert!(valid_entry_name(&"😀".repeat(127)));
    }

    #[test]
    fn accepts_what_the_schema_accepted() {
        let ok = |request: Value, content: bool| parse(&request, content).is_some();
        assert!(ok(
            serde_json::json!({"op": "createFile", "parent": "", "name": "x", "extra": 1}),
            false
        ));
        assert!(ok(serde_json::json!({"op": "trash", "path": "a"}), false));
        assert!(ok(
            serde_json::json!({"op": "write", "path": "a", "expectedMtimeMs": 1.5}),
            true
        ));
        assert!(!ok(
            serde_json::json!({"op": "write", "path": "a", "expectedMtimeMs": 1.5}),
            false
        ));
        assert!(!ok(
            serde_json::json!({"op": "write", "path": "a", "expectedMtimeMs": 1, "force": null}),
            true
        ));
        assert!(!ok(serde_json::json!({"op": "rename", "path": "a"}), false));
        assert!(!ok(serde_json::json!({"op": "delete", "path": "a"}), false));
        assert!(!ok(serde_json::json!(["op"]), false));
        assert!(!ok(
            serde_json::json!({"op": "createFile", "parent": 1, "name": "x"}),
            false
        ));
    }

    #[test]
    fn reads_the_time_main_sends_to_the_bit() {
        // `{time}` writes the digits JavaScript's `JSON.stringify` does: the shortest that read back the same.
        let changed: Vec<f64> = (0..1_000_000_000_u32)
            .step_by(999_983)
            .map(|nanos| 1_762_920_000_000.0 + f64::from(nanos) / 1_000_000.0)
            .filter(|time| {
                let request: Value = serde_json::from_str(&format!(
                    r#"{{"op":"write","path":"a","expectedMtimeMs":{time}}}"#
                ))
                .unwrap();
                let Some(Mutation::Existing(Existing::Write {
                    expected_mtime_ms, ..
                })) = parse(&request, true)
                else {
                    panic!("a write")
                };
                expected_mtime_ms.to_bits() != time.to_bits()
            })
            .collect();
        assert_eq!(
            changed,
            Vec::<f64>::new(),
            "times that reached the write changed"
        );
    }

    #[cfg(unix)]
    #[test]
    fn joins_as_node_path_does() {
        assert_eq!(join("/w", "a"), "/w/a");
        assert_eq!(join("/", "a"), "/a");
        assert_eq!(sibling("/w/src/a.ts", "b.ts"), "/w/src/b.ts");
        assert_eq!(sibling("/a", "b"), "/b");
    }

    /// A project with `a.txt`, `b.txt`, `src/b.txt` (another b) and `dest/`, in a fresh temp folder.
    fn project() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let root = disk::spelled(&disk::realpath(dir.path().to_str().unwrap()).unwrap());
        for (file, text) in [("a.txt", "A"), ("b.txt", "B"), ("src/b.txt", "src B")] {
            let path = std::path::Path::new(&root).join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        std::fs::create_dir(std::path::Path::new(&root).join("dest")).unwrap();
        (dir, root)
    }

    fn at(root: &str, rel: &str) -> Option<String> {
        Some(join(root, &rel.replace('/', std::path::MAIN_SEPARATOR_STR)))
    }

    fn item(root: &str, path: &str, parent: &str) -> ResolvedItem {
        ResolvedItem {
            id: None,
            parent_id: None,
            path: at(root, path),
            parent: if parent.is_empty() {
                Some(root.to_owned())
            } else {
                at(root, parent)
            },
        }
    }

    fn moved(root: &str, items: &[ResolvedItem]) -> Vec<(Option<String>, Option<String>)> {
        let real_root = disk::realpath(root).unwrap();
        items
            .iter()
            .map(|item| {
                match move_into(
                    &real_root,
                    root,
                    item.path.as_deref(),
                    item.parent.as_deref(),
                    item.id.as_deref(),
                    item.parent_id.as_deref(),
                ) {
                    Ok(moved) => (Some(moved.to), None),
                    Err(fault) => (None, Some(fault.code.into_owned())),
                }
            })
            .collect()
    }

    /// Every file under `root`, relative and `/`-separated, with its text.
    fn files(root: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut stack = vec![std::path::PathBuf::from(root)];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let meta = std::fs::symlink_metadata(&path).unwrap();
                if meta.is_dir() {
                    stack.push(path);
                } else if meta.is_file() {
                    let rel = path
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/");
                    out.push((rel, std::fs::read_to_string(&path).unwrap()));
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn a_move_answers_each_entry_and_a_collision_or_a_failure_stops_only_its_own() {
        let (_dir, root) = project();
        let before = files(&root);
        std::fs::write(std::path::Path::new(&root).join("dest/b.txt"), "taken").unwrap();
        let items = [
            item(&root, "a.txt", "dest"),
            item(&root, "b.txt", "dest"),
            item(&root, "missing.txt", "dest"),
            item(&root, "src", "dest"),
        ];
        let result = moved(&root, &items);
        assert_eq!(result[0], (at(&root, "dest/a.txt"), None));
        assert_eq!(result[1], (None, Some("exists".into())));
        assert_eq!(result[2], (None, Some("file_not_found".into())));
        assert_eq!(result[3], (at(&root, "dest/src"), None));
        assert_eq!(
            std::fs::read_to_string(at(&root, "dest/b.txt").unwrap()).unwrap(),
            "taken"
        );
        // Undo moves back only what moved: each `to` into its old folder.
        let undo = [item(&root, "dest/a.txt", ""), item(&root, "dest/src", "")];
        assert_eq!(
            moved(&root, &undo),
            vec![(at(&root, "a.txt"), None), (at(&root, "src"), None)]
        );
        std::fs::remove_file(at(&root, "dest/b.txt").unwrap()).unwrap();
        assert_eq!(files(&root), before);
    }

    #[test]
    fn a_move_never_leaves_the_project_or_goes_into_itself() {
        let (_dir, root) = project();
        let outside = tempfile::tempdir().unwrap();
        let outside_path = outside.path().to_str().unwrap().to_owned();
        let result = moved(
            &root,
            &[
                ResolvedItem {
                    id: None,
                    parent_id: None,
                    path: None,
                    parent: at(&root, "dest"),
                },
                ResolvedItem {
                    id: None,
                    parent_id: None,
                    path: at(&root, "a.txt"),
                    parent: None,
                },
                ResolvedItem {
                    id: None,
                    parent_id: None,
                    path: Some(root.clone()),
                    parent: at(&root, "dest"),
                },
                item(&root, "src", "src"),
                item(&root, "dest", "dest"),
                item(&root, "a.txt", "b.txt"),
                item(&root, "a.txt", ""),
            ],
        );
        let codes: Vec<_> = result.iter().map(|(_, code)| code.clone()).collect();
        assert_eq!(
            codes,
            vec![
                Some("path_escapes_workspace".into()),
                Some("path_escapes_workspace".into()),
                Some("invalid_path".into()),
                Some("invalid_path".into()),
                Some("invalid_path".into()),
                Some("not_a_directory".into()),
                None,
            ]
        );
        // Already in its folder: answered as itself, nothing moved.
        assert_eq!(result[6].0, at(&root, "a.txt"));
        assert!(std::fs::read_dir(&outside_path).unwrap().next().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_moves_as_itself_and_a_linked_folder_outside_is_no_destination() {
        let (_dir, root) = project();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "theirs").unwrap();
        std::os::unix::fs::symlink(at(&root, "src").unwrap(), at(&root, "link-in").unwrap())
            .unwrap();
        std::os::unix::fs::symlink(outside.path(), at(&root, "link-out").unwrap()).unwrap();
        let result = moved(
            &root,
            &[
                item(&root, "link-in", "dest"),
                item(&root, "a.txt", "link-out"),
                item(&root, "link-out/secret.txt", "dest"),
                // The link moved first: its new place is still a way into `src`.
                item(&root, "a.txt", "dest/link-in"),
            ],
        );
        assert_eq!(result[0], (at(&root, "dest/link-in"), None));
        assert!(
            std::fs::symlink_metadata(at(&root, "dest/link-in").unwrap())
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(result[1], (None, Some("path_escapes_workspace".into())));
        assert_eq!(result[2], (None, Some("path_escapes_workspace".into())));
        // A link to a folder of the project is a destination, through the link.
        assert_eq!(result[3], (at(&root, "dest/link-in/a.txt"), None));
        assert_eq!(
            std::fs::read_to_string(at(&root, "src/a.txt").unwrap()).unwrap(),
            "A"
        );
        assert_eq!(
            std::fs::read_to_string(outside.path().join("secret.txt")).unwrap(),
            "theirs"
        );
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 1);
    }

    /// `id`'s number with another birth time: a later file that got the number.
    fn reborn(id: &str) -> String {
        let number = &id[..id.rfind(':').unwrap()];
        format!("{number}:7.000000007")
    }

    #[test]
    fn an_identity_is_its_number_and_birth_and_one_without_a_birth_confirms_nothing() {
        // B3 (the review of 1 Dec 2026): the identity a move answered was `dev:ino`, so a later file that got the
        // number passed for the moved one.
        let (_dir, root) = project();
        let file = PathBuf::from(at(&root, "a.txt").unwrap());
        let (id, _) = identity_of(&std::fs::File::open(&file).unwrap()).unwrap();
        assert!(!id.ends_with(UNKNOWN_BIRTH), "{id}");
        assert_eq!(id.matches(':').count(), 2, "{id}");
        assert!(same_entry(&id, &id));
        assert!(!same_entry(&reborn(&id), &id));
        // Where the filesystem keeps no birth time, not even the same number is taken for the file.
        let unknown = identity("1:2".to_owned(), None);
        assert!(!same_entry(&unknown, &unknown));
        // The move answers what `identity_of` reads, through the folder it opened.
        let (_, moved) = move_to_dest(&root, "a.txt");
        assert_eq!(moved, id);
        #[cfg(unix)]
        {
            assert_eq!(system_stamp(std::time::UNIX_EPOCH), "0.000000000");
            let before = std::time::UNIX_EPOCH - std::time::Duration::from_millis(1500);
            assert_eq!(system_stamp(before), "-2.500000000");
        }
    }

    /// What `fs.readText` names as a file's version.
    fn version_of(path: &Path) -> String {
        crate::sha256_hex(&std::fs::read(path).unwrap())
    }

    #[test]
    fn a_write_replaces_the_file_only_while_it_holds_the_version_the_editor_read() {
        let (_dir, root) = project();
        let file = PathBuf::from(at(&root, "a.txt").unwrap());
        let read = version_of(&file);
        let (mtime, version) =
            write_file(&file, b"mine", &Expected::Version(read.clone()), u64::MAX).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"mine");
        assert_eq!(version, version_of(&file));
        // The time answered is the new bytes' own.
        assert_eq!(mtime, disk::mtime_ms(&std::fs::metadata(&file).unwrap()));
        // Another writer that read the old version loses, whatever the time says, and changes nothing.
        let lost = write_file(&file, b"theirs", &Expected::Version(read), u64::MAX).unwrap_err();
        assert_eq!(lost.code, "changed_on_disk");
        assert_eq!(std::fs::read(&file).unwrap(), b"mine");
        // A file deleted meanwhile is never brought back under its old name.
        std::fs::remove_file(&file).unwrap();
        assert!(write_file(&file, b"again", &Expected::Version(version), u64::MAX).is_err());
        assert!(!file.exists());
        // No temp file is left beside it either way.
        let left: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains("momo-save"))
            .collect();
        assert_eq!(left, Vec::<String>::new());
    }

    #[test]
    fn two_writers_of_one_version_never_both_win() {
        let (_dir, root) = project();
        let file = PathBuf::from(at(&root, "b.txt").unwrap());
        for round in 0..12 {
            let read = version_of(&file);
            let results: Vec<_> = ["left", "right"]
                .map(|side| {
                    let (file, read) = (file.clone(), read.clone());
                    std::thread::spawn(move || {
                        write_file(
                            &file,
                            format!("{side} {round}").as_bytes(),
                            &Expected::Version(read),
                            u64::MAX,
                        )
                    })
                })
                .into_iter()
                .map(|thread| thread.join().unwrap())
                .collect();
            let wins: Vec<_> = results.iter().filter(|result| result.is_ok()).collect();
            assert_eq!(wins.len(), 1, "round {round}");
            let on_disk = std::fs::read_to_string(&file).unwrap();
            assert!(on_disk == format!("left {round}") || on_disk == format!("right {round}"));
            let (_, version) = wins[0].as_ref().unwrap();
            assert_eq!(*version, version_of(&file));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_write_leaves_the_original_bytes() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, root) = project();
        let folder = std::path::Path::new(&root).join("src");
        let file = folder.join("b.txt");
        let read = version_of(&file);
        // A folder that takes no new file stands in for a full disk: the new bytes cannot be written beside it.
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
        let failed = write_file(&file, b"never", &Expected::Version(read), u64::MAX);
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(failed.is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"src B");
    }

    /// A save as the editor makes it.
    fn save(file: &Path, content: &[u8], expected: Expected) -> Result<(f64, String), Fault> {
        write_file(file, content, &expected, u64::MAX)
    }

    fn read_of(file: &Path) -> Expected {
        Expected::Version(version_of(file))
    }

    #[test]
    fn a_read_only_file_is_not_saved_and_says_why() {
        // Defect 04: the temp-and-rename save replaced a file its owner had made read-only.
        let (_dir, root) = project();
        let file = PathBuf::from(at(&root, "a.txt").unwrap());
        let mut permissions = std::fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&file, permissions.clone()).unwrap();
        let refused = save(&file, b"edited", read_of(&file));
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(&file, permissions).unwrap();
        assert_eq!(refused.unwrap_err().code, "read_only");
        assert_eq!(std::fs::read(&file).unwrap(), b"A");
    }

    #[test]
    fn a_file_with_other_hard_links_is_not_split_from_them() {
        // Defect 05: the save gave the name a new file, so every other link kept the old bytes.
        let (_dir, root) = project();
        let file = PathBuf::from(at(&root, "a.txt").unwrap());
        let alias = PathBuf::from(at(&root, "src/alias.txt").unwrap());
        std::fs::hard_link(&file, &alias).unwrap();
        let refused = save(&file, b"edited", read_of(&file));
        assert_eq!(refused.unwrap_err().code, "hard_linked");
        assert_eq!(std::fs::read(&file).unwrap(), b"A");
        assert_eq!(std::fs::read(&alias).unwrap(), b"A");
    }

    #[test]
    fn a_file_with_the_longest_name_saves() {
        // Defect 16: the temp file's name carried the whole original name and passed the 255 limit.
        let (_dir, root) = project();
        let name = format!("{}.md", "n".repeat(240));
        let file = std::path::Path::new(&root).join(&name);
        std::fs::write(&file, "long").unwrap();
        save(&file, b"saved", read_of(&file)).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"saved");
    }

    #[cfg(windows)]
    #[test]
    fn a_file_its_acl_makes_read_only_is_not_saved() {
        // Defect 04 on Windows: an ACL that denies writing, with no read-only attribute, still let the rename replace
        // the file (the folder allowed deleting it).
        let (_dir, root) = project();
        let file = PathBuf::from(at(&root, "a.txt").unwrap());
        let icacls = |args: &[&str]| {
            let status = std::process::Command::new("icacls")
                .arg(&file)
                .args(args)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success());
        };
        // Everyone (S-1-1-0) may not write the data.
        icacls(&["/deny", "*S-1-1-0:(WD,AD)"]);
        let refused = save(&file, b"edited", read_of(&file));
        icacls(&["/remove:d", "*S-1-1-0"]);
        assert_eq!(refused.unwrap_err().code, "read_only");
        assert_eq!(std::fs::read(&file).unwrap(), b"A");
    }

    #[cfg(windows)]
    #[test]
    fn a_save_keeps_the_streams_and_attributes_beside_the_bytes() {
        // Defect 05 on Windows: the rename gave the name a new file, dropping the old one's alternate data streams (a
        // download's Zone.Identifier, a tool's notes) and attributes such as hidden.
        use std::os::windows::fs::MetadataExt;
        const HIDDEN: u32 = 0x2;
        let (_dir, root) = project();
        let file = PathBuf::from(at(&root, "a.txt").unwrap());
        let stream = PathBuf::from(format!("{}:note", file.display()));
        std::fs::write(&stream, "kept").unwrap();
        let status = std::process::Command::new("attrib")
            .arg("+h")
            .arg(&file)
            .status()
            .unwrap();
        assert!(status.success());
        let (mtime, _) = save(&file, b"edited", read_of(&file)).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"edited");
        assert_eq!(std::fs::read(&stream).unwrap(), b"kept");
        let meta = std::fs::metadata(&file).unwrap();
        assert_ne!(meta.file_attributes() & HIDDEN, 0);
        // The time answered is still the saved file's own, so the disk watch takes it as this save's echo.
        assert_eq!(mtime, disk::mtime_ms(&meta));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_save_keeps_the_extended_attributes() {
        // Defect 05 on Linux: the rename gave the name a new file without the old one's extended attributes (its
        // POSIX ACL among them).
        let (_dir, root) = project();
        let file = PathBuf::from(at(&root, "a.txt").unwrap());
        match rustix::fs::setxattr(&file, "user.momo", b"kept", rustix::fs::XattrFlags::empty()) {
            Ok(()) => {}
            // A filesystem without user attributes (tmpfs on an old kernel) has nothing to keep.
            Err(rustix::io::Errno::NOTSUP) => return,
            Err(error) => panic!("{error}"),
        }
        save(&file, b"edited", read_of(&file)).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"edited");
        let mut value = [0_u8; 16];
        let length = rustix::fs::getxattr(&file, "user.momo", &mut value[..]).unwrap();
        assert_eq!(&value[..length], b"kept");
    }

    #[test]
    fn a_folder_is_not_a_file_to_save() {
        // Defect 26: on Windows the folder was opened as a file first and the error said nothing of a folder.
        let (_dir, root) = project();
        let folder = PathBuf::from(at(&root, "src").unwrap());
        let refused = save(&folder, b"x", Expected::Any).unwrap_err();
        assert_eq!(refused.code, "not_a_file");
    }

    #[test]
    fn a_new_file_with_a_recorded_number_is_not_the_moved_one() {
        // A save elsewhere recorded new number N for an old file X and both were freed; the moved file got X and a new
        // file at its place got N, and the undo followed the stale record from N to X and moved the new file back.
        let (_dir, root) = project();
        let real_root = disk::realpath(&root).unwrap();
        let MovedTo { to, id, .. } = move_into(
            &real_root,
            &root,
            at(&root, "a.txt").as_deref(),
            at(&root, "dest").as_deref(),
            None,
            None,
        )
        .unwrap();
        std::fs::rename(&to, std::path::Path::new(&root).join("kept.txt")).unwrap();
        std::fs::write(&to, "new").unwrap();
        let (now, _) = identity_of(&std::fs::File::open(&to).unwrap()).unwrap();
        // The record made for the file that had this number before: born before this one.
        record_save(id.clone().unwrap(), reborn(&now));
        let refused = move_into(
            &real_root,
            &root,
            Some(&to),
            Some(&root),
            id.as_deref(),
            None,
        )
        .unwrap_err();
        assert_eq!(refused.code, "entry_changed");
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "new");
    }

    #[test]
    fn a_saved_files_undo_survives_its_old_number_given_to_another_file_and_saved() {
        // The save frees the file's old identity and the system gives its number to the next new file (at once on
        // Linux). That file's own save overwrote the record the moved file's undo walked, and the undo was refused.
        let (_dir, root) = project();
        let real_root = disk::realpath(&root).unwrap();
        let MovedTo { to, id, .. } = move_into(
            &real_root,
            &root,
            at(&root, "a.txt").as_deref(),
            at(&root, "dest").as_deref(),
            None,
            None,
        )
        .unwrap();
        let moved = PathBuf::from(&to);
        save(&moved, b"edited", read_of(&moved)).unwrap();
        // Another file got the freed number and was saved in its turn.
        record_save(
            reborn(id.as_deref().unwrap()),
            "0:another:1.000000000".to_owned(),
        );
        let MovedTo { to: back, .. } = move_into(
            &real_root,
            &root,
            Some(&to),
            Some(&root),
            id.as_deref(),
            None,
        )
        .unwrap();
        assert_eq!(std::fs::read(&back).unwrap(), b"edited");
    }

    #[test]
    fn a_move_still_undoes_after_the_file_was_saved_here() {
        // F02's guard: a save gives the file a new identity, which the move's undo must still take as the same file.
        let (_dir, root) = project();
        let real_root = disk::realpath(&root).unwrap();
        let MovedTo { to, id, .. } = move_into(
            &real_root,
            &root,
            at(&root, "a.txt").as_deref(),
            at(&root, "dest").as_deref(),
            None,
            None,
        )
        .unwrap();
        let moved = PathBuf::from(&to);
        save(&moved, b"edited", read_of(&moved)).unwrap();
        save(&moved, b"again", read_of(&moved)).unwrap();
        let MovedTo { to: back, .. } = move_into(
            &real_root,
            &root,
            Some(&to),
            Some(&root),
            id.as_deref(),
            None,
        )
        .unwrap();
        assert_eq!(std::fs::read(&back).unwrap(), b"again");
    }

    #[test]
    fn an_undo_moves_back_only_the_entry_that_moved_and_a_hard_link_elsewhere_is_no_same_place() {
        let (_dir, root) = project();
        let real_root = disk::realpath(&root).unwrap();
        let MovedTo { to, id, .. } = move_into(
            &real_root,
            &root,
            at(&root, "a.txt").as_deref(),
            at(&root, "dest").as_deref(),
            None,
            None,
        )
        .unwrap();
        // Someone moved that file away and made a new one with the name: the undo refuses it.
        std::fs::rename(&to, std::path::Path::new(&root).join("kept.txt")).unwrap();
        std::fs::write(&to, "new").unwrap();
        let refused = move_into(
            &real_root,
            &root,
            Some(&to),
            Some(&root),
            id.as_deref(),
            None,
        )
        .unwrap_err();
        assert_eq!(refused.code, "entry_changed");
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "new");
        // A hard link of the same file in another folder is a taken name, never "already there".
        std::fs::hard_link(
            std::path::Path::new(&root).join("b.txt"),
            std::path::Path::new(&root).join("dest/b.txt"),
        )
        .unwrap();
        let taken = move_into(
            &real_root,
            &root,
            at(&root, "b.txt").as_deref(),
            at(&root, "dest").as_deref(),
            None,
            None,
        )
        .unwrap_err();
        assert_eq!(taken.code, "exists");
        assert!(std::path::Path::new(&root).join("b.txt").exists());
    }

    /// Moves `rel` into `dest` and answers its new path and the identity the move named.
    fn move_to_dest(root: &str, rel: &str) -> (String, String) {
        let real_root = disk::realpath(root).unwrap();
        let MovedTo { to, id, .. } = move_into(
            &real_root,
            root,
            at(root, rel).as_deref(),
            at(root, "dest").as_deref(),
            None,
            None,
        )
        .unwrap();
        (to, id.unwrap())
    }

    /// The undo of that move: `to` back into the project folder, naming `id`.
    fn undo_move(root: &str, to: &str, id: &str) -> Result<String, String> {
        let real_root = disk::realpath(root).unwrap();
        move_into(&real_root, root, Some(to), Some(root), Some(id), None)
            .map(|moved| moved.to)
            .map_err(|fault| fault.code.into_owned())
    }

    #[test]
    fn an_undo_survives_more_saves_than_any_walk_of_them() {
        // B4 (the review of 1 Dec 2026): the undo walked one record per save, at most 1,000, so a file moved and then
        // saved 1,001 times was refused as `entry_changed` though it was the very file that moved.
        let (_dir, root) = project();
        let (to, id) = move_to_dest(&root, "a.txt");
        let moved = PathBuf::from(&to);
        for round in 0..1005 {
            save(&moved, format!("save {round}").as_bytes(), read_of(&moved)).unwrap();
        }
        let back = undo_move(&root, &to, &id).unwrap();
        assert_eq!(std::fs::read(&back).unwrap(), b"save 1004");
    }

    #[test]
    fn another_files_save_that_takes_a_freed_middle_number_keeps_the_undo() {
        // B4 (the review of 1 Dec 2026), as the record sees it on any system: the moved file's second save freed the
        // number its first save gave it, another file's save took that number as its new one, and its record replaced
        // the moved file's, so the undo of the moved file, untouched since, was refused.
        let (_dir, root) = project();
        let (to, id) = move_to_dest(&root, "a.txt");
        let moved = PathBuf::from(&to);
        save(&moved, b"first", read_of(&moved)).unwrap();
        let (between, _) = identity_of(&std::fs::File::open(&moved).unwrap()).unwrap();
        save(&moved, b"second", read_of(&moved)).unwrap();
        record_save("0:other:1.000000000".to_owned(), reborn(&between));
        let back = undo_move(&root, &to, &id).unwrap();
        assert_eq!(std::fs::read(&back).unwrap(), b"second");
    }

    /// Linux hands a freed inode number to the next new file of the folder's group. Makes a file at `path` that holds
    /// `number` again: new files are made beside it until one gets it (false when none of 256 does). Made only after
    /// the clock passed `born` by more than its tick, as a person's next file would be.
    #[cfg(target_os = "linux")]
    fn file_with_number(number: u64, born: std::time::SystemTime, path: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        while std::time::SystemTime::now() < born + std::time::Duration::from_millis(50) {
            std::thread::yield_now();
        }
        for attempt in 0..256 {
            let made = path.with_file_name(format!("new-{attempt}"));
            std::fs::write(&made, "new").unwrap();
            if std::fs::metadata(&made).unwrap().ino() == number {
                std::fs::rename(&made, path).unwrap();
                return true;
            }
        }
        false
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_new_file_that_got_the_moved_files_freed_number_is_not_the_moved_file() {
        // B3 (the review of 1 Dec 2026): the move named the file by `dev:ino` alone. After its save freed that number,
        // a new file that got it was the moved file to the undo, which moved it back in the moved file's place.
        use std::os::unix::fs::MetadataExt;
        let (_dir, root) = project();
        let original = std::fs::metadata(at(&root, "a.txt").unwrap()).unwrap();
        let (to, id) = move_to_dest(&root, "a.txt");
        let moved = PathBuf::from(&to);
        save(&moved, b"edited", read_of(&moved)).unwrap();
        // The moved file goes aside; a new file at its place gets the number the move named.
        std::fs::rename(&moved, at(&root, "kept.txt").unwrap()).unwrap();
        if !file_with_number(original.ino(), original.created().unwrap(), &moved) {
            eprintln!("the filesystem gave the freed number to no new file; nothing to check");
            return;
        }
        assert_eq!(undo_move(&root, &to, &id), Err("entry_changed".to_owned()));
        assert_eq!(std::fs::read(&moved).unwrap(), b"new");
        // Saved in its turn, it is still not the moved file.
        save(&moved, b"new, saved", read_of(&moved)).unwrap();
        assert_eq!(undo_move(&root, &to, &id), Err("entry_changed".to_owned()));
        assert_eq!(std::fs::read(&moved).unwrap(), b"new, saved");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn another_files_saves_over_a_freed_number_keep_the_moved_files_undo() {
        // B4 (the review of 1 Dec 2026): the moved file's first save freed a number that another file's save took
        // next, and that save's record replaced the one the undo walked: the untouched moved file's undo was refused.
        use std::os::unix::fs::MetadataExt;
        let (_dir, root) = project();
        let (to, id) = move_to_dest(&root, "a.txt");
        let moved = PathBuf::from(&to);
        save(&moved, b"first", read_of(&moved)).unwrap();
        let between = std::fs::metadata(&moved).unwrap().ino();
        // The review's order: another file beside it, then the moved file's second save frees the middle number, which
        // the other file's next save takes (on ext4 its first).
        let other = Path::new(&root).join("dest/other.txt");
        std::fs::write(&other, "other").unwrap();
        save(&moved, b"second", read_of(&moved)).unwrap();
        let mut took = false;
        for round in 0..64 {
            save(&other, format!("other {round}").as_bytes(), read_of(&other)).unwrap();
            took |= std::fs::metadata(&other).unwrap().ino() == between;
        }
        if !took {
            eprintln!("no save of the other file took the freed middle number");
        }
        let back = undo_move(&root, &to, &id).unwrap();
        assert_eq!(std::fs::read(&back).unwrap(), b"second");
    }

    #[cfg(target_os = "macos")]
    fn acl_lines(path: &Path) -> Vec<String> {
        let out = std::process::Command::new("/bin/ls")
            .arg("-led")
            .arg(path)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .skip(1)
            .map(|line| line.trim().to_owned())
            .collect()
    }

    #[cfg(target_os = "macos")]
    fn chmod_acl(args: &[&str], path: &Path) {
        let status = std::process::Command::new("/bin/chmod")
            .args(args)
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_save_takes_no_acl_entry_the_file_did_not_have() {
        // B5 (the review of 1 Dec 2026): the temp file took the folder's inheritable ACL entry, and `copyfile` left it
        // there beside the old file's (none), so a 0600 file came out readable by everyone's ACL.
        use std::os::unix::fs::PermissionsExt;
        let (_dir, root) = project();
        let folder = Path::new(&root).join("src");
        let file = folder.join("b.txt");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let explicit = folder.join("explicit.txt");
        std::fs::write(&explicit, "mine").unwrap();
        chmod_acl(&["+a", "everyone allow write"], &explicit);
        let explicit_acl = acl_lines(&explicit);
        chmod_acl(&["+a", "everyone allow read,file_inherit"], &folder);
        assert_eq!(acl_lines(&file), Vec::<String>::new());
        save(&file, b"edited", read_of(&file)).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"edited");
        assert_eq!(acl_lines(&file), Vec::<String>::new());
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o7777,
            0o600
        );
        // A file with entries of its own keeps exactly them, without the folder's.
        save(&explicit, b"edited", read_of(&explicit)).unwrap();
        assert_eq!(acl_lines(&explicit), explicit_acl);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_save_keeps_the_files_birth_time_and_flags() {
        // B6 (the review of 1 Dec 2026): every save gave the file the temp file's birth time, and dropped the owner's
        // flags other than hidden and no-dump (`UF_OPAQUE` 8 → 0).
        use std::os::macos::fs::{FileTimesExt, MetadataExt};
        let (_dir, root) = project();
        let file = PathBuf::from(at(&root, "a.txt").unwrap());
        let born = std::time::UNIX_EPOCH + std::time::Duration::from_secs(946_684_800);
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_created(born))
            .unwrap();
        let flags = libc::UF_OPAQUE | libc::UF_HIDDEN | libc::UF_NODUMP;
        let status = std::process::Command::new("/usr/bin/chflags")
            .arg("opaque,hidden,nodump")
            .arg(&file)
            .status()
            .unwrap();
        assert!(status.success());
        let before = std::fs::metadata(&file).unwrap();
        assert_eq!(before.created().unwrap(), born);
        let (mtime, _) = save(&file, b"edited", read_of(&file)).unwrap();
        let after = std::fs::metadata(&file).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"edited");
        assert_eq!(after.created().unwrap(), born);
        assert_eq!(after.st_flags() & libc::UF_SETTABLE, flags);
        // The modification time is the new bytes' own.
        assert_eq!(mtime, disk::mtime_ms(&after));
        assert!(after.modified().unwrap() > before.modified().unwrap());
    }

    #[test]
    fn an_undo_never_lands_in_another_folder_that_took_the_old_folders_name() {
        let (_dir, root) = project();
        let real_root = disk::realpath(&root).unwrap();
        let path = |rel: &str| std::path::Path::new(&root).join(rel);
        std::fs::create_dir(path("original")).unwrap();
        std::fs::create_dir(path("other")).unwrap();
        std::fs::write(path("original/a"), "A").unwrap();
        let moved = move_into(
            &real_root,
            &root,
            at(&root, "original/a").as_deref(),
            at(&root, "dest").as_deref(),
            None,
            None,
        )
        .unwrap();
        assert!(moved.parent_id.is_some());
        let undo = |moved: &MovedTo| {
            move_into(
                &real_root,
                &root,
                Some(&moved.to),
                at(&root, "original").as_deref(),
                moved.id.as_deref(),
                moved.parent_id.as_deref(),
            )
        };
        // `original` is renamed away and `other` takes its name: the undo refuses, the entry stays where it went.
        std::fs::rename(path("original"), path("kept")).unwrap();
        std::fs::rename(path("other"), path("original")).unwrap();
        assert_eq!(
            undo(&moved).err().map(|fault| fault.code),
            Some("folder_changed".into())
        );
        assert_eq!(std::fs::read_to_string(&moved.to).unwrap(), "A");
        assert!(!path("original/a").exists());
        // The same folder back under its name: the undo goes through.
        std::fs::rename(path("original"), path("other")).unwrap();
        std::fs::rename(path("kept"), path("original")).unwrap();
        assert_eq!(undo(&moved).unwrap().to, at(&root, "original/a").unwrap());
        assert_eq!(std::fs::read_to_string(path("original/a")).unwrap(), "A");
    }

    #[test]
    fn a_move_request_takes_items_of_two_strings() {
        let ok = |request: Value| matches!(parse(&request, false), Some(Mutation::Move { .. }));
        assert!(ok(
            serde_json::json!({"op": "move", "items": [{"path": "a", "parent": ""}]})
        ));
        assert!(!ok(serde_json::json!({"op": "move", "items": []})));
        assert!(!ok(
            serde_json::json!({"op": "move", "items": [{"path": "a"}]})
        ));
        assert!(!ok(
            serde_json::json!({"op": "move", "items": [{"path": 1, "parent": ""}]})
        ));
        assert!(!ok(
            serde_json::json!({"op": "move", "items": [{"path": "a", "parent": "", "parentId": 1}]})
        ));
        assert!(!ok(serde_json::json!({"op": "move", "items": "a"})));
        let many: Vec<Value> = (0..=MAX_MOVE_ITEMS)
            .map(|_| serde_json::json!({"path": "a", "parent": ""}))
            .collect();
        assert!(!ok(serde_json::json!({"op": "move", "items": many})));
    }

    #[test]
    fn a_write_stays_within_the_workspace_by_whole_components() {
        use std::path::Path;
        #[cfg(unix)]
        let cases = [
            ("/w", "/w", true),
            ("/w", "/w/a.txt", true),
            ("/w", "/w/src/a.txt", true),
            ("/w", "/wide/a.txt", false),
            ("/w", "/a.txt", false),
            ("/w/src", "/w/a.txt", false),
            // A workspace that is the volume's root: its spelling ends in the separator already.
            ("/", "/a.txt", true),
            ("/", "/etc/hosts", true),
        ];
        #[cfg(windows)]
        let cases = [
            (r"C:\w", r"C:\w\a.txt", true),
            (r"C:\w", r"C:\wide\a.txt", false),
            (r"C:\w", r"D:\w\a.txt", false),
            (r"C:\", r"C:\a.txt", true),
            (r"\\?\C:\", r"\\?\C:\Users\a.txt", true),
            (r"\\?\C:\w", r"\\?\C:\wide\a.txt", false),
        ];
        for (root, path, expected) in cases {
            assert_eq!(
                within(Path::new(root), Path::new(path)),
                expected,
                "{root} {path}"
            );
        }
    }
}
