//! The managed CLI folder, `<userData>/cli-tools` (the person's own data folder: never `sudo`, never UAC):
//!
//! ```text
//! cli-tools/
//!   state.json                 last checks, preferences between a managed and a system copy, deferred updates
//!   <bin>/current              the active version, one line, replaced atomically
//!   <bin>/versions/<version>/  one complete install per version (claude, agy: the binary; codex: its package),
//!                              holding `.momo-managed`, the mark that Momo made it
//!   <bin>/.staging-<id>/       a download in progress, holding `.momo-staging`; removed on success, on failure and
//!                              at the next launch
//! ```
//!
//! A new version is completed in staging, renamed into `versions/`, and only then named in `current`, so a running
//! session keeps the files it started from (Windows locks a running `.exe`; macOS keeps an open inode) and the next
//! spawn reads the new one. Superseded versions are removed once no running process or open session uses them;
//! nothing is kept as a backup.
//!
//! **Only what Momo made is touched.** Every folder from the trusted `<userData>` down to the one written, run or
//! removed must be a real folder, not a link (a symlink, or a Windows junction or other reparse point): a `cli-tools`
//! or `versions` that a storage move or a profile restore turned into a link to elsewhere is refused, never followed.
//! A version folder is removed only when it carries the mark; an executable is used only when it is a regular file
//! reached through real folders inside its marked version folder.

use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::recipes::{Platform, exe_rel_path, is_plain_version};
use crate::agent::types::ProviderCliKind;

static STAGING_SEQ: AtomicU64 = AtomicU64::new(0);

/// The file inside every version folder Momo made (its contents name the CLI and version, for a person who looks).
pub const MARKER: &str = ".momo-managed";
const STAGING_PREFIX: &str = ".staging-";
/// The file inside every staging folder Momo made: only a marked one is ever removed.
const STAGING_MARKER: &str = ".momo-staging";

/// `rel` as its plain names, split on `/` and `\` alike (a recipe names Codex's `bin\codex.exe` on Windows): an
/// empty, `.` or `..` name, a root or a drive (`C:`) refuses it.
pub fn plain_parts(rel: &str) -> Result<Vec<&str>, String> {
    let parts: Vec<&str> = rel.split(['/', '\\']).collect();
    if parts
        .iter()
        .any(|part| part.is_empty() || *part == "." || *part == ".." || part.contains(':'))
    {
        return Err(format!("`{rel}` is not a plain path"));
    }
    Ok(parts)
}

#[derive(Clone, Debug)]
pub struct Layout {
    /// `<userData>/cli-tools`.
    pub root: PathBuf,
    /// The trusted folder above it (`<userData>`), from which every component is checked.
    pub base: PathBuf,
    pub platform: Platform,
}

/// A symlink, or on Windows any reparse point (a junction, a mount point, a symlink).
fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

/// Whether `path` itself is a real folder (not a link to one).
fn real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && !is_link(&meta))
}

/// Whether `path` itself is a regular file (not a link to one).
fn real_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && !is_link(&meta))
}

impl Layout {
    pub fn new(root: PathBuf, platform: Platform) -> Self {
        let base = root
            .parent()
            .map_or_else(|| root.clone(), Path::to_path_buf);
        Self {
            root,
            base,
            platform,
        }
    }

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

    /// Every folder from [`Self::base`] down to `dir` that exists is a real folder (no link, no reparse point), and
    /// `dir` is a plain path below the base. A component that does not exist yet ends the walk: Momo creates it.
    pub fn check_dirs(&self, dir: &Path) -> Result<(), String> {
        let rel = dir
            .strip_prefix(&self.base)
            .map_err(|_| format!("{} is outside Momo's data folder", dir.display()))?;
        let mut at = self.base.clone();
        for component in rel.components() {
            let Component::Normal(name) = component else {
                return Err(format!("{} is not a plain path", dir.display()));
            };
            at.push(name);
            match std::fs::symlink_metadata(&at) {
                Ok(meta) if is_link(&meta) => {
                    return Err(format!(
                        "{} is a link; Momo does not install, run or remove through it",
                        at.display()
                    ));
                }
                Ok(meta) if !meta.is_dir() => {
                    return Err(format!("{} is not a folder", at.display()));
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(format!("{}: {e}", at.display())),
            }
        }
        Ok(())
    }

    /// Creates `dir` (and the folders above it under the base) after [`Self::check_dirs`], and checks again.
    pub fn ensure_dir(&self, dir: &Path) -> Result<(), String> {
        self.check_dirs(dir)?;
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        self.check_dirs(dir)?;
        if real_dir(dir) {
            Ok(())
        } else {
            Err(format!("{} is not a folder", dir.display()))
        }
    }

    /// A new staging folder for `bin`, carrying Momo's staging mark, removed when the guard drops.
    pub fn create_staging(&self, bin: &str) -> Result<StagingGuard, String> {
        let tool = self.tool_dir(bin);
        self.ensure_dir(&tool)?;
        let n = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
        let staging = tool.join(format!("{STAGING_PREFIX}{}-{n}", std::process::id()));
        std::fs::create_dir(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
        let guard = StagingGuard {
            layout: self.clone(),
            dir: staging,
        };
        let marker = guard.dir.join(STAGING_MARKER);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&marker)
            .map_err(|e| format!("{}: {e}", marker.display()))?;
        Ok(guard)
    }

    /// Removes `dir` only when every folder from the base down to it is real and it carries the staging mark.
    fn remove_staging(&self, dir: &Path) {
        if self.check_dirs(dir).is_ok() && real_dir(dir) && real_file(&dir.join(STAGING_MARKER)) {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// Marks a finished package as Momo's before it moves into `versions/`.
    pub fn mark(&self, dir: &Path, kind: ProviderCliKind, version: &str) -> Result<(), String> {
        let text = serde_json::json!({ "cli": kind, "version": version }).to_string();
        let marker = dir.join(MARKER);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&marker)
            .and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes()))
            .map_err(|e| format!("{}: {e}", marker.display()))
    }

