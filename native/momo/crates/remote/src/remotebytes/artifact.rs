//! The bytes of a result artifact crossing between paired computers (item 71, wave 5): the execution host reads a
//! file of a managed worker's worktree for the item owner (`export`), and the owner stages what arrives and keeps it
//! only when its size and SHA-256 are what the host declared (`Incoming`). The ledger that decides who may send,
//! keep or read an artifact is `agentctl::service::paired_artifacts`; nothing here knows about items.
//!
//! - A name a peer gives is a relative path of plain parts (`safe_parts`): no root, drive, `..`, `.`, NUL, colon or
//!   backslash, at most `MAX_PARTS` parts and `MAX_NAME_BYTES` bytes.
//! - `export` walks those parts from the canonical root with `symlink_metadata`, so a symlink or junction anywhere on
//!   the way is refused even when it points back inside, then checks the opened file's canonical path is still
//!   inside the canonical root. Only a regular file of at most `ARTIFACT_MAX_BYTES` is read.
//! - `Incoming` stages in `<dir>/incoming/` as a `tempfile`, which removes itself when dropped: a transfer the link
//!   cut, a fence that moved, a size or hash that did not match leave no partial file. A finished one is renamed
//!   into `<dir>/blobs/<sha256>` in one step. `sweep_incoming` removes what a crash left.

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

/// The most one artifact may weigh.
pub const ARTIFACT_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// The most one request carries (its base64 stays well inside the link's 16 MiB frame).
pub const ARTIFACT_CHUNK_BYTES: u64 = 4 * 1024 * 1024;
const MAX_NAME_BYTES: usize = 1024;
const MAX_PARTS: usize = 32;

/// Why bytes were refused, as a stable code (`ipcError.<code>` in the renderer) and the English detail.
#[derive(Clone, Debug, PartialEq)]
pub struct Refused {
    pub code: &'static str,
    pub message: String,
}

impl Refused {
    pub fn new(code: &'static str, message: impl Into<String>) -> Refused {
        Refused {
            code,
            message: message.into(),
        }
    }
}

fn denied(message: impl Into<String>) -> Refused {
    Refused::new("artifact_denied", message)
}

fn corrupt(message: impl Into<String>) -> Refused {
    Refused::new("artifact_corrupt", message)
}

pub fn is_sha256(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The plain parts of a relative name a peer gave, or None when it could leave the folder it is read from.
pub fn safe_parts(name: &str) -> Option<Vec<&str>> {
    if name.len() > MAX_NAME_BYTES {
        return None;
    }
    relative_parts(name).filter(|parts| parts.len() <= MAX_PARTS)
}

/// Lexical checks shared with attachment manifests. Each caller supplies its own length and depth policy.
pub(crate) fn relative_parts(name: &str) -> Option<Vec<&str>> {
    if name.is_empty() || name.contains(['\\', ':', '\0']) {
        return None;
    }
    let parts: Vec<&str> = name.split('/').collect();
    let plain = parts.iter().all(|part| {
        !part.is_empty()
            && *part != "."
            && *part != ".."
            && !part.chars().any(char::is_control)
            && matches!(
                Path::new(part).components().collect::<Vec<_>>().as_slice(),
                [Component::Normal(_)]
            )
    });
    plain.then_some(parts)
}

/// One read of an artifact on the host: the file's size, its SHA-256 (on the read from offset 0 only, which the
/// owner checks the whole transfer against) and the bytes from `offset`.
#[derive(Debug)]
pub struct Exported {
    pub size: u64,
    pub sha256: Option<String>,
    pub offset: u64,
    pub bytes: Vec<u8>,
}

/// `length` bytes (at most `ARTIFACT_CHUNK_BYTES`) of `name` from `offset`, read inside `root` and nowhere else.
pub fn export(root: &Path, name: &str, offset: u64, length: u64) -> Result<Exported, Refused> {
    let parts =
        safe_parts(name).ok_or_else(|| denied("access denied: not a path inside the worktree"))?;
    let root = fs::canonicalize(root).map_err(|_| denied("access denied: the worktree is gone"))?;
    if !root.is_dir() {
        return Err(denied("access denied: the worktree is gone"));
    }
    let mut path = root.clone();
    let last = parts.len() - 1;
    for (index, part) in parts.iter().enumerate() {
        path.push(part);
        let meta = fs::symlink_metadata(&path)
            .map_err(|_| Refused::new("artifact_missing", "No such file in the worktree"))?;
        let kind = meta.file_type();
        if kind.is_symlink() || is_reparse_point(&meta) {
            return Err(denied("access denied: a link on the way"));
        }
        if index < last && !kind.is_dir() || index == last && !kind.is_file() {
            return Err(denied("access denied: not a regular file"));
        }
    }
    let mut file = fs::File::open(&path)
        .map_err(|_| Refused::new("artifact_missing", "No such file in the worktree"))?;
    // The path checked above could have been swapped between the walk and the open: what was opened must still be a
    // regular file whose canonical path lies inside the root.
    let opened = file.metadata().map_err(|_| denied("access denied"))?;
    let canonical = fs::canonicalize(&path).map_err(|_| denied("access denied"))?;
    if !opened.is_file() || !canonical.starts_with(&root) || canonical == root {
        return Err(denied("access denied: outside the worktree"));
    }
    let size = opened.len();
    if size > ARTIFACT_MAX_BYTES {
        return Err(Refused::new("file_too_large", "The artifact is too large"));
    }
    if offset > size {
        return Err(Refused::new(
            "invalid_params",
            "Read past the end of the artifact",
        ));
    }
    let sha256 = if offset == 0 {
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let n = file
                .read(&mut buffer)
                .map_err(|_| corrupt("The artifact could not be read"))?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
        }
        file.seek(SeekFrom::Start(0))
            .map_err(|_| corrupt("The artifact could not be read"))?;
        Some(crate::hex(&hasher.finalize()))
    } else {
        file.seek(SeekFrom::Start(offset))
            .map_err(|_| corrupt("The artifact could not be read"))?;
        None
    };
    let want = length.min(ARTIFACT_CHUNK_BYTES).min(size - offset);
    let mut bytes = Vec::with_capacity(want as usize);
    file.take(want)
        .read_to_end(&mut bytes)
        .map_err(|_| corrupt("The artifact could not be read"))?;
    Ok(Exported {
        size,
        sha256,
        offset,
        bytes,
    })
}

