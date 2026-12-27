use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use momo_base::disk::{saves, tree};
use momo_base::fs::disk::linked;
use momo_base::server::Fault;
use rusqlite::{Connection, OpenFlags};

use super::{Error, Result};

pub(super) fn disk_error(fault: Fault) -> Error {
    if saves::disk_full(&fault) {
        Error::DiskFull
    } else {
        Error::InvalidPath
    }
}

/// Create exactly one component. The caller decides whether an existing entry is safe.
pub(super) fn create_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    fs::create_dir(path)
}

pub(super) fn directory(path: &Path) -> Result<()> {
    tree::make_dirs(path, 0o700).map_err(disk_error)?;
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || linked(&meta) {
        return Err(Error::InvalidPath);
    }
    Ok(())
}

pub(super) fn regular(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !linked(&meta) => {
            #[cfg(unix)]
            if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
                return Err(Error::InvalidPath);
            }
            Ok(true)
        }
        Ok(_) => Err(Error::InvalidPath),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn load<T: serde::de::DeserializeOwned>(file: &Path) -> Result<Option<T>> {
    let bytes = if let Some(data) = saves::waiting_content(file) {
        data
    } else if regular(file)? {
        if file.metadata()?.len() > 65536 {
            return Err(Error::InvalidPath);
        }
        fs::read(file)?
    } else {
        return Ok(None);
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| Error::InvalidPath)
}

pub(super) fn save(file: &Path, value: &impl serde::Serialize) -> Result<()> {
    regular(file)?;
    let bytes = serde_json::to_vec(value).map_err(|_| Error::InvalidPath)?;
    saves::write_kept(file, &bytes, Some(0o600), 0o700).map_err(disk_error)?;
    Ok(())
}

/// Canonicalize only the trusted parent (e.g. /var on macOS). Never resolve a
/// user-supplied SQLite path or an existing sidecar through a link.
pub(super) fn open_database(path: &Path) -> Result<Connection> {
    let parent = path.parent().ok_or(Error::InvalidPath)?;
    directory(parent)?;
    let file = path.file_name().ok_or(Error::InvalidPath)?;
    let path = parent.canonicalize()?.join(file);
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = file.to_owned();
        name.push(suffix);
        regular(&path.with_file_name(name))?;
    }
    if !regular(&path)? {
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&path)?;
    }
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(Duration::from_secs(3))?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF;")?;
    Ok(db)
}
