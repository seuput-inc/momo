use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use momo_base::disk::tree::write_atomic_if;
use momo_base::fs::disk::linked;
use momo_base::{paths, sys};

use super::{Blocked, Error, FILE_LIMIT, Reason, Result, blob, check_path, check_text, component};
use crate::home_repo::storage::disk_error;

fn directory(meta: &Metadata, path: &str) -> Result<()> {
    if linked(meta) {
        return Err(Reason::Symlink.at(path));
    }
    if !meta.is_dir() {
        return Err(Reason::Unsupported.at(path));
    }
    Ok(())
}

fn root_dir(root: &Path) -> Result<PathBuf> {
    // lstat("link/") would inspect the destination.
    let root = paths::without_trailing_separators(root);
    directory(&root.symlink_metadata()?, "")?;
    Ok(root.canonicalize()?)
}

fn regular(meta: &Metadata, path: &str) -> Result<()> {
    if linked(meta) {
        return Err(Reason::Symlink.at(path));
    }
    if !meta.is_file() {
        return Err(Reason::Unsupported.at(path));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(Reason::Hardlink.at(path));
        }
        if meta.mode() & 0o111 != 0 {
            return Err(Reason::Unsupported.at(path));
        }
    }
    if meta.len() > FILE_LIMIT as u64 {
        return Err(Reason::TooLarge.at(path));
    }
    Ok(())
}