    /// Whether `dir` is a real folder carrying Momo's mark.
    pub fn is_marked(dir: &Path) -> bool {
        real_dir(dir) && real_file(&dir.join(MARKER))
    }

    /// `rel` (plain names joined by `/`) inside `dir` as a regular file reached through real folders: what may be
    /// made executable, run or reused. A link anywhere on the way, or no file, is refused.
    pub fn verified_file(&self, dir: &Path, rel: &str) -> Result<PathBuf, String> {
        self.check_dirs(dir)?;
        if !real_dir(dir) {
            return Err(format!("{} is not a folder", dir.display()));
        }
        let mut at = dir.to_path_buf();
        let parts = plain_parts(rel)?;
        for (i, part) in parts.iter().enumerate() {
            at.push(part);
            let last = i + 1 == parts.len();
            let ok = if last { real_file(&at) } else { real_dir(&at) };
            if !ok {
                return Err(format!(
                    "{} is not a {} inside the package (a link or missing)",
                    at.display(),
                    if last { "regular file" } else { "folder" }
                ));
            }
        }
        Ok(at)
    }

    /// The executable inside `version`'s folder (the path; not checked).
    pub fn exe(&self, kind: ProviderCliKind, bin: &str, version: &str) -> Option<PathBuf> {
        Some(
            self.version_dir(bin, version)
                .join(exe_rel_path(kind, self.platform)?),
        )
    }

    /// The version `current` names (the pointer read as a regular file only): `Ok(None)` only when there is no
    /// pointer; a pointer that cannot be read or does not name a plain version (a Windows lock, a link, a torn
    /// write) is an error, and nothing is removed on its account.
    pub fn read_current(&self, bin: &str) -> Result<Option<String>, String> {
        self.check_dirs(&self.tool_dir(bin))?;
        let pointer = self.pointer(bin);
        match std::fs::symlink_metadata(&pointer) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", pointer.display())),
            Ok(meta) if is_link(&meta) || !meta.is_file() => {
                return Err(format!("{} is not a regular file", pointer.display()));
            }
            Ok(_) => {}
        }
        let text =
            std::fs::read_to_string(&pointer).map_err(|e| format!("{}: {e}", pointer.display()))?;
        let version = text.trim();
        if is_plain_version(version) {
            Ok(Some(version.to_owned()))
        } else {
            Err(format!("{} names no version", pointer.display()))
        }
    }

    /// The version `current` names, when it can be read.
    pub fn current(&self, bin: &str) -> Option<String> {
        self.read_current(bin).ok().flatten()
    }

    /// A marked version folder's verified executable.
    pub fn installed_exe(
        &self,
        kind: ProviderCliKind,
        bin: &str,
        version: &str,
    ) -> Option<PathBuf> {
        let dir = self.version_dir(bin, version);
        if !Self::is_marked(&dir) {
            return None;
        }
        self.verified_file(&dir, &exe_rel_path(kind, self.platform)?)
            .ok()
    }

    /// The active managed version, when its folder is Momo's and its executable is in place.
    pub fn active(&self, kind: ProviderCliKind, bin: &str) -> Option<(String, PathBuf)> {
        let version = self.current(bin)?;
        let exe = self.installed_exe(kind, bin, &version)?;
        Some((version, exe))
    }

    /// Names `version` active (atomic replace, retried while Windows holds the old file open).
    pub fn set_active(&self, bin: &str, version: &str) -> Result<(), String> {
        self.check_dirs(&self.tool_dir(bin))?;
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

    /// Removes every marked version folder but `keep` and those holding a path in `in_use`. Nothing is removed when
    /// a folder on the way is a link, and an unmarked folder in `versions/` is never removed. Answers the versions
    /// removed. Callers name `keep` from a `current` they read ([`Self::read_current`]); one they could not read
    /// removes nothing.
    pub fn prune(&self, bin: &str, keep: Option<&str>, in_use: &[PathBuf]) -> Vec<String> {
        let mut removed = Vec::new();
        let versions = self.versions_dir(bin);
        if self.check_dirs(&versions).is_ok()
            && real_dir(&versions)
            && let Ok(entries) = std::fs::read_dir(&versions)
        {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if Some(name.as_str()) == keep {
                    continue;
                }
                let dir = entry.path();
                if in_use.iter().any(|path| path.starts_with(&dir)) || !Self::is_marked(&dir) {
                    continue;
                }
                if std::fs::remove_dir_all(&dir).is_ok() {
                    removed.push(name);
                }
            }
        }
        removed
    }

    /// Removes leftover staging folders of `bin` (no install under way): only marked ones reached through real
    /// folders.
    pub fn sweep_staging(&self, bin: &str) {
        let tool = self.tool_dir(bin);
        if self.check_dirs(&tool).is_err() || !real_dir(&tool) {
            return;
        }
        let Ok(entries) = std::fs::read_dir(&tool) else {
            return;
        };
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with(STAGING_PREFIX)
            {
                self.remove_staging(&entry.path());
            }
        }
    }
}

/// A staging folder, removed when dropped whatever the install's outcome: only while every folder from the base
/// down to it is still real and it still carries the staging mark.
pub struct StagingGuard {
    layout: Layout,
    dir: PathBuf,
}

impl StagingGuard {
    pub fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for StagingGuard {
    fn drop(&mut self) {
        self.layout.remove_staging(&self.dir);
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