#[cfg(windows)]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_: &fs::Metadata) -> bool {
    false
}

pub fn incoming_dir(dir: &Path) -> PathBuf {
    dir.join("incoming")
}

pub fn blob_path(dir: &Path, sha256: &str) -> PathBuf {
    dir.join("blobs").join(sha256)
}

/// Removes every staged file a crash left (none is ever resumed: a transfer starts over).
pub fn sweep_incoming(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(incoming_dir(dir)) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| fs::remove_file(entry.path()).is_ok())
        .count()
}

/// An artifact on its way in: staged bytes counted and hashed as they come. Dropped unfinished, it leaves nothing.
pub struct Incoming {
    staged: tempfile::NamedTempFile,
    hasher: Sha256,
    received: u64,
    size: u64,
    sha256: String,
}

impl Incoming {
    /// Starts staging an artifact the host declared `size` bytes with SHA-256 `sha256`.
    pub fn start(dir: &Path, size: u64, sha256: &str) -> Result<Incoming, Refused> {
        if !is_sha256(sha256) {
            return Err(corrupt("The host sent no valid SHA-256"));
        }
        if size > ARTIFACT_MAX_BYTES {
            return Err(Refused::new("file_too_large", "The artifact is too large"));
        }
        let incoming = incoming_dir(dir);
        fs::create_dir_all(&incoming)
            .map_err(|e| Refused::new("artifact_unavailable", e.to_string()))?;
        let staged = tempfile::Builder::new()
            .prefix("artifact-")
            .suffix(".part")
            .tempfile_in(&incoming)
            .map_err(|e| Refused::new("artifact_unavailable", e.to_string()))?;
        Ok(Incoming {
            staged,
            hasher: Sha256::new(),
            received: 0,
            size,
            sha256: sha256.to_owned(),
        })
    }

    pub fn received(&self) -> u64 {
        self.received
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    #[cfg(test)]
    pub fn staged_path(&self) -> &Path {
        self.staged.path()
    }

    /// The next bytes, which must start where the last ended and stay inside the declared size.
    pub fn append(&mut self, offset: u64, bytes: &[u8]) -> Result<(), Refused> {
        if offset != self.received {
            return Err(corrupt("A part of the artifact arrived out of order"));
        }
        if self.received + bytes.len() as u64 > self.size {
            return Err(corrupt("The artifact is longer than the host declared"));
        }
        self.staged
            .write_all(bytes)
            .map_err(|e| Refused::new("artifact_unavailable", e.to_string()))?;
        self.hasher.update(bytes);
        self.received += bytes.len() as u64;
        Ok(())
    }

    /// Checks the whole transfer and moves it to `<dir>/blobs/<sha256>` in one rename (the same bytes kept already:
    /// the staged copy goes). Fails, and leaves nothing staged, on a short transfer or other bytes.
    pub fn finish(self, dir: &Path) -> Result<PathBuf, Refused> {
        let Incoming {
            mut staged,
            hasher,
            received,
            size,
            sha256,
        } = self;
        if received != size {
            return Err(corrupt("The artifact arrived incomplete"));
        }
        if crate::hex(&hasher.finalize()) != sha256 {
            return Err(corrupt(
                "The artifact's SHA-256 does not match what the host declared",
            ));
        }
        staged
            .as_file_mut()
            .sync_all()
            .map_err(|e| Refused::new("artifact_unavailable", e.to_string()))?;
        let dest = blob_path(dir, &sha256);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| Refused::new("artifact_unavailable", e.to_string()))?;
        }
        if read_verified(&dest, &sha256).is_some() {
            return Ok(dest);
        }
        staged
            .persist(&dest)
            .map_err(|e| Refused::new("artifact_unavailable", e.error.to_string()))?;
        Ok(dest)
    }
}

