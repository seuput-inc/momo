//! Every finished upload the store can track starts with an empty private directory.
//! Each local session adds one opaque name before submission, including across restarts.
//! No records, legacy uploads, unknown sessions and incomplete reads never authorize deletion.
use super::*;
use crate::fs::disk::linked;
use std::collections::HashSet;

pub(super) const OWNERS: &str = ".owners";

/// No session path or provider-supplied text in the store's metadata.
pub fn owner(backend: &str, session: &str) -> String {
    crate::sha256_hex(format!("{backend}\0{session}").as_bytes())
}

#[derive(Default, Debug, PartialEq)]
pub struct Removed {
    pub count: usize,
    pub bytes: u64,
}

pub(super) fn directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !linked(&m))
}

impl Inner {
    fn tracked(&self, folder: &Path) -> bool {
        directory(&self.root)
            && folder.parent().is_some_and(directory)
            && directory(folder)
            && directory(&folder.join(OWNERS))
    }

    /// Serialized with expiry. Do not recreate a missing upload or upgrade legacy files:
    /// their earlier references are unknown.
    pub(super) fn pin(&self, folder: &Path, key: &str) -> io::Result<()> {
        if !self.tracked(folder) {
            return match fs::symlink_metadata(folder.join(OWNERS)) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                _ => Err(io::ErrorKind::InvalidData.into()),
            };
        }
        let marker = folder.join(OWNERS).join(key);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        match options.open(marker) {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn expire(&self, folder: &Path, deleted: &HashSet<String>) -> Option<u64> {
        if !self.tracked(folder) {
            return None;
        }
        let owners = folder.join(OWNERS);
        let mut known = false;
        for entry in fs::read_dir(&owners).ok()? {
            let entry = entry.ok()?;
            if !deleted.contains(entry.file_name().to_str()?) || !entry.file_type().ok()?.is_file()
            {
                return None;
            }
            known = true;
        }
        if !known {
            return None;
        }
        // Only the single regular file we measured may go. Unexpected siblings,
        // links or a still-arriving file mean the store cannot establish ownership.
        let mut payload = None;
        for entry in fs::read_dir(folder).ok()? {
            let entry = entry.ok()?;
            if entry.file_name() == OWNERS {
                continue;
            }
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).ok()?;
            if payload.is_some() || !meta.is_file() || linked(&meta) || entry.file_name() == PARTIAL
            {
                return None;
            }
            payload = Some((path, meta.len()));
        }
        let (path, bytes) = payload?;
        fs::remove_file(path).ok()?;
        let _ = fs::remove_dir_all(owners);
        let _ = fs::remove_dir(folder);
        Some(bytes)
    }

    fn sweep(&self, now: i64, ttl_ms: i64, deleted: &HashSet<String>) -> Removed {
        let mut removed = Removed::default();
        if deleted.is_empty() || !directory(&self.root) {
            return removed;
        }
        for device in entries(&self.root) {
            let base = self.root.join(device);
            if !directory(&base) {
                continue;
            }
            for name in entries(&base) {
                let dir = base.join(name);
                if !directory(&dir) {
                    continue;
                }
                let _guard = self.retention.relock();
                if let Some(time) = mtime_ms(&dir)
                    && now as f64 - time > ttl_ms as f64
                    && let Some(bytes) = self.expire(&dir, deleted)
                {
                    removed.count += 1;
                    removed.bytes = removed.bytes.saturating_add(bytes);
                }
            }
        }
        removed
    }
}

impl UploadStore {
    /// Check and record before the lane gets a prompt. A missing session is an
    /// indefinite hold, never an empty owner list.
    pub async fn for_turn(
        &self,
        files: Vec<String>,
        mut folders: Vec<PathBuf>,
        backend: &'static str,
        session: Option<String>,
    ) -> Result<Vec<String>, Fault> {
        let inner = Arc::clone(&self.inner);
        blocking(move || {
            let _guard = inner.retention.relock();
            let missing = inner.missing(&files);
            // A refused turn stays in the composer, with every surviving attachment.
            let key = session
                .as_deref()
                .filter(|s| !s.is_empty())
                .map_or_else(|| "unknown".to_owned(), |s| owner(backend, s));
            for file in files {
                let path = resolve(Path::new(&file));
                if let Ok(rest) = path.strip_prefix(&inner.root)
                    && rest.components().count() == 3
                    && let Some(folder) = path.parent()
                {
                    folders.push(folder.to_owned());
                }
            }
            folders.sort_unstable();
            folders.dedup();
            for folder in folders {
                let folder = resolve(&folder);
                if let Ok(rest) = folder.strip_prefix(&inner.root)
                    && rest.components().count() == 2
                {
                    inner
                        .pin(&folder, &key)
                        .map_err(|_| Fault::internal("Could not retain attachment"))?;
                }
            }
            Ok(missing)
        })
        .await
    }

    /// The fork may inherit the full history, a subset or just a draft.
    /// Its references cannot be established from later turn submissions.
    pub async fn keep_for_fork(&self, backend: &'static str, session: String) -> Result<(), Fault> {
        let inner = Arc::clone(&self.inner);
        blocking(move || {
            let key = owner(backend, &session);
            let keep = || -> io::Result<()> {
                if !inner.root.try_exists()? || !directory(&inner.root) {
                    return Ok(());
                }
                for device in fs::read_dir(&inner.root)? {
                    let base = device?.path();
                    if !directory(&base) {
                        continue;
                    }
                    for folder in fs::read_dir(base)? {
                        let dir = folder?.path();
                        let _guard = inner.retention.relock();
                        if inner.tracked(&dir) && dir.join(OWNERS).join(&key).try_exists()? {
                            inner.pin(&dir, "fork")?;
                        }
                    }
                }
                Ok(())
            };
            keep().map_err(|_| Fault::internal("Could not retain fork attachments"))
        })
        .await
    }

    pub async fn sweep_deleted(&self, now: i64, ttl_ms: i64, deleted: HashSet<String>) -> Removed {
        let inner = Arc::clone(&self.inner);
        blocking(move || inner.sweep(now, ttl_ms, &deleted)).await
    }
}