/// Follow only real directories, creating each missing component separately.
/// An existing parent that cannot be inspected is never treated as absent.
fn target(root: &Path, path: &str, create_dirs: bool) -> Result<Option<PathBuf>> {
    let root = root_dir(root)?;
    let mut dir = root.clone();
    let mut parts = path.split('/');
    let name = parts.next_back().ok_or(Error::InvalidPath)?;
    for part in parts {
        dir.push(part);
        if create_dirs {
            match crate::home_repo::storage::create_dir(&dir) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        match dir.symlink_metadata() {
            Ok(meta) => directory(&meta, path)?,
            Err(error) if !create_dirs && error.kind() == io::ErrorKind::NotFound => {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        }
    }
    if !dir.canonicalize()?.starts_with(root) {
        return Err(Reason::InvalidPath.at(path));
    }
    Ok(Some(dir.join(name)))
}

/// Check both the directory entry and the handle. Refuse a swapped-in special
/// file without waiting on a FIFO, or following a link to another machine.
fn existing(root: &Path, path: &str) -> Result<Option<(String, Metadata)>> {
    let Some(file) = target(root, path, false)? else {
        return Ok(None);
    };
    let meta = match file.symlink_metadata() {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    regular(&meta, path)?;
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, 0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    let handle = options.open(&file)?;
    let opened = handle.metadata()?;
    regular(&opened, path)?;
    #[cfg(windows)]
    if sys::file_identity(&handle)?.2 != 1 {
        return Err(Reason::Hardlink.at(path));
    }
    #[cfg(unix)]
    if !momo_base::fs::disk::same_entry(&meta, &opened, "", "") {
        return Err(Error::RevisionConflict);
    }
    let mut bytes = Vec::with_capacity(opened.len() as usize);
    (&handle)
        .take(FILE_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > FILE_LIMIT {
        return Err(Reason::TooLarge.at(path));
    }
    let after = handle.metadata()?;
    if after.len() != bytes.len() as u64 || opened.modified().ok() != after.modified().ok() {
        return Err(Error::RevisionConflict);
    }
    let text = String::from_utf8(bytes).map_err(|_| Reason::InvalidText.at(path))?;
    check_text(path, &text)?;
    Ok(Some((text, opened)))
}

pub fn read(root: &Path, path: &str) -> Result<Option<String>> {
    check_path(path)?;
    Ok(existing(root, path)?.map(|(text, _)| text))
}

/// Preflight both sides of a rename before writing either one. The writer
/// still compares the content and permissions immediately before replacement.
pub fn writable_blob(root: &Path, path: &str) -> Result<Option<String>> {
    check_path(path)?;
    existing(root, path)?
        .map(|(text, meta)| {
            if meta.permissions().readonly() {
                return Err(Reason::ReadOnly.at(path));
            }
            Ok(blob(text.as_bytes()))
        })
        .transpose()
}

/// Opening a clone in Finder or a Markdown editor may leave local files.
/// Ignore only those exact entries, never arbitrary patterns in .gitignore.
pub fn files(root: &Path) -> Result<Vec<String>> {
    checked_paths(root, true)
}

/// Git stages with -f in the private clone. Only .git itself is exempt there.
pub fn staged_files(root: &Path) -> Result<Vec<String>> {
    checked_paths(root, false)
}

fn checked_paths(root: &Path, working_tree: bool) -> Result<Vec<String>> {
    let mut blocked = Blocked::default();
    let paths = walk(root, working_tree, &mut blocked)?;
    blocked.finish()?;
    Ok(paths)
}

pub(in crate::home_repo) fn walk(
    root: &Path,
    working_tree: bool,
    blocked: &mut Blocked,
) -> Result<Vec<String>> {
    let root = root_dir(root)?;
    let mut todo = vec![(root.clone(), String::new())];
    let mut paths = Vec::new();
    while let Some((dir, prefix)) = todo.pop() {
        directory(&dir.symlink_metadata()?, prefix.trim_end_matches('/'))?;
        if !dir.canonicalize()?.starts_with(&root) {
            return Err(Error::InvalidPath);
        }
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                blocked.add("", Reason::InvalidPath);
                continue;
            };
            let path = format!("{prefix}{name}");
            let meta = entry.path().symlink_metadata()?;
            let result = if path == ".git"
                || (working_tree && matches!(name.as_str(), ".obsidian" | ".vscode" | ".idea"))
            {
                directory(&meta, &path)
            } else if working_tree && matches!(name.as_str(), ".DS_Store" | "Thumbs.db") {
                regular(&meta, &path)
            } else if meta.is_dir() {
                directory(&meta, &path)
                    .and_then(|_| component(&name).map_err(|reason| reason.at(&path)))
                    .map(|_| todo.push((entry.path(), format!("{path}/"))))
            } else {
                regular(&meta, &path)
                    .and_then(|_| check_path(&path))
                    .map(|_| paths.push(path))
            };
            if let Err(error) = result {
                blocked.collect(error)?;
            }
        }
    }
    paths.sort_unstable();
    Ok(paths)
}

/// The binding serializes mutations. Check for external edits again before
/// every rename (including sharing-violation retries). The caller journals
/// pending edits and repeats this entire check after a full-disk error.
pub fn write(root: &Path, path: &str, expected: Option<&str>, content: Option<&str>) -> Result<()> {
    write_with(root, path, expected, content, write_atomic_if)
}

type Replace = fn(
    &Path,
    &[u8],
    Option<u32>,
    u32,
    &dyn Fn() -> bool,
) -> std::result::Result<bool, momo_base::server::Fault>;

pub(super) fn write_with(
    root: &Path,
    path: &str,
    expected: Option<&str>,
    content: Option<&str>,
    replace: Replace,
) -> Result<()> {
    check_path(path)?;
    if let Some(text) = content {
        check_text(path, text)?;
    }
    let old = existing(root, path)?;
    let before = old.as_ref().map(|(text, _)| text.as_str());
    if before.map(|text| blob(text.as_bytes())).as_deref() != expected {
        return Err(Error::RevisionConflict);
    }
    if before == content {
        return Ok(());
    }
    if old
        .as_ref()
        .is_some_and(|(_, meta)| meta.permissions().readonly())
    {
        return Err(Reason::ReadOnly.at(path));
    }
    let file = target(root, path, old.is_none())?.ok_or(Error::RevisionConflict)?;
    let current = || match (existing(root, path), &old) {
        (Ok(None), None) => true,
        (Ok(Some((text, meta))), Some((prior, original))) => {
            text == *prior && meta.permissions() == original.permissions()
        }
        _ => false,
    };
    let Some(text) = content else {
        if !current() {
            return Err(Error::RevisionConflict);
        }
        return Ok(fs::remove_file(file)?);
    };
    #[cfg(unix)]
    let mode = old.as_ref().map_or(0o600, |(_, meta)| {
        std::os::unix::fs::MetadataExt::mode(meta) & 0o777
    });
    #[cfg(windows)]
    let mode = 0o600;

    // For a create, a second writer may win even after current() said absent.
    // Publish a private complete sibling with the OS's no-replace operation.
    let dest = if old.is_none() {
        let mut nonce = [0_u8; 16];
        sys::random(&mut nonce)?;
        file.with_file_name(format!(".{}.tmp", momo_base::hex(&nonce)))
    } else {
        file.clone()
    };
    let replaced =
        replace(&dest, text.as_bytes(), Some(mode), 0o700, &current).map_err(disk_error)?;
    if !replaced {
        return Err(Error::RevisionConflict);
    }
    if old.is_none()
        && let Err(error) = sys::move_launcher_exclusive(&dest, &file)
    {
        let _ = fs::remove_file(dest);
        return Err(error.into());
    }
    Ok(())
}
