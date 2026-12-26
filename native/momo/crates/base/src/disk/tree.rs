//! The file system calls disk care makes, each as the node call it replaces: removal of a folder or file that never
//! follows a link out of it (`fs.rm` with `recursive`, `force`, and for build output `maxRetries`), a copy that clones
//! where the volume can (`copyFile` with `COPYFILE_FICLONE`), node's `symlink` without a type, `chmod`, `mkdir` with a
//! mode, and the atomic replace of `src/main/atomic-file.ts`. Every call first asks whether the request was cancelled:
//! a stopped request starts no more disk work, and the one call the system already has runs to its end before the
//! request answers.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::fs::error::NodeError;
use crate::server::{Fault, Scope};

/// The request was cancelled: no more disk work.
pub fn live(scope: &Scope) -> Result<(), Fault> {
    if scope.cancelled() {
        Err(Fault::cancelled())
    } else {
        Ok(())
    }
}

/// A node error as the fault main reads (`io`, node's message).
pub fn fault(error: &io::Error, syscall: &str, path: &Path) -> Fault {
    NodeError::new(error, syscall, Some(&path.to_string_lossy()))
        .fault(crate::fs::error::Codes::None)
}

/// `path.join(root, ...relative.split("/"))` for the relative, `/`-separated paths git and the archive name.
pub fn under(root: &str, relative: &str) -> PathBuf {
    let mut path = PathBuf::from(root);
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                path.pop();
            }
            part => path.push(part),
        }
    }
    path
}

/// Every entry is a path inside the worktree (or archive) it is joined to: not empty, not absolute, no `..` part, not
/// the folder itself (only `.` and empty parts), and on Windows no drive, UNC or stream (`\\` starts, a `:` in a
/// part, `\\` as a separator too). Checked before a request does anything with them, so a bad list refuses the whole
/// request and nothing is touched. main's entries come from git and from main itself; the check holds the boundary.
pub fn relative_entries<'a>(entries: impl IntoIterator<Item = &'a str>) -> Result<(), Fault> {
    for entry in entries {
        let windows = cfg!(windows);
        let absolute = entry.starts_with('/') || (windows && entry.starts_with('\\'));
        let parts: Vec<&str> = entry
            .split(|c| c == '/' || (windows && c == '\\'))
            .collect();
        let escapes = parts
            .iter()
            .any(|part| *part == ".." || (windows && part.contains(':')));
        let names_nothing = parts.iter().all(|part| part.is_empty() || *part == ".");
        if absolute || escapes || names_nothing || entry.contains('\0') {
            return Err(Fault::new(
                "invalid_entry",
                format!("\"{entry}\" is not a path inside the worktree; nothing was done."),
            ));
        }
    }
    Ok(())
}

/// `fs.rm(target, { recursive: true, force: true })`: a missing target is no error; a link, a junction included, is
/// removed itself and never followed. `retries` is node's `maxRetries: 3`: a busy, not-empty or refused removal
/// (another process still closing a file, an indexer) is tried again after 100, 200 and 300 ms.
pub fn remove(target: &Path, retries: bool, scope: &Scope) -> Result<(), Fault> {
    let mut attempt = 0;
    loop {
        live(scope)?;
        match remove_tree(target, scope) {
            Ok(()) => return Ok(()),
            Err(Removal::Cancelled) => return Err(Fault::cancelled()),
            Err(Removal::Failed(error, syscall, path)) => {
                let transient = matches!(
                    crate::fs::error::uv_code(&error),
                    "EBUSY" | "EMFILE" | "ENFILE" | "ENOTEMPTY" | "EPERM" | "EACCES"
                );
                if !retries || !transient || attempt == 3 {
                    return Err(fault(&error, syscall, &path));
                }
                attempt += 1;
                std::thread::sleep(Duration::from_millis(100 * attempt));
            }
        }
    }
}

enum Removal {
    Cancelled,
    Failed(io::Error, &'static str, PathBuf),
}

fn remove_tree(target: &Path, scope: &Scope) -> Result<(), Removal> {
    let meta = match fs::symlink_metadata(target) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(Removal::Failed(error, "lstat", target.to_owned())),
    };
    if meta.is_dir() && !crate::fs::disk::linked(&meta) {
        let entries = fs::read_dir(target)
            .map_err(|error| Removal::Failed(error, "scandir", target.to_owned()))?;
        for entry in entries {
            if scope.cancelled() {
                return Err(Removal::Cancelled);
            }
            let entry =
                entry.map_err(|error| Removal::Failed(error, "scandir", target.to_owned()))?;
            remove_tree(&entry.path(), scope)?;
        }
        return match fs::remove_dir(target) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(Removal::Failed(error, "rmdir", target.to_owned())),
        };
    }
    match unlink(target, &meta) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Removal::Failed(error, "unlink", target.to_owned())),
    }
}