/// The bytes at `path` when they hash to `sha256`; None when missing or damaged.
pub fn read_verified(path: &Path, sha256: &str) -> Option<Vec<u8>> {
    let bytes = fs::read(path).ok()?;
    (crate::sha256_hex(&bytes) == sha256).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(bytes: &[u8]) -> String {
        crate::sha256_hex(bytes)
    }

    fn staged_count(dir: &Path) -> usize {
        fs::read_dir(incoming_dir(dir)).map_or(0, |entries| entries.count())
    }

    #[test]
    fn names_that_could_leave_the_root_are_refused() {
        for name in [
            "",
            "..",
            "../x",
            "a/../../x",
            "a/./b",
            "/etc/passwd",
            "C:/Windows/win.ini",
            "C:x",
            "a\\..\\b",
            "a//b",
            "a/",
            "a\0b",
            "a\nb",
        ] {
            assert!(safe_parts(name).is_none(), "{name:?} must be refused");
        }
        assert_eq!(
            safe_parts("out/report.md").unwrap(),
            vec!["out", "report.md"]
        );
        assert!(safe_parts(&"a/".repeat(40)).is_none());
    }

    #[test]
    fn export_reads_inside_the_root_and_hashes_the_whole_file() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("out")).unwrap();
        let body = b"result artifact bytes".repeat(1000);
        fs::write(root.path().join("out/report.md"), &body).unwrap();
        let first = export(root.path(), "out/report.md", 0, 100).unwrap();
        assert_eq!(first.size, body.len() as u64);
        assert_eq!(first.sha256.as_deref(), Some(sha(&body).as_str()));
        assert_eq!(first.bytes, body[..100]);
        let rest = export(root.path(), "out/report.md", 100, u64::MAX).unwrap();
        assert_eq!(rest.sha256, None);
        assert_eq!(rest.bytes, body[100..]);
        assert_eq!(
            export(root.path(), "out/report.md", body.len() as u64 + 1, 1)
                .unwrap_err()
                .code,
            "invalid_params"
        );
    }

    #[test]
    fn export_refuses_traversal_directories_and_missing_files() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("tree");
        fs::create_dir(&root).unwrap();
        fs::write(parent.path().join("secret.txt"), b"host secret").unwrap();
        fs::create_dir(root.join("dir")).unwrap();
        for name in ["../secret.txt", "dir/../../secret.txt"] {
            assert_eq!(
                export(&root, name, 0, 10).unwrap_err().code,
                "artifact_denied"
            );
        }
        let absolute = parent.path().join("secret.txt");
        assert_eq!(
            export(&root, &absolute.to_string_lossy(), 0, 10)
                .unwrap_err()
                .code,
            "artifact_denied"
        );
        assert_eq!(
            export(&root, "dir", 0, 10).unwrap_err().code,
            "artifact_denied"
        );
        assert_eq!(
            export(&root, "nope.txt", 0, 10).unwrap_err().code,
            "artifact_missing"
        );
        assert_eq!(
            export(&parent.path().join("gone"), "x", 0, 10)
                .unwrap_err()
                .code,
            "artifact_denied"
        );
    }

    #[cfg(unix)]
    #[test]
    fn export_refuses_a_symlink_anywhere_on_the_way() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("tree");
        fs::create_dir_all(root.join("inside")).unwrap();
        fs::write(parent.path().join("secret.txt"), b"host secret").unwrap();
        fs::write(root.join("inside/ok.txt"), b"ok").unwrap();
        std::os::unix::fs::symlink(parent.path().join("secret.txt"), root.join("leak.txt"))
            .unwrap();
        std::os::unix::fs::symlink(parent.path(), root.join("up")).unwrap();
        std::os::unix::fs::symlink(root.join("inside/ok.txt"), root.join("same.txt")).unwrap();
        for name in ["leak.txt", "up/secret.txt", "same.txt"] {
            assert_eq!(
                export(&root, name, 0, 10).unwrap_err().code,
                "artifact_denied",
                "{name}"
            );
        }
        assert_eq!(export(&root, "inside/ok.txt", 0, 10).unwrap().bytes, b"ok");
    }

    #[cfg(windows)]
    #[test]
    fn export_refuses_a_junction_or_symlink_on_windows() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("tree");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(parent.path().join("outside")).unwrap();
        fs::write(parent.path().join("outside/secret.txt"), b"host secret").unwrap();
        // A junction needs no privilege, unlike a symlink.
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(root.join("up"))
            .arg(parent.path().join("outside"))
            .output()
            .is_ok_and(|out| out.status.success());
        if made {
            assert_eq!(
                export(&root, "up/secret.txt", 0, 10).unwrap_err().code,
                "artifact_denied"
            );
        }
        if std::os::windows::fs::symlink_file(
            parent.path().join("outside/secret.txt"),
            root.join("leak.txt"),
        )
        .is_ok()
        {
            assert_eq!(
                export(&root, "leak.txt", 0, 10).unwrap_err().code,
                "artifact_denied"
            );
        }
    }

    #[test]
    fn a_whole_transfer_lands_under_its_hash_and_leaves_no_staged_file() {
        let dir = tempfile::tempdir().unwrap();
        let body = b"0123456789".repeat(50);
        let mut incoming = Incoming::start(dir.path(), body.len() as u64, &sha(&body)).unwrap();
        incoming.append(0, &body[..200]).unwrap();
        assert_eq!(staged_count(dir.path()), 1);
        incoming.append(200, &body[200..]).unwrap();
        let landed = incoming.finish(dir.path()).unwrap();
        assert_eq!(landed, blob_path(dir.path(), &sha(&body)));
        assert_eq!(read_verified(&landed, &sha(&body)).unwrap(), body);
        assert_eq!(staged_count(dir.path()), 0);
    }

    #[test]
    fn a_cut_tampered_or_oversized_transfer_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let body = b"payload".repeat(10);
        // Cut off: the link went away after one part.
        let mut cut = Incoming::start(dir.path(), body.len() as u64, &sha(&body)).unwrap();
        cut.append(0, &body[..10]).unwrap();
        let staged = cut.staged_path().to_path_buf();
        assert!(staged.exists());
        drop(cut);
        assert!(!staged.exists());
        // Finished short.
        let mut short = Incoming::start(dir.path(), body.len() as u64, &sha(&body)).unwrap();
        short.append(0, &body[..10]).unwrap();
        assert_eq!(
            short.finish(dir.path()).unwrap_err().code,
            "artifact_corrupt"
        );
        // Other bytes than the hash the host declared.
        let mut tampered = Incoming::start(dir.path(), body.len() as u64, &sha(&body)).unwrap();
        let mut evil = body.clone();
        evil[3] ^= 0xff;
        tampered.append(0, &evil).unwrap();
        assert_eq!(
            tampered.finish(dir.path()).unwrap_err().code,
            "artifact_corrupt"
        );
        // More than declared, and out of order.
        let mut long = Incoming::start(dir.path(), 4, &sha(b"abcd")).unwrap();
        assert_eq!(
            long.append(0, b"abcde").unwrap_err().code,
            "artifact_corrupt"
        );
        assert_eq!(long.append(2, b"cd").unwrap_err().code, "artifact_corrupt");
        drop(long);
        assert_eq!(
            Incoming::start(dir.path(), ARTIFACT_MAX_BYTES + 1, &sha(b"x"))
                .err()
                .unwrap()
                .code,
            "file_too_large"
        );
        assert!(Incoming::start(dir.path(), 1, "not-a-hash").is_err());
        assert_eq!(staged_count(dir.path()), 0);
        assert!(!dir.path().join("blobs").exists());
    }

    #[test]
    fn a_crash_leftover_is_swept() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(incoming_dir(dir.path())).unwrap();
        fs::write(incoming_dir(dir.path()).join("artifact-x.part"), b"half").unwrap();
        assert_eq!(sweep_incoming(dir.path()), 1);
        assert_eq!(staged_count(dir.path()), 0);
    }

    #[test]
    fn a_damaged_blob_does_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = blob_path(dir.path(), &sha(b"good"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"evil").unwrap();
        assert!(read_verified(&path, &sha(b"good")).is_none());
    }
}
