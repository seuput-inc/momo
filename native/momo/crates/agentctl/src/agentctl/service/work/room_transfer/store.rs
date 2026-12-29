//! Immutable outgoing snapshots and transfer decisions live outside room-files, whose
//! sweep removes unreferenced uploads. Never schedule a rejected decision for later.
use std::path::{Path, PathBuf};
use std::{fs, io};

use serde::{Serialize, de::DeserializeOwned};

use super::{Fail, R, fail, link};

pub(super) struct Store(Option<PathBuf>);

impl Store {
    pub fn new(items: Option<&Path>) -> Self {
        Self(items.map(|path| path.with_file_name("room-transfers")))
    }

    fn path(&self, key: &str) -> R<PathBuf> {
        let root = self
            .0
            .as_ref()
            .ok_or_else(|| Fail::other("Group transfers require a saved profile."))?;
        if key.is_empty()
            || key.starts_with('.')
            || !key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.'))
        {
            return fail("Invalid group transaction reference.");
        }
        let file = root.join(key);
        for path in [root, &file] {
            match fs::symlink_metadata(path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                Ok(meta)
                    if !crate::fs::disk::linked(&meta)
                        && (if path == root {
                            meta.is_dir()
                        } else {
                            meta.is_file()
                        }) => {}
                _ => return fail("Cannot verify the group transfer journal."),
            }
        }
        Ok(file)
    }

    pub fn directory(&self, key: &str) -> R<PathBuf> {
        let file = self.path(key)?;
        let dir = file.with_extension("stage");
        if let Err(e) = fs::create_dir(&dir)
            && e.kind() != io::ErrorKind::AlreadyExists
        {
            return fail("Cannot create transfer folder.");
        }
        if !dir
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_dir() && !crate::fs::disk::linked(&meta))
        {
            return fail("Invalid transfer folder.");
        }
        Ok(dir)
    }

    pub fn load<T: DeserializeOwned>(&self, key: &str) -> R<Option<T>> {
        match fs::read(self.path(key)?) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|_| Fail::other("Unreadable group transfer journal.")),
            Err(_) => fail("Could not read the group transfer journal."),
        }
    }

    pub fn save(&self, key: &str, value: &impl Serialize) -> R<()> {
        let bytes = serde_json::to_vec(value)
            .map_err(|_| Fail::other("Invalid group transfer journal."))?;
        write(&self.path(key)?, &bytes)
    }

    pub fn archive(&self, bytes: &[u8]) -> R<String> {
        let digest = momo_base::sha256_hex(bytes);
        let file = self.path(&format!("{digest}.snapshot"))?;
        match fs::read(&file) {
            Ok(old) if old == bytes => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => write(&file, bytes)?,
            _ => return fail("The saved group snapshot cannot be replaced."),
        }
        Ok(digest)
    }

    pub fn snapshot(&self, digest: &str) -> R<Vec<u8>> {
        if link::digest(digest) {
            let file = self.path(&format!("{digest}.snapshot"))?;
            if let Ok(bytes) = fs::read(file)
                && momo_base::sha256_hex(&bytes) == digest
            {
                return Ok(bytes);
            }
        }
        fail("The group snapshot is missing or has changed.")
    }
}

fn write(file: &Path, bytes: &[u8]) -> R<()> {
    crate::disk::tree::write_durable_bytes(file, bytes, Some(0o600), 0o700)
        .map_err(|_| Fail::other("Could not save the group transfer. Check the disk and retry."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_and_receipts_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(Some(&dir.path().join("items.json")));
        let digest = store.archive(b"source").unwrap();
        let path = store.path(&format!("{digest}.snapshot")).unwrap();
        assert_eq!(store.snapshot(&digest).unwrap(), b"source");
        fs::write(&path, b"changed").unwrap();
        assert!(store.snapshot(&digest).is_err());
        assert!(store.archive(b"source").is_err());
        assert_eq!(fs::read(path).unwrap(), b"changed");
        fs::write(store.path("pending").unwrap(), b"bad").unwrap();
        assert!(store.load::<String>("pending").is_err());
    }
}