#[cfg(not(windows))]
pub fn unlink(target: &Path, _meta: &fs::Metadata) -> io::Result<()> {
    fs::remove_file(target)
}

/// A link to a folder (a directory symlink or a junction) is a folder entry on Windows, and a read-only file (git's
/// objects) refuses deletion until its attribute is cleared, which node's `rm` does (`fixWinEPERM`).
#[cfg(windows)]
#[allow(
    clippy::permissions_set_readonly_false,
    reason = "Windows only: it clears the read-only attribute, it makes nothing world-writable"
)]
pub fn unlink(target: &Path, meta: &fs::Metadata) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    if meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 {
        return fs::remove_dir(target);
    }
    match fs::remove_file(target) {
        Err(error)
            if error.kind() == io::ErrorKind::PermissionDenied
                && meta.permissions().readonly()
                && !crate::fs::disk::linked(meta) =>
        {
            let mut permissions = meta.permissions();
            permissions.set_readonly(false);
            fs::set_permissions(target, permissions)?;
            fs::remove_file(target)
        }
        other => other,
    }
}

/// `copyFile(from, to, COPYFILE_FICLONE)`: a clone where the volume makes one (APFS, Btrfs, XFS, ReFS), else a copy.
pub fn copy(from: &Path, to: &Path) -> Result<(), Fault> {
    fs::copy(from, to).map(|_| ()).map_err(|error| {
        NodeError::with_dest(
            &error,
            "copyfile",
            Some(&from.to_string_lossy()),
            Some(&to.to_string_lossy()),
        )
        .fault(crate::fs::error::Codes::None)
    })
}

/// `chmod(path, mode)`; on Windows only the write bit means anything (node's read-only attribute).
pub fn chmod(path: &Path, mode: u32) -> Result<(), Fault> {
    #[cfg(unix)]
    let permissions = {
        use std::os::unix::fs::PermissionsExt;
        fs::Permissions::from_mode(mode)
    };
    #[cfg(not(unix))]
    let permissions = {
        let mut permissions = fs::metadata(path)
            .map_err(|error| fault(&error, "chmod", path))?
            .permissions();
        permissions.set_readonly(mode & 0o200 == 0);
        permissions
    };
    fs::set_permissions(path, permissions).map_err(|error| fault(&error, "chmod", path))
}

/// `mkdir(path, { recursive: true, mode })`: every folder it makes gets `mode` (less the umask).
pub fn make_dirs(path: &Path, mode: u32) -> Result<(), Fault> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, mode);
    #[cfg(not(unix))]
    let _ = mode;
    builder
        .create(path)
        .map_err(|error| fault(&error, "mkdir", path))
}

/// `symlink(target, path)` with no type: a link's text as it was read; on Windows a folder link when the text names
/// a folder (node looks it up from the link's folder), else a file link. Windows' seeding makes a junction instead,
/// so there only tests use it.
#[cfg_attr(all(windows, not(test)), allow(dead_code))]
pub fn symlink(text: &Path, path: &Path) -> Result<(), Fault> {
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(text, path);
    #[cfg(windows)]
    let made = {
        let base = path.parent().unwrap_or(Path::new(""));
        if base.join(text).is_dir() {
            std::os::windows::fs::symlink_dir(text, path)
        } else {
            std::os::windows::fs::symlink_file(text, path)
        }
    };
    made.map_err(|error| {
        NodeError::with_dest(
            &error,
            "symlink",
            Some(&text.to_string_lossy()),
            Some(&path.to_string_lossy()),
        )
        .fault(crate::fs::error::Codes::None)
    })
}

/// `readlink(path)`.
pub fn read_link(path: &Path) -> Result<PathBuf, Fault> {
    fs::read_link(path).map_err(|error| fault(&error, "readlink", path))
}

pub fn entry_size(path: &Path, meta: &fs::Metadata) -> Result<u64, Fault> {
    #[cfg(windows)]
    if meta.is_symlink() {
        use std::os::windows::fs::OpenOptionsExt;
        let file = fs::OpenOptions::new()
            .access_mode(0)
            .custom_flags(0x0200_0000 | 0x0020_0000)
            .open(path)
            .map_err(|error| fault(&error, "lstat", path))?;
        return crate::sys::file_link_size(&file).map_err(|error| fault(&error, "lstat", path));
    }
    #[cfg(not(windows))]
    let _ = path;
    Ok(meta.len())
}

