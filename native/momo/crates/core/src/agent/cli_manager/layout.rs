//! The managed CLI folder, `<userData>/cli-tools` (the person's own data folder: never `sudo`, never UAC):
//!
//! ```text
//! cli-tools/
//!   state.json                 last checks, preferences between a managed and a system copy, deferred updates
//!   <bin>/current              the active version, one line, replaced atomically
//!   <bin>/versions/<version>/  one complete install per version (claude, agy: the binary; codex: its package)
//!   <bin>/.staging-<id>/       a download in progress; removed on success and on failure
//! ```
//!
//! A new version is completed in staging, renamed into `versions/`, and only then named in `current`, so a running
//! session keeps the files it started from (Windows locks a running `.exe`; macOS keeps an open inode) and the next
//! spawn reads the new one. Superseded versions are removed once no running process uses them; nothing is kept as a
//! backup.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::recipes::{Platform, exe_rel_path, is_plain_version};
use crate::agent::types::ProviderCliKind;

static STAGING_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub struct Layout {
    pub root: PathBuf,
    pub platform: Platform,
}

impl Layout {
    pub fn tool_dir(&self, bin: &str) -> PathBuf {
        self.root.join(bin)
    }

    pub fn versions_dir(&self, bin: &str) -> PathBuf {
        self.tool_dir(bin).join("versions")
    }

    pub fn version_dir(&self, bin: &str, version: &str) -> PathBuf {
        self.versions_dir(bin).join(version)
    }

    pub fn pointer(&self, bin: &str) -> PathBuf {
        self.tool_dir(bin).join("current")
    }

    pub fn state_file(&self) -> PathBuf {
        self.root.join("state.json")
    }

    /// A fresh staging folder name (not created).
    pub fn staging_dir(&self, bin: &str) -> PathBuf {
        let n = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
        self.tool_dir(bin)
            .join(format!(".staging-{}-{n}", std::process::id()))
    }

    /// The executable inside `version`'s folder.
    pub fn exe(&self, kind: ProviderCliKind, bin: &str, version: &str) -> Option<PathBuf> {
        Some(
            self.version_dir(bin, version)
                .join(exe_rel_path(kind, self.platform)?),
        )
    }

    /// The active managed version, when its executable is there.
    pub fn active(&self, kind: ProviderCliKind, bin: &str) -> Option<(String, PathBuf)> {
        let text = std::fs::read_to_string(self.pointer(bin)).ok()?;
        let version = text.trim();
        if !is_plain_version(version) {
            return None;
        }
        let exe = self.exe(kind, bin, version)?;
        exe.is_file().then(|| (version.to_owned(), exe))
    }

    /// Names `version` active (atomic replace, retried while Windows holds the old file open).
    pub fn set_active(&self, bin: &str, version: &str) -> Result<(), String> {
        crate::disk::tree::write_atomic_if(
            &self.pointer(bin),
            format!("{version}\n").as_bytes(),
            None,
            0o755,
            &|| true,
        )
        .map(|_| ())
        .map_err(|fault| fault.message)
    }

    /// Removes every version folder but `keep` and those holding a path in `in_use`, plus leftover staging folders
    /// of this process's earlier runs (a crash) when no install is under way. Answers the versions removed.
    pub fn prune(
        &self,
        bin: &str,
        keep: Option<&str>,
        in_use: &[PathBuf],
        staging_idle: bool,
    ) -> Vec<String> {
        let mut removed = Vec::new();
        if let Ok(entries) = std::fs::read_dir(self.versions_dir(bin)) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if Some(name.as_str()) == keep {
                    continue;
                }
                let dir = entry.path();
                if in_use.iter().any(|path| path.starts_with(&dir)) {
                    continue;
                }
                if std::fs::remove_dir_all(&dir).is_ok() {
                    removed.push(name);
                }
            }
        }
        if staging_idle && let Ok(entries) = std::fs::read_dir(self.tool_dir(bin)) {
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy().starts_with(".staging-") {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
        removed
    }
}

/// Removes a staging folder when dropped, whatever the install's outcome.
pub struct StagingGuard(pub PathBuf);

impl Drop for StagingGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Whether the folder holding `exe` accepts a new file from this user (a self-updater replaces files beside it).
pub fn dir_writable(exe: &Path) -> bool {
    let Some(dir) = exe.parent() else {
        return false;
    };
    let probe = dir.join(format!(
        ".momo-write-probe-{}-{}",
        std::process::id(),
        STAGING_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(file) => {
            drop(file);
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Makes an extracted or downloaded executable runnable.
pub fn make_executable(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("{}: {e}", path.display()))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}
