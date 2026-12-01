//! `fs.mutate`: the Files panel's writes inside a workspace. Create an empty file or a folder, rename an entry in
//! place, move entries into another folder of the project, write an edited text file, or say what to move to the
//! trash (main does that through Electron, on the path this answer validated). An existing target is `exists`, never
//! overwritten; a write whose file changed since the editor loaded it is `changed_on_disk` unless forced. A move
//! answers each entry on its own, so the panel's undo moves back exactly the entries that moved (F02).

use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::disk;
use super::error::{Codes, NodeError};
use super::order::js_trim;
use crate::server::{Call, Fault, Reply};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Params {
    /// The workspace root as main holds it.
    root: String,
    /// The request as the renderer or a peer sent it; validated here. A `write`'s content is the call's `bin`.
    request: Value,
    /// The request's `parent` (create) or `path` (the rest), resolved and confined by main; `null` when it escapes
    /// the workspace or is not a string.
    resolved: Option<String>,
    /// The most a write may save (`FS_WRITE_MAX_BYTES`).
    max_write_bytes: u64,
    /// A `move`'s items, each resolved and confined by main as `resolved` is.
    #[serde(default)]
    resolved_items: Vec<ResolvedItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResolvedItem {
    /// The entry to move; `null` when it escapes the workspace.
    path: Option<String>,
    /// The folder it moves into; `null` when it escapes the workspace.
    parent: Option<String>,
    /// An undo's entry as it moved (`Moved::id`): the move is refused when the entry there now is another one.
    #[serde(default)]
    id: Option<String>,
    /// An undo's folder the entry left (`Moved::parent_id`): the move is refused when `parent` is another folder now.
    #[serde(default)]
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
    /// The entry as main resolved it; `null` when it escaped the workspace.
    from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<String>,
    /// The moved entry's identity (`device:inode`; none where the OS gives none), which its undo names.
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

/// Identities a save replaced: the file's identity before (`dev:ino`, Windows `volume:index`) to the one its new bytes
/// have. A save gives the file a new identity (the rename of its temp file); a move's undo that names the identity the
/// file moved with follows these, so a file edited and saved after its move still goes back (F02's undo, F01's save).
/// This process's only: after a restart such an undo is refused as `entry_changed`, never wrong.
static REPLACED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, String>>> =
    std::sync::LazyLock::new(Default::default);

/// What `expect` (an identity a move answered) is now, after the saves that replaced it.
fn current_identity(expect: &str) -> String {
    let replaced = REPLACED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut id = expect.to_owned();
    // Bounded: a chain never loops, but a corrupt one must not hang.
    for _ in 0..1000 {
        match replaced.get(&id) {
            Some(next) => id = next.clone(),
            None => break,
        }
    }
    id
}

/// An open file's identity as a move answers it, and how many hard links it has.
fn identity_of(file: &std::fs::File) -> std::io::Result<(String, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        Ok((format!("{}:{}", meta.dev(), meta.ino()), meta.nlink()))
    }
    #[cfg(not(unix))]
    {
        let (volume, index, links) = crate::sys::file_identity(file)?;
        Ok((format!("{volume}:{index}"), u64::from(links)))
    }
}

/// Replaces the regular file `real` (its real path) with `content` only while it still holds what `expected` names
/// (F01, the review of 1 Dec 2026): the new bytes go to a temp file in the same folder, are flushed to the disk, and
/// take the file's place by one rename after the file is checked once more; any failure (a full disk, a quota, a
/// killed process) leaves the original as it was and removes the temp file this call made. The modification time
/// answered is the new bytes' own, read from the temp file before the rename. What no check can close is another
/// program replacing the file in the moment between the last check and the rename.
///
/// What the rename could not keep is never dropped silently (the re-review of 1 Dec 2026, defects 04 and 05): a file
/// its owner made read-only is not saved (`read_only`), and neither is one with other hard links (`hard_linked`), which
/// the new file would split from; the file's mode is kept, and on macOS its ACL and extended attributes too
/// (`copyfile`'s metadata), a save that cannot copy them failing as it is. Bytes are read only to compare a `Version`
/// and only up to `cap`, the most an editor reads: a file grown past it cannot hold the version (defect 15).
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
        let mut writing = WRITING
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        writing.entry(real.to_path_buf()).or_default().clone()
    };
    let held = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let result = (|| {
        // A folder is no file to save, before anything opens it as one (defect 26).
        let before = std::fs::metadata(real).map_err(io("stat"))?;
        if !before.is_file() {
            return Err(Fault::new("not_a_file", "Not a file"));
        }
        let mut file = std::fs::File::open(real).map_err(io("open"))?;
        let (old_id, links) = identity_of(&file).map_err(io("stat"))?;
        if links > 1 {
            return Err(Fault::new(
                "hard_linked",
                "The file has other hard links; saving would separate it from them",
            ));
        }
        #[cfg(unix)]
        let read_only = rustix::fs::access(real, rustix::fs::Access::WRITE_OK).is_err();
        #[cfg(not(unix))]
        let read_only = before.permissions().readonly();
        if read_only {
            return Err(Fault::new("read_only", "The file is read-only"));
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
        let mut out = options.open(&temp).map_err(io("open"))?;
        let written = (|| {
            #[cfg(unix)]
            out.set_permissions(before.permissions())
                .map_err(io("chmod"))?;
            std::io::Write::write_all(&mut out, content).map_err(io("write"))?;
            out.sync_all().map_err(io("fsync"))?;
            #[cfg(target_os = "macos")]
            crate::sys::copy_metadata(real, &temp).map_err(io("copyfile"))?;
            let after = out.metadata().map_err(io("stat"))?;
            let (new_id, _) = identity_of(&out).map_err(io("stat"))?;
            // The file still the one the check read: never over bytes someone wrote meanwhile, never a name brought
            // back after it was deleted or renamed.
            let now = std::fs::symlink_metadata(real).map_err(|_| changed_on_disk())?;
            if !same_file(&before, &now) {
                return Err(changed_on_disk());
            }
            std::fs::rename(&temp, real).map_err(io("rename"))?;
            #[cfg(unix)]
            if let Ok(folder) = std::fs::File::open(parent) {
                let _ = folder.sync_all();
            }
            let mut replaced = REPLACED
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if replaced.len() >= 4096 {
                replaced.clear();
            }
            replaced.insert(old_id, new_id);
            Ok(disk::mtime_ms(&after))
        })();
        drop(out);
        if written.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        written.map(|mtime| (mtime, crate::sha256_hex(content)))
    })();
    drop(held);
    let mut writing = WRITING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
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
        let identity = |dir: &rustix::fd::OwnedFd| {
            rustix::fs::fstat(dir)
                .map(|stat| format!("{}:{}", stat.st_dev, stat.st_ino))
                .map_err(|errno| fs_fault(NodeError::new(&errno.into(), "stat", None)))
        };
        let parent_id = identity(&from_dir)?;
        let real_parent = dir_path(&from_dir)?;
        if !within(real_root, &real_parent) {
            return Err(escapes());
        }
        let from =
            rustix::fs::statat(&from_dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| gone())?;
        let id = format!("{}:{}", from.st_dev, from.st_ino);
        if expect.is_some_and(|expect| current_identity(expect) != id) {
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
            && identity(&to_dir)? != expect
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
        let identity = |file: &std::fs::File, path: &str| {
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
            identity(&entry, source)?
        };
        if expect.is_some_and(|expect| current_identity(expect) != id) {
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
            identity(&folder, parent)?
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
            && identity(&to_dir, dest)? != expect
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

pub fn mutate(call: Call) -> Result<Reply, Fault> {
    let params: Params = call.params()?;
    let Some(mutation) = parse(&params.request, call.bin.is_some()) else {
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
            let content = call.bin.unwrap_or_default();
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
                let params: Params = serde_json::from_str(&format!(
                    r#"{{"root":"/w","request":{{"op":"write","path":"a","expectedMtimeMs":{time}}},"resolved":"/w/a","maxWriteBytes":1}}"#
                ))
                .unwrap();
                let Some(Mutation::Existing(Existing::Write {
                    expected_mtime_ms, ..
                })) = parse(&params.request, true)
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

    #[test]
    fn a_folder_is_not_a_file_to_save() {
        // Defect 26: on Windows the folder was opened as a file first and the error said nothing of a folder.
        let (_dir, root) = project();
        let folder = PathBuf::from(at(&root, "src").unwrap());
        let refused = save(&folder, b"x", Expected::Any).unwrap_err();
        assert_eq!(refused.code, "not_a_file");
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