/// Shorter waits when main needs the file in the same tick.
pub const SYNC_RETRY_MS: [u64; 6] = [10, 20, 40, 80, 160, 320];

/// Waits of a refused rename: 20 ms doubling, about 5 s in all.
pub(super) const RENAME_RETRY_MS: [u64; 8] = [20, 40, 80, 160, 320, 640, 1_280, 2_560];

/// `writeFileAtomic(file, bytes, { mode, dirMode })` of `src/main/atomic-file.ts`: written to a sibling
/// temp file, then renamed over `file`, so a crash never leaves half a file. Windows refuses that rename (`EPERM`,
/// `EACCES`, `EBUSY`) while any process holds the target open, so it is tried again on that backoff. Right before
/// every rename the request is asked whether it was cancelled: a cancelled one drops the write and never replaces
/// the file.
pub fn write_atomic(
    file: &Path,
    bytes: &[u8],
    mode: impl Into<Option<u32>>,
    dir_mode: u32,
    scope: &Scope,
) -> Result<bool, Fault> {
    live(scope)?;
    write_atomic_if(file, bytes, mode.into(), dir_mode, &|| !scope.cancelled())
}

/// A staged sibling belongs to its writer until the rename succeeds. Dropping a pending write removes it.
pub(super) struct Staged {
    path: PathBuf,
    published: bool,
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.published {
            #[cfg(windows)]
            if let Ok(meta) = fs::symlink_metadata(&self.path) {
                let _ = unlink(&self.path, &meta);
            }
            #[cfg(not(windows))]
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl Staged {
    pub(super) fn replace(&mut self, file: &Path) -> io::Result<()> {
        fs::rename(&self.path, file)?;
        self.published = true;
        Ok(())
    }

    pub(super) fn rename_fault(&self, file: &Path, error: &io::Error) -> Fault {
        NodeError::with_dest(
            error,
            "rename",
            Some(&self.path.to_string_lossy()),
            Some(&file.to_string_lossy()),
        )
        .fault(crate::fs::error::Codes::None)
    }
}

fn atomic_temp(file: &Path, mode: Option<u32>) -> Result<(Staged, fs::File), Fault> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if let Some(mode) = mode {
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    loop {
        let temp = PathBuf::from(format!(
            "{}.{}-{}.tmp",
            file.to_string_lossy(),
            std::process::id(),
            next_temp()
        ));
        match options.open(&temp) {
            Ok(handle) => {
                return Ok((
                    Staged {
                        path: temp,
                        published: false,
                    },
                    handle,
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(fault(&error, "open", &temp)),
        }
    }
}

/// `write_atomic` for a writer that is no request: `commit` is asked right before every rename, and a refusal
/// drops the write. Without a `mode` the file gets the one its creation gives it.
pub fn write_atomic_if(
    file: &Path,
    bytes: &[u8],
    mode: Option<u32>,
    dir_mode: u32,
    commit: &dyn Fn() -> bool,
) -> Result<bool, Fault> {
    write_atomic_with_retries(file, bytes, mode, dir_mode, commit, &RENAME_RETRY_MS)
}

pub fn write_atomic_with_retries(
    file: &Path,
    bytes: &[u8],
    mode: Option<u32>,
    dir_mode: u32,
    commit: &dyn Fn() -> bool,
    waits: &[u64],
) -> Result<bool, Fault> {
    let mut staged = stage(file, bytes, mode, dir_mode)?;
    replace_retrying(&mut staged, file, commit, waits, Staged::replace)
}

pub(super) fn stage(
    file: &Path,
    bytes: &[u8],
    mode: Option<u32>,
    dir_mode: u32,
) -> Result<Staged, Fault> {
    if let Some(dir) = file.parent() {
        make_dirs(dir, dir_mode)?;
    }
    let (staged, mut handle) = atomic_temp(file, mode)?;
    let result = handle.write_all(bytes);
    drop(handle);
    result.map_err(|error| fault(&error, "write", &staged.path))?;
    if let Some(mode) = mode {
        chmod(&staged.path, mode)?;
    }
    Ok(staged)
}

/// The legacy disk RPCs use the service code `io`. Main's atomic file functions instead expose Node's errno code.
pub(super) fn write_fault(mut fault: Fault) -> Fault {
    if fault.code == "io"
        && let Some((code, _)) = fault.message.split_once(": ")
    {
        fault.code = code.to_owned().into();
    }
    fault
}

fn replace_retrying(
    staged: &mut Staged,
    file: &Path,
    commit: &dyn Fn() -> bool,
    waits: &[u64],
    replace: impl Fn(&mut Staged, &Path) -> io::Result<()>,
) -> Result<bool, Fault> {
    let mut waits = waits.iter();
    while commit() {
        match replace(staged, file) {
            Ok(()) => return Ok(true),
            Err(error) => {
                if rename_blocked(&error)
                    && let Some(wait) = waits.next()
                {
                    std::thread::sleep(Duration::from_millis(*wait));
                    continue;
                }
                return Err(staged.rename_fault(file, &error));
            }
        }
    }
    Ok(false)
}

#[cfg(all(unix, any(test, feature = "test-support")))]
thread_local! {
    /// Fail one directory flush on this writer's thread, after publication.
    pub static FAIL_NEXT_DIR_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(unix)]
pub fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(any(test, feature = "test-support"))]
    if FAIL_NEXT_DIR_SYNC.replace(false) {
        return Err(io::Error::other("injected directory sync failure"));
    }
    let dir = fs::File::open(path)?;
    let result = dir.sync_all();
    // macOS sync_all requests F_FULLFSYNC, which not every volume supports on directories.
    #[cfg(target_os = "macos")]
    if let Err(e) = &result
        && matches!(
            e.raw_os_error(),
            Some(libc::ENOTSUP | libc::EINVAL | libc::ENOTTY)
        )
    {
        return rustix::fs::fsync(dir).map_err(Into::into);
    }
    result
}

/// Commit a private sibling file before acknowledging the caller. A directory sync failure
/// after rename is ambiguous: the new bytes are visible and must not be rolled back.
pub fn write_durable(
    file: &Path,
    write: impl FnOnce(&mut io::BufWriter<fs::File>) -> io::Result<()>,
) -> Result<(), Fault> {
    write_durable_checked(file, Some(0o600), write, |_| Ok(()), || {})
}

/// Like `write_atomic_if` for profile state that must survive a power loss.
/// A linked config is written at its resolved target with the original mode.
pub fn write_durable_bytes(
    file: &Path,
    bytes: &[u8],
    mode: Option<u32>,
    dir_mode: u32,
) -> Result<(), Fault> {
    write_durable_bytes_on_publish(file, bytes, mode, dir_mode, || {})
}

/// Notify the owner at the instant the replacement becomes visible. A later
/// directory sync failure must still reach the caller, but cannot undo the rename.
pub fn write_durable_bytes_on_publish(
    file: &Path,
    bytes: &[u8],
    mode: Option<u32>,
    dir_mode: u32,
    published: impl FnOnce(),
) -> Result<(), Fault> {
    if let Some(parent) = file.parent() {
        make_dirs(parent, dir_mode)?;
    }
    write_durable_checked(
        file,
        mode,
        |writer| writer.write_all(bytes),
        |_| Ok(()),
        published,
    )
}

/// A transient access error must never look like an absent primary or backup.
pub fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, Fault> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(fault(&e, "read", path)),
    }
}

/// Only a parseable backup is a recovery candidate. A read error is not permission
/// to replace a potentially good copy with defaults.
pub fn read_backup<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, Fault> {
    Ok(read_optional(path)?.and_then(|raw| serde_json::from_slice(&raw).ok()))
}

/// Preserve even an empty damaged file without opening a gap at the primary name.
/// The store lock serializes repairs of the same path.
pub fn quarantine(
    path: &Path,
    bytes: &[u8],
    extension: impl Fn(u64) -> String,
) -> Result<PathBuf, Fault> {
    let mut stamp = crate::clock::wall_ms();
    loop {
        let target = path.with_added_extension(extension(stamp));
        if !target
            .try_exists()
            .map_err(|e| fault(&e, "stat", &target))?
        {
            write_durable(&target, |writer| writer.write_all(bytes))?;
            return Ok(target);
        }
        stamp += 1;
    }
}

/// Verify the flushed bytes and their schema before rotating any backup. A bad proposal,
/// short write or failed backup drops the staged file without ever unlinking the primary.
pub fn write_json<T: serde::de::DeserializeOwned>(
    file: &Path,
    bytes: &[u8],
    before_replace: impl FnOnce(T) -> Result<(), Fault>,
) -> Result<(), Fault> {
    if let Some(parent) = file.parent() {
        make_dirs(parent, 0o700)?;
    }
    write_durable_checked(
        file,
        Some(0o600),
        |writer| writer.write_all(bytes),
        |temp| {
            let staged = fs::read(temp).map_err(|e| fault(&e, "read", temp))?;
            if staged != bytes {
                return Err(Fault::new(
                    "io",
                    format!("failed to verify {}", file.display()),
                ));
            }
            let document = serde_json::from_slice(&staged).map_err(|err| {
                Fault::new("invalid_json", format!("invalid {}: {err}", file.display()))
            })?;
            before_replace(document)
        },
        || {},
    )
}

fn write_durable_checked(
    file: &Path,
    mode: Option<u32>,
    write: impl FnOnce(&mut io::BufWriter<fs::File>) -> io::Result<()>,
    check: impl FnOnce(&Path) -> Result<(), Fault>,
    published: impl FnOnce(),
) -> Result<(), Fault> {
    let (mut staged, handle) = atomic_temp(file, mode)?;
    let mut writer = io::BufWriter::with_capacity(256 * 1024, handle);
    write(&mut writer)
        .and_then(|()| writer.flush())
        .map_err(|e| fault(&e, "write", &staged.path))?;
    if let Some(mode) = mode {
        chmod(&staged.path, mode)?;
    }
    writer
        .get_ref()
        .sync_all()
        .map_err(|e| fault(&e, "fsync", &staged.path))?;
    drop(writer);
    check(&staged.path)?;
    #[cfg(windows)]
    let replace = |staged: &mut Staged, file: &Path| {
        crate::sys::replace_durable(&staged.path, file)?;
        staged.published = true;
        Ok(())
    };
    #[cfg(not(windows))]
    let replace = Staged::replace;
    replace_retrying(&mut staged, file, &|| true, &RENAME_RETRY_MS, replace)?;
    published();
    #[cfg(unix)]
    if let Some(dir) = file.parent() {
        sync_dir(dir).map_err(|e| fault(&e, "fsync", dir))?;
    }
    Ok(())
}

fn next_temp() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    COUNTER.fetch_add(1, Ordering::Relaxed)
}

/// `isRenameBlocked`: a held target refuses the rename on Windows only; elsewhere a refusal is real.
pub(super) fn rename_blocked(error: &io::Error) -> bool {
    cfg!(windows)
        && matches!(
            crate::fs::error::uv_code(error),
            "EPERM" | "EACCES" | "EBUSY"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("momo-core-tree-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn durable_publication_handles_a_joined_relative_path_with_slashes() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("계정 폴더");
        let path = profile.join("antigravity-cli/antigravity-oauth-token");
        let target = profile
            .join("antigravity-cli")
            .join("antigravity-oauth-token");
        for bytes in [b"first", b"again"] {
            write_durable_bytes(&path, bytes, Some(0o600), 0o700).unwrap();
            assert_eq!(fs::read(&target).unwrap(), bytes.as_slice());
        }
    }

    #[test]
    fn a_failed_file_sync_cannot_publish_the_staged_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profile");
        write_durable_bytes(&path, b"good", Some(0o600), 0o700).unwrap();
        let error = write_durable(&path, |writer| {
            writer.write_all(b"new")?;
            writer.flush()?;
            // Make the actual sync fail after a successful write. Unix cannot sync a
            // pipe and Windows requires a writable handle for FlushFileBuffers.
            #[cfg(unix)]
            let unsyncable = fs::File::from(std::os::fd::OwnedFd::from(io::pipe()?.1));
            #[cfg(windows)]
            let unsyncable = fs::File::open(&path)?;
            *writer.get_mut() = unsyncable;
            Ok(())
        })
        .unwrap_err();
        assert!(error.message.contains("fsync"), "{error:?}");
        assert_eq!(fs::read(&path).unwrap(), b"good");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_directory_sync_reports_the_error_after_publication() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profile");
        write_durable_bytes(&path, b"old", Some(0o600), 0o700).unwrap();
        FAIL_NEXT_DIR_SYNC.set(true);
        let error = write_durable_bytes(&path, b"new", Some(0o600), 0o700).unwrap_err();
        assert!(error.message.contains("fsync"), "{error:?}");
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    #[test]
    fn dropping_a_stage_removes_its_temp_and_preserves_the_last_published_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("state");
        stage(&file, b"saved", Some(0o600), 0o700)
            .unwrap()
            .replace(&file)
            .unwrap();
        drop(stage(&file, b"pending", Some(0o400), 0o700).unwrap());
        assert_eq!(fs::read(&file).unwrap(), b"saved");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn atomic_temp_is_private_before_any_bytes_are_written() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("private-stage");
        let (temp, staged) = atomic_temp(&dir.join("kept.json"), Some(0o600)).unwrap();
        assert_eq!(
            fs::metadata(&temp.path).unwrap().permissions().mode() & 0o077,
            0
        );
        drop(staged);
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn removes_a_folder_without_following_a_link_out_of_it() {
        let dir = temp("remove");
        let outside = dir.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("kept.txt"), "kept").unwrap();
        let target = dir.join("target");
        fs::create_dir_all(target.join("deep/er")).unwrap();
        fs::write(target.join("deep/er/file"), "x").unwrap();
        std::os::unix::fs::symlink(&outside, target.join("link")).unwrap();
        let readonly = target.join("deep/readonly");
        fs::write(&readonly, "r").unwrap();
        chmod(&readonly, 0o444).unwrap();
        remove(&target, true, &Scope::detached()).unwrap();
        assert!(!target.exists());
        assert_eq!(
            fs::read_to_string(outside.join("kept.txt")).unwrap(),
            "kept"
        );
        remove(&target, false, &Scope::detached()).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn removes_windows_directory_links_without_touching_their_target() {
        use std::os::windows::fs::symlink_dir;
        let dir = temp("windows-links");
        let outside = dir.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("kept.txt"), "kept").unwrap();
        let target = dir.join("target");
        fs::create_dir_all(&target).unwrap();
        symlink_dir(&outside, target.join("symlink")).unwrap();
        let junction = target.join("junction");
        let made = std::process::Command::new("cmd.exe")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&outside)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        assert!(fs::symlink_metadata(&junction).unwrap().is_symlink());
        remove(&target, true, &Scope::detached()).unwrap();
        assert!(!target.exists());
        assert_eq!(fs::read(outside.join("kept.txt")).unwrap(), b"kept");
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn removes_a_windows_readonly_file_and_a_long_path() {
        let dir = temp("windows-readonly");
        let deep = dir
            .join("long-component".repeat(10))
            .join("long-component".repeat(10));
        fs::create_dir_all(&deep).unwrap();
        let file = deep.join("readonly");
        fs::write(&file, "git object").unwrap();
        chmod(&file, 0o444).unwrap();
        assert!(fs::metadata(&file).unwrap().permissions().readonly());
        remove(&dir, true, &Scope::detached()).unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn refuses_an_entry_that_is_not_inside() {
        for good in ["a", "a/b/", ".env", "a/./b", "..a", "a..", "node_modules/"] {
            assert!(relative_entries([good]).is_ok(), "{good}");
        }
        for bad in [
            "",
            "/",
            "/etc",
            "../outside/",
            "a/../../b",
            ".",
            "./",
            "a/..",
            "x\0y",
        ] {
            assert_eq!(
                relative_entries(["a", bad]).unwrap_err().code,
                "invalid_entry",
                "{bad:?}"
            );
        }
        #[cfg(windows)]
        for bad in [
            "C:\\x",
            "C:x",
            "\\\\server\\share",
            "\\x",
            "a\\..\\..\\b",
            "f:stream",
        ] {
            assert_eq!(
                relative_entries([bad]).unwrap_err().code,
                "invalid_entry",
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_cancelled_removal_takes_nothing() {
        let dir = temp("cancelled");
        fs::write(dir.join("file"), "x").unwrap();
        let scope = Scope::detached();
        scope.cancel();
        assert_eq!(remove(&dir, false, &scope).unwrap_err(), Fault::cancelled());
        assert!(dir.join("file").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn replaces_a_file_whole_and_never_after_a_cancel() {
        let dir = temp("atomic");
        let file = dir.join("nested/state.json");
        assert!(write_atomic(&file, b"one", 0o600, 0o700, &Scope::detached()).unwrap());
        assert_eq!(fs::read(&file).unwrap(), b"one");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let scope = Scope::detached();
        scope.cancel();
        assert!(write_atomic(&file, b"two", 0o600, 0o700, &scope).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"one");
        let left: Vec<_> = fs::read_dir(dir.join("nested")).unwrap().collect();
        assert_eq!(left.len(), 1, "no temp file is left");
        let _ = fs::remove_dir_all(&dir);
    }
}
