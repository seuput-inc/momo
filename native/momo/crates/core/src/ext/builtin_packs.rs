//! Momo's built-in default skill packs (`resources/momo-builtin/builtin-packs.json`): canonical discovery,
//! manifest verification, update eligibility, and atomic installation into `<userData>/builtin-skill-packs/<id>/`.
//!
//! Policy (#63): Momo's own built-in default skill packs are kept up to date automatically (no AI review gate
//! ahead of updating), while user account-folder skills (`~/.agents`, `~/.claude`, `~/.omp/agent/skills`, etc.)
//! are never touched or enrolled in automatic overwrites.
//!
//! An install stages into an exclusively created `.stage-<id>.<unique>` folder and swaps it in through a transient
//! `.old-<id>.<unique>` slot. Every install and discovery first recovers a pack a crash left in its `.old-*` slot and
//! sweeps leftover `.stage-*`/`.old-*` folders, all under one process-wide lock (the app holds a single-instance
//! lock, so no other process installs into the same `<userData>`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::tools::spawn::is_newer;

/// Subfolder inside `<userData>` where runtime-updated built-in skill packs are staged and swapped.
pub const MANAGED_DIR_NAME: &str = "builtin-skill-packs";
/// Canonical manifest inside `<builtinDir>`.
pub const REGISTRY_FILE: &str = "builtin-packs.json";
/// Where `<builtinDir>` lives in the source repository the packs update from.
pub const REPO_BUILTIN_DIR: &str = "resources/momo-builtin";
/// Metadata written beside a managed pack so an app upgrade whose bundled commit moved supersedes it cleanly.
const META_FILE: &str = ".momo-pack-meta.json";
/// `<managed>/.stage-<id>.<unique>`: an install being written. Pack ids never contain `.`.
const STAGE_PREFIX: &str = ".stage-";
/// `<managed>/.old-<id>.<unique>`: the previous pack, only while it is swapped out.
const OLD_PREFIX: &str = ".old-";

static UNIQUE: AtomicU64 = AtomicU64::new(0);
static INSTALL_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub repo: String,
    pub branch: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Registry {
    pub version: u32,
    pub source: Source,
    pub packs: Vec<RegistryEntry>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryEntry {
    pub id: String,
    pub name: String,
    pub config: String,
    pub manifest: String,
    pub repo: String,
    /// Manifest entries kept outside the pack folder in the repository (`"LICENSE"` →
    /// `"LICENSES/MIT-<id>.txt"`); every other entry lives at `resources/momo-builtin/<id>/<entry>`.
    #[serde(default)]
    pub repo_files: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct PackManifest {
    pub commit: String,
    pub version: String,
    pub files: BTreeMap<String, String>,
    /// Entries installed with mode `0o755` on Unix (the vendored scripts the skills run).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub executables: BTreeSet<String>,
}

/// One verified file of a pack, and whether it is installed executable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackFile {
    pub bytes: Vec<u8>,
    pub executable: bool,
}

#[derive(Clone, Debug, Deserialize)]
struct PackConfigFallback {
    commit: String,
    version: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct ManagedMeta {
    bundled_commit: String,
}

/// One discovered built-in default skill pack and its currently active copy (managed if newer than bundled).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ActivePack {
    pub id: String,
    pub name: String,
    pub repo: String,
    pub manifest_rel: String,
    pub source: Source,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub repo_files: BTreeMap<String, String>,
    pub installed: Option<String>,
    pub commit: String,
    pub bundled_version: Option<String>,
    pub bundled_commit: String,
    pub skill_count: usize,
    pub active_dir: String,
    pub managed: bool,
}

impl ActivePack {
    /// The repository path of manifest entry `rel` (see `RegistryEntry::repo_files`).
    pub fn repo_path(&self, rel: &str) -> String {
        repo_path(&self.id, &self.repo_files, rel)
    }

    /// The repository path of this pack's manifest.
    pub fn manifest_repo_path(&self) -> String {
        format!("{REPO_BUILTIN_DIR}/{}", self.manifest_rel)
    }
}

pub fn valid_pack_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

pub fn valid_rel_path(rel: &str) -> bool {
    if rel.is_empty() || rel.starts_with('/') || rel.contains('\\') || rel.contains('\0') {
        return false;
    }
    if rel.contains(':') {
        return false;
    }
    for segment in rel.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return false;
        }
    }
    // Stock omp treats a folder with `plugin.json` as an Agent Plugins root and drops pack skills.
    rel != "plugin.json" && !rel.ends_with("/plugin.json")
}

pub fn valid_sha256(hex: &str) -> bool {
    hex.len() == 64
        && hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

impl PackManifest {
    pub fn validate(&self) -> Result<(), String> {
        if self.commit.trim().is_empty() {
            return Err("manifest is missing commit".to_owned());
        }
        if self.version.trim().is_empty() {
            return Err("manifest is missing version".to_owned());
        }
        if self.files.is_empty() {
            return Err("manifest lists no files".to_owned());
        }
        for (rel, hash) in &self.files {
            if !valid_rel_path(rel) {
                return Err(format!("invalid pack file path: {rel}"));
            }
            if !valid_sha256(hash) {
                return Err(format!("invalid sha256 for {rel}"));
            }
        }
        if let Some(rel) = self
            .executables
            .iter()
            .find(|rel| !self.files.contains_key(*rel))
        {
            return Err(format!("executable {rel} is not a listed file"));
        }
        Ok(())
    }

    /// Number of `skills/<name>/SKILL.md` entries in this pack.
    pub fn skill_count(&self) -> usize {
        self.files
            .keys()
            .filter(|rel| {
                let Some(rest) = rel.strip_prefix("skills/") else {
                    return false;
                };
                let mut parts = rest.split('/');
                matches!((parts.next(), parts.next(), parts.next()), (Some(dir), Some("SKILL.md"), None) if !dir.is_empty())
            })
            .count()
    }
}

/// The repository path of manifest entry `rel` of pack `pack_id`.
pub fn repo_path(pack_id: &str, repo_files: &BTreeMap<String, String>, rel: &str) -> String {
    repo_files
        .get(rel)
        .cloned()
        .unwrap_or_else(|| format!("{REPO_BUILTIN_DIR}/{pack_id}/{rel}"))
}

/// Reads the canonical registry `<builtin_dir>/builtin-packs.json`.
pub fn load_registry(builtin_dir: &Path) -> Result<Registry, String> {
    let path = builtin_dir.join(REGISTRY_FILE);
    let text = fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let registry: Registry = serde_json::from_str(&text)
        .map_err(|error| format!("invalid {}: {error}", path.display()))?;
    if registry.version != 1 {
        return Err(format!(
            "unsupported {} version {}",
            REGISTRY_FILE, registry.version
        ));
    }
    if registry.source.repo.trim().is_empty() || registry.source.branch.trim().is_empty() {
        return Err(format!("{} has empty source", REGISTRY_FILE));
    }
    for pack in &registry.packs {
        if !valid_pack_id(&pack.id) {
            return Err(format!("invalid pack id: {}", pack.id));
        }
        if !valid_rel_path(&pack.config) || !valid_rel_path(&pack.manifest) {
            return Err(format!("invalid paths for pack {}", pack.id));
        }
        if pack
            .repo_files
            .iter()
            .any(|(rel, repo)| !valid_rel_path(rel) || !valid_rel_path(repo))
        {
            return Err(format!("invalid repoFiles for pack {}", pack.id));
        }
    }
    Ok(registry)
}

fn read_manifest(path: &Path) -> Option<PackManifest> {
    let text = fs::read_to_string(path).ok()?;
    let manifest: PackManifest = serde_json::from_str(&text).ok()?;
    manifest.validate().ok()?;
    Some(manifest)
}

fn is_symlink_or_missing_dir(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => meta.file_type().is_symlink() || !meta.is_dir(),
        Err(_) => true,
    }
}

fn install_lock() -> MutexGuard<'static, ()> {
    INSTALL_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// True when `managed` should supersede `bundled`: strictly newer version, or same version with a newer
/// commit recorded over the exact same bundled commit (so a newer Momo release always wins over an older
/// managed copy).
pub fn managed_supersedes_bundled(
    managed: &PackManifest,
    bundled: &PackManifest,
    meta_bundled_commit: Option<&str>,
) -> bool {
    if is_newer(&managed.version, Some(&bundled.version)) {
        return true;
    }
    if is_newer(&bundled.version, Some(&managed.version)) {
        return false;
    }
    managed.version == bundled.version
        && managed.commit != bundled.commit
        && meta_bundled_commit == Some(bundled.commit.as_str())
}

/// Discovers every canonical built-in default skill pack from `<builtin_dir>/builtin-packs.json`, resolving
/// each pack's active copy between the bundled directory and `<user_data>/builtin-skill-packs/<id>/`.
pub fn discover(builtin_dir: &Path, user_data: Option<&Path>) -> Vec<ActivePack> {
    let Ok(registry) = load_registry(builtin_dir) else {
        return Vec::new();
    };
    let managed_root = user_data.map(|dir| dir.join(MANAGED_DIR_NAME));
    let managed_root_ok = managed_root
        .as_ref()
        .is_some_and(|root| !is_symlink_or_missing_dir(root));
    let _lock = managed_root_ok.then(install_lock);

    let mut out = Vec::with_capacity(registry.packs.len());
    for entry in registry.packs {
        let bundled_dir = builtin_dir.join(&entry.id);
        let bundled_manifest = read_manifest(&builtin_dir.join(&entry.manifest));
        let (bundled_version, bundled_commit, bundled_skills) = match &bundled_manifest {
            Some(manifest) => (
                Some(manifest.version.clone()),
                manifest.commit.clone(),
                manifest.skill_count(),
            ),
            None => match fs::read_to_string(builtin_dir.join(&entry.config))
                .ok()
                .and_then(|text| serde_json::from_str::<PackConfigFallback>(&text).ok())
            {
                Some(config) => (Some(config.version), config.commit, 0),
                None => continue,
            },
        };

        let mut installed = bundled_version.clone();
        let mut commit = bundled_commit.clone();
        let mut skill_count = bundled_skills;
        let mut active_dir = bundled_dir.clone();
        let mut managed = false;

        if managed_root_ok && let Some(root) = &managed_root {
            recover_and_sweep(root, &entry.id);
        }
        if managed_root_ok
            && let Some(root) = &managed_root
            && let Some(bundled) = &bundled_manifest
        {
            let candidate_dir = root.join(&entry.id);
            if !is_symlink_or_missing_dir(&candidate_dir) {
                let manifest_name = format!("{}-manifest.json", entry.id);
                if let Some(candidate) = read_manifest(&candidate_dir.join(manifest_name)) {
                    let meta = fs::read_to_string(candidate_dir.join(META_FILE))
                        .ok()
                        .and_then(|text| serde_json::from_str::<ManagedMeta>(&text).ok());
                    if managed_supersedes_bundled(
                        &candidate,
                        bundled,
                        meta.as_ref().map(|m| m.bundled_commit.as_str()),
                    ) {
                        installed = Some(candidate.version.clone());
                        commit = candidate.commit.clone();
                        skill_count = candidate.skill_count();
                        active_dir = candidate_dir;
                        managed = true;
                    }
                }
            }
        }

        out.push(ActivePack {
            id: entry.id,
            name: entry.name,
            repo: entry.repo,
            manifest_rel: entry.manifest,
            source: registry.source.clone(),
            repo_files: entry.repo_files,
            installed,
            commit,
            bundled_version,
            bundled_commit,
            skill_count,
            active_dir: active_dir.to_string_lossy().into_owned(),
            managed,
        });
    }
    out
}

/// Whether `remote` is an eligible automatic update over `active` (never downgrades).
pub fn needs_update(active: &ActivePack, remote: &PackManifest) -> bool {
    if is_newer(&remote.version, active.installed.as_deref()) {
        return true;
    }
    if let Some(installed) = active.installed.as_deref()
        && is_newer(installed, Some(&remote.version))
    {
        return false;
    }
    active.installed.as_deref() == Some(remote.version.as_str()) && remote.commit != active.commit
}

/// Raw GitHub URL for repository path `repo_path` (see `repo_path`).
pub fn raw_url(source: &Source, repo_path: &str) -> String {
    format!(
        "https://raw.githubusercontent.com/{}/{}/{}",
        source.repo, source.branch, repo_path
    )
}

#[cfg(unix)]
fn mode_is_executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn mode_is_executable(_meta: &fs::Metadata) -> bool {
    false
}

/// `<root>/<rel>` when it is a regular file reached through real directories only: no component from `root` down is
/// a symlink (or junction), and its canonical path stays inside `root`'s.
fn contained_regular_file(root: &Path, rel: &str) -> Option<(PathBuf, fs::Metadata)> {
    if !valid_rel_path(rel) || is_symlink_or_missing_dir(root) {
        return None;
    }
    let segments: Vec<&str> = rel.split('/').collect();
    let mut path = root.to_path_buf();
    let mut leaf = None;
    for (index, segment) in segments.iter().enumerate() {
        path.push(segment);
        let meta = fs::symlink_metadata(&path).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
        if index + 1 == segments.len() {
            if !meta.is_file() {
                return None;
            }
            leaf = Some(meta);
        } else if !meta.is_dir() {
            return None;
        }
    }
    let canonical_root = fs::canonicalize(root).ok()?;
    if !fs::canonicalize(&path).ok()?.starts_with(&canonical_root) {
        return None;
    }
    Some((path, leaf?))
}

/// Reuses an existing file from the pack at `pack_root` when its SHA-256 already matches `expected_sha`, keeping
/// its executable bit.
pub fn reuse_verified_file(
    pack_root: &Path,
    rel_path: &str,
    expected_sha: &str,
) -> Option<PackFile> {
    if !valid_sha256(expected_sha) {
        return None;
    }
    let (path, meta) = contained_regular_file(pack_root, rel_path)?;
    let bytes = fs::read(&path).ok()?;
    (sha256_hex(&bytes) == expected_sha).then(|| PackFile {
        bytes,
        executable: mode_is_executable(&meta),
    })
}

/// The entries installed executable: the manifest's, plus any reused from an executable file.
pub fn staged_executables(
    manifest: &PackManifest,
    files: &BTreeMap<String, PackFile>,
) -> BTreeSet<String> {
    files
        .iter()
        .filter(|(rel, file)| file.executable || manifest.executables.contains(*rel))
        .map(|(rel, _)| rel.clone())
        .collect()
}

#[cfg(unix)]
fn make_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// `<pid>-<nanos>-<counter>`: unique per install attempt across processes and restarts.
fn unique_suffix() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    )
}

const UNIQUE_ATTEMPTS: usize = 16;

/// Creates a new, empty `<root>/<prefix><suffix>` with `fs::create_dir`, which fails rather than reuse a folder
/// that already exists (a dirty one an interrupted install left behind).
fn create_exclusive_dir(
    root: &Path,
    prefix: &str,
    mut suffix: impl FnMut() -> String,
) -> Result<PathBuf, String> {
    for _ in 0..UNIQUE_ATTEMPTS {
        let path = root.join(format!("{prefix}{}", suffix()));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("cannot create {}: {error}", path.display())),
        }
    }
    Err(format!(
        "cannot create a unique {prefix}* folder in {}",
        root.display()
    ))
}

/// A `<root>/<prefix><suffix>` path nothing occupies, for a rename target.
fn free_path(
    root: &Path,
    prefix: &str,
    mut suffix: impl FnMut() -> String,
) -> Result<PathBuf, String> {
    for _ in 0..UNIQUE_ATTEMPTS {
        let path = root.join(format!("{prefix}{}", suffix()));
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(path),
            Err(error) => return Err(format!("cannot inspect {}: {error}", path.display())),
            Ok(_) => continue,
        }
    }
    Err(format!(
        "cannot find a free {prefix}* name in {}",
        root.display()
    ))
}

/// Whether folder `name` is a `<prefix><pack_id>.<unique>` leftover of this pack.
fn leftover_of(name: &str, prefix: &str, pack_id: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|rest| rest.strip_prefix(pack_id))
        .is_some_and(|rest| rest.starts_with('.'))
}

fn remove_path(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path).or_else(|_| fs::remove_dir(path)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn remove_leftover(path: &Path) {
    if let Err(error) = remove_path(path) {
        eprintln!(
            "built-in skill packs: cannot remove {} (retried on the next refresh): {error}",
            path.display()
        );
    }
}

/// The pack's manifest when `dir` is a complete pack: a real folder whose manifest is valid and every listed file
/// is a contained regular file with the listed SHA-256.
fn verified_pack(dir: &Path, pack_id: &str) -> Option<PackManifest> {
    if is_symlink_or_missing_dir(dir) {
        return None;
    }
    let (manifest_path, _) = contained_regular_file(dir, &format!("{pack_id}-manifest.json"))?;
    let manifest = read_manifest(&manifest_path)?;
    manifest
        .files
        .iter()
        .all(|(rel, sha)| reuse_verified_file(dir, rel, sha).is_some())
        .then_some(manifest)
}

/// Restores the last good managed pack a crash left in its `.old-*` slot when `<root>/<pack_id>` is missing or
/// incomplete, then removes this pack's other `.stage-*` and `.old-*` leftovers. The caller holds the install lock,
/// so no install of this process owns any of them.
fn recover_and_sweep(root: &Path, pack_id: &str) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut olds = Vec::new();
    let mut stages = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if leftover_of(name, OLD_PREFIX, pack_id) {
            olds.push(entry.path());
        } else if leftover_of(name, STAGE_PREFIX, pack_id) {
            stages.push(entry.path());
        }
    }
    for stage in &stages {
        remove_leftover(stage);
    }
    if olds.is_empty() {
        return;
    }
    let active = root.join(pack_id);
    if verified_pack(&active, pack_id).is_none() {
        let newest = olds
            .iter()
            .filter_map(|old| verified_pack(old, pack_id).map(|manifest| (old, manifest)))
            .reduce(|best, next| {
                if is_newer(&next.1.version, Some(&best.1.version)) {
                    next
                } else {
                    best
                }
            })
            .map(|(old, _)| old.clone());
        if let Some(old) = newest {
            let cleared = match fs::symlink_metadata(&active) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                // An incomplete active folder gives way to the verified previous pack.
                Ok(_) => remove_path(&active),
                Err(error) => Err(error),
            };
            if let Err(error) = cleared.and_then(|()| fs::rename(&old, &active)) {
                // Keep every `.old-*` so the next refresh tries again.
                eprintln!(
                    "built-in skill packs: cannot restore {} to {}: {error}",
                    old.display(),
                    active.display()
                );
                return;
            }
            olds.retain(|path| *path != old);
        }
    }
    for old in &olds {
        remove_leftover(old);
    }
}

/// Swaps `stage` in as `<root>/<pack_id>` through a fresh `.old-<id>.<unique>` slot. A failed promote rolls the
/// previous pack back; a failed rollback is reported with both errors and leaves the previous pack in its `.old-*`
/// slot, where the next refresh restores it. `rename` is `fs::rename` outside tests.
fn commit_staged_pack(
    root: &Path,
    pack_id: &str,
    stage: &Path,
    rename: &dyn Fn(&Path, &Path) -> io::Result<()>,
) -> Result<PathBuf, String> {
    let final_dir = root.join(pack_id);
    let had_existing = match fs::symlink_metadata(&final_dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!("{} is a symlink", final_dir.display()));
        }
        Ok(_) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(format!("cannot inspect {}: {error}", final_dir.display())),
    };
    if !had_existing {
        rename(stage, &final_dir)
            .map_err(|error| format!("cannot move staged pack into place: {error}"))?;
        return Ok(final_dir);
    }
    let old = free_path(root, &format!("{OLD_PREFIX}{pack_id}."), unique_suffix)?;
    rename(&final_dir, &old)
        .map_err(|error| format!("cannot move previous pack aside: {error}"))?;
    if let Err(promote) = rename(stage, &final_dir) {
        return Err(match rename(&old, &final_dir) {
            Ok(()) => {
                format!("cannot move staged pack into place: {promote} (previous pack restored)")
            }
            Err(rollback) => format!(
                "cannot move staged pack into place: {promote}; restoring the previous pack from {} also failed: {rollback} (retried on the next refresh)",
                old.display()
            ),
        });
    }
    remove_leftover(&old);
    Ok(final_dir)
}

/// Verifies every file against `manifest.files`, stages into a new `<user_data>/builtin-skill-packs/.stage-<id>.*`
/// and atomically swaps it into `<user_data>/builtin-skill-packs/<id>`.
pub fn stage_and_install(
    user_data: &Path,
    pack_id: &str,
    bundled_commit: &str,
    manifest: &PackManifest,
    files: &BTreeMap<String, PackFile>,
) -> Result<PathBuf, String> {
    install_with(
        user_data,
        pack_id,
        bundled_commit,
        manifest,
        files,
        &|from, to| fs::rename(from, to),
    )
}

fn install_with(
    user_data: &Path,
    pack_id: &str,
    bundled_commit: &str,
    manifest: &PackManifest,
    files: &BTreeMap<String, PackFile>,
    rename: &dyn Fn(&Path, &Path) -> io::Result<()>,
) -> Result<PathBuf, String> {
    if !valid_pack_id(pack_id) {
        return Err(format!("invalid pack id: {pack_id}"));
    }
    manifest.validate()?;
    if files.len() != manifest.files.len() {
        return Err(format!(
            "downloaded {} files, manifest expects {}",
            files.len(),
            manifest.files.len()
        ));
    }
    for (rel, expected) in &manifest.files {
        let Some(file) = files.get(rel) else {
            return Err(format!("missing downloaded file: {rel}"));
        };
        let actual = sha256_hex(&file.bytes);
        if actual != *expected {
            return Err(format!(
                "SHA-256 mismatch for {rel}: expected {expected}, got {actual}"
            ));
        }
    }
    let executables = staged_executables(manifest, files);

    let root = user_data.join(MANAGED_DIR_NAME);
    match fs::symlink_metadata(&root) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            return Err(format!("{} is not a real directory", root.display()));
        }
        Ok(_) => {}
        Err(_) => fs::create_dir_all(&root)
            .map_err(|error| format!("cannot create {}: {error}", root.display()))?,
    }

    let _lock = install_lock();
    recover_and_sweep(&root, pack_id);
    let stage = create_exclusive_dir(&root, &format!("{STAGE_PREFIX}{pack_id}."), unique_suffix)?;

    let write_staged = || -> Result<(), String> {
        for (rel, file) in files {
            let dest = stage.join(rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)
                    .map_err(|error| format!("cannot create dir for {rel}: {error}"))?;
            }
            fs::write(&dest, &file.bytes)
                .map_err(|error| format!("cannot write {rel}: {error}"))?;
            if executables.contains(rel) {
                make_executable(&dest)
                    .map_err(|error| format!("cannot mark {rel} executable: {error}"))?;
            }
        }
        let manifest_bytes = serde_json::to_vec_pretty(manifest)
            .map_err(|error| format!("cannot serialize manifest: {error}"))?;
        fs::write(
            stage.join(format!("{pack_id}-manifest.json")),
            manifest_bytes,
        )
        .map_err(|error| format!("cannot write manifest: {error}"))?;
        let meta_bytes = serde_json::to_vec_pretty(&ManagedMeta {
            bundled_commit: bundled_commit.to_owned(),
        })
        .map_err(|error| format!("cannot serialize metadata: {error}"))?;
        fs::write(stage.join(META_FILE), meta_bytes)
            .map_err(|error| format!("cannot write metadata: {error}"))?;
        Ok(())
    };

    let installed =
        write_staged().and_then(|()| commit_staged_pack(&root, pack_id, &stage, rename));
    if installed.is_err() {
        remove_leftover(&stage);
    }
    installed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../..")
    }

    fn repo_builtin_dir() -> PathBuf {
        repo_root().join(REPO_BUILTIN_DIR)
    }

    fn fetched(bytes: &[u8]) -> PackFile {
        PackFile {
            bytes: bytes.to_vec(),
            executable: false,
        }
    }

    /// `git ls-files -s` of the paths the packs update from: repository path → git mode.
    fn tracked_modes(root: &Path) -> BTreeMap<String, String> {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["ls-files", "-s", "-z", "--", REPO_BUILTIN_DIR, "LICENSES"])
            .output()
            .expect("git ls-files runs");
        assert!(out.status.success(), "git ls-files failed");
        String::from_utf8(out.stdout)
            .unwrap()
            .split('\0')
            .filter(|line| !line.is_empty())
            .map(|line| {
                let (meta, path) = line.split_once('\t').unwrap();
                (path.to_owned(), meta.split(' ').next().unwrap().to_owned())
            })
            .collect()
    }

    /// A one-pack registry (`demo`, bundled 1.0.0) under `<tmp>/builtin`.
    fn demo_builtin(tmp: &Path) -> PathBuf {
        let builtin = tmp.join("builtin");
        fs::create_dir_all(builtin.join("demo/skills/one")).unwrap();
        fs::write(
            builtin.join("builtin-packs.json"),
            serde_json::json!({
                "version": 1,
                "source": { "repo": "seuput-inc/momo", "branch": "dev" },
                "packs": [{
                    "id": "demo",
                    "name": "Demo",
                    "config": "demo/demo-config.json",
                    "manifest": "demo/demo-manifest.json",
                    "repo": "acme/demo"
                }]
            })
            .to_string(),
        )
        .unwrap();
        let bytes = b"# one v1\n";
        fs::write(builtin.join("demo/skills/one/SKILL.md"), bytes).unwrap();
        let manifest = PackManifest {
            commit: "1111111".into(),
            version: "1.0.0".into(),
            files: BTreeMap::from([("skills/one/SKILL.md".into(), sha256_hex(bytes))]),
            ..PackManifest::default()
        };
        fs::write(
            builtin.join("demo/demo-manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        builtin
    }

    /// Installs managed `demo` `version` (one skill file) and returns its manifest.
    fn install_demo(user_data: &Path, version: &str) -> PackManifest {
        let bytes = format!("# one {version}\n").into_bytes();
        let manifest = PackManifest {
            commit: format!("commit-{version}"),
            version: version.into(),
            files: BTreeMap::from([("skills/one/SKILL.md".into(), sha256_hex(&bytes))]),
            ..PackManifest::default()
        };
        stage_and_install(
            user_data,
            "demo",
            "1111111",
            &manifest,
            &BTreeMap::from([("skills/one/SKILL.md".into(), fetched(&bytes))]),
        )
        .unwrap();
        manifest
    }

    fn leftovers(root: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(root)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn discovers_every_canonical_builtin_skill_pack_from_repo() {
        let dir = repo_builtin_dir();
        let packs = discover(&dir, None);
        let ids: Vec<&str> = packs.iter().map(|pack| pack.id.as_str()).collect();
        assert_eq!(ids, vec!["pstack", "ecc", "ponytail", "interfaces", "matt"]);
        for pack in &packs {
            assert!(
                pack.installed.as_deref().is_some_and(|v| !v.is_empty()),
                "{}",
                pack.id
            );
            assert!(!pack.commit.is_empty(), "{}", pack.id);
            assert!(pack.skill_count > 0, "{} has 0 skills", pack.id);
            assert!(!pack.managed);
        }
    }

    /// Every entry of every real pack manifest resolves to a file the repository tracks (what raw GitHub serves) whose
    /// SHA-256 is the manifest's, and every entry kept in the pack folder verifies in the bundled copy too.
    #[test]
    fn every_real_manifest_entry_resolves_locally_and_in_the_repository() {
        let root = repo_root();
        let builtin = repo_builtin_dir();
        let registry = load_registry(&builtin).unwrap();
        let tracked = tracked_modes(&root);
        let packs = discover(&builtin, None);
        assert_eq!(packs.len(), 5);
        for (entry, active) in registry.packs.iter().zip(&packs) {
            assert_eq!(entry.id, active.id);
            let manifest = read_manifest(&builtin.join(&entry.manifest))
                .unwrap_or_else(|| panic!("{} manifest is invalid", entry.id));
            assert!(
                tracked.contains_key(&active.manifest_repo_path()),
                "{}",
                entry.id
            );
            for (rel, sha) in &manifest.files {
                let repo = active.repo_path(rel);
                assert_eq!(
                    raw_url(&active.source, &repo),
                    format!("https://raw.githubusercontent.com/seuput-inc/momo/dev/{repo}")
                );
                assert!(
                    tracked.contains_key(&repo),
                    "{}: {rel} resolves to {repo}, which the repository does not track",
                    entry.id
                );
                assert!(
                    reuse_verified_file(&root, &repo, sha).is_some(),
                    "{}: {repo} does not match the manifest's SHA-256",
                    entry.id
                );
                if !entry.repo_files.contains_key(rel) {
                    assert!(
                        reuse_verified_file(&builtin.join(&entry.id), rel, sha).is_some(),
                        "{}: bundled {rel} does not verify",
                        entry.id
                    );
                }
            }
            for rel in entry.repo_files.keys() {
                assert!(
                    manifest.files.contains_key(rel),
                    "{}: repoFiles maps {rel}, which the manifest does not list",
                    entry.id
                );
            }
            // The executables are exactly the entries git tracks as mode 100755.
            let git_executables: BTreeSet<String> = manifest
                .files
                .keys()
                .filter(|rel| {
                    tracked.get(&active.repo_path(rel)).map(String::as_str) == Some("100755")
                })
                .cloned()
                .collect();
            assert_eq!(manifest.executables, git_executables, "{}", entry.id);
        }
        let pstack = read_manifest(&builtin.join("pstack/pstack-manifest.json")).unwrap();
        for script in [
            "skills/show-me-your-work/scripts/log.sh",
            "skills/poteto-mode/scripts/worktree-audit.sh",
        ] {
            assert!(pstack.executables.contains(script), "{script}");
        }
    }

    #[test]
    fn rejects_path_traversal_plugin_json_and_bad_hashes() {
        assert!(!valid_rel_path("../secret.md"));
        assert!(!valid_rel_path("/abs/path.md"));
        assert!(!valid_rel_path("skills\\win.md"));
        assert!(!valid_rel_path("plugin.json"));
        assert!(!valid_rel_path("nested/plugin.json"));
        assert!(valid_rel_path("skills/demo/SKILL.md"));
        assert!(!valid_sha256("not-hex"));
        assert!(!valid_sha256(&"A".repeat(64)));
        assert!(valid_sha256(&"a".repeat(64)));
        let unlisted = PackManifest {
            commit: "1".into(),
            version: "1.0.0".into(),
            files: BTreeMap::from([("a.sh".into(), "a".repeat(64))]),
            executables: BTreeSet::from(["b.sh".to_owned()]),
        };
        assert!(unlisted.validate().is_err());
    }

    #[test]
    fn stage_and_install_verifies_sha256_and_prefers_newer_managed_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let builtin = demo_builtin(tmp.path());
        let user_data = tmp.path().join("user-data");

        let before = discover(&builtin, Some(&user_data));
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].installed.as_deref(), Some("1.0.0"));
        assert!(!before[0].managed);

        // Wrong hash is rejected without creating a managed install.
        let v2_bytes = b"# one v2\n".to_vec();
        let v2_sha = sha256_hex(&v2_bytes);
        let v2_manifest = PackManifest {
            commit: "2222222".into(),
            version: "1.1.0".into(),
            files: BTreeMap::from([("skills/one/SKILL.md".into(), v2_sha.clone())]),
            ..PackManifest::default()
        };
        let bad = stage_and_install(
            &user_data,
            "demo",
            "1111111",
            &v2_manifest,
            &BTreeMap::from([("skills/one/SKILL.md".into(), fetched(b"tampered"))]),
        );
        assert!(bad.is_err());
        assert!(!user_data.join(MANAGED_DIR_NAME).join("demo").exists());

        // Valid hash installs atomically and supersedes the bundled 1.0.0 copy.
        let installed_dir = stage_and_install(
            &user_data,
            "demo",
            "1111111",
            &v2_manifest,
            &BTreeMap::from([("skills/one/SKILL.md".into(), fetched(&v2_bytes))]),
        )
        .unwrap();
        assert!(installed_dir.join("skills/one/SKILL.md").exists());
        assert!(leftovers(&user_data.join(MANAGED_DIR_NAME)).is_empty());

        let after = discover(&builtin, Some(&user_data));
        assert_eq!(after[0].installed.as_deref(), Some("1.1.0"));
        assert_eq!(after[0].commit, "2222222");
        assert!(after[0].managed);

        // A newer bundled release (2.0.0) immediately supersedes the older managed 1.1.0 copy.
        let v3_manifest = PackManifest {
            commit: "3333333".into(),
            version: "2.0.0".into(),
            files: BTreeMap::from([("skills/one/SKILL.md".into(), v2_sha)]),
            ..PackManifest::default()
        };
        fs::write(
            builtin.join("demo/demo-manifest.json"),
            serde_json::to_vec(&v3_manifest).unwrap(),
        )
        .unwrap();
        let upgraded_app = discover(&builtin, Some(&user_data));
        assert_eq!(upgraded_app[0].installed.as_deref(), Some("2.0.0"));
        assert!(!upgraded_app[0].managed);
    }

    #[test]
    fn executables_come_from_the_manifest_and_from_reused_executable_files() {
        let manifest = PackManifest {
            commit: "1".into(),
            version: "1.0.0".into(),
            files: BTreeMap::from([
                ("declared.sh".into(), "a".repeat(64)),
                ("reused.sh".into(), "b".repeat(64)),
                ("README.md".into(), "c".repeat(64)),
            ]),
            executables: BTreeSet::from(["declared.sh".to_owned()]),
        };
        let files = BTreeMap::from([
            ("declared.sh".to_owned(), fetched(b"fetched")),
            (
                "reused.sh".to_owned(),
                PackFile {
                    bytes: b"reused".to_vec(),
                    executable: true,
                },
            ),
            ("README.md".to_owned(), fetched(b"readme")),
        ]);
        assert_eq!(
            staged_executables(&manifest, &files),
            BTreeSet::from(["declared.sh".to_owned(), "reused.sh".to_owned()])
        );
    }

    #[cfg(unix)]
    #[test]
    fn installs_declared_fetched_and_reused_executables_with_mode_755() {
        use std::os::unix::fs::PermissionsExt as _;

        let tmp = tempfile::tempdir().unwrap();
        let user_data = tmp.path().join("user-data");
        let source = tmp.path().join("bundled");
        fs::create_dir_all(source.join("scripts")).unwrap();
        let reused_bytes = b"#!/bin/sh\necho reused\n";
        fs::write(source.join("scripts/reused.sh"), reused_bytes).unwrap();
        fs::set_permissions(
            source.join("scripts/reused.sh"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let fetched_bytes = b"#!/bin/sh\necho fetched\n";
        let readme = b"# readme\n";
        let manifest = PackManifest {
            commit: "2222222".into(),
            version: "1.1.0".into(),
            files: BTreeMap::from([
                ("scripts/reused.sh".into(), sha256_hex(reused_bytes)),
                ("scripts/fetched.sh".into(), sha256_hex(fetched_bytes)),
                ("README.md".into(), sha256_hex(readme)),
            ]),
            executables: BTreeSet::from(["scripts/fetched.sh".to_owned()]),
        };
        let reused = reuse_verified_file(
            &source,
            "scripts/reused.sh",
            &manifest.files["scripts/reused.sh"],
        )
        .unwrap();
        assert!(reused.executable);
        let dir = stage_and_install(
            &user_data,
            "demo",
            "1111111",
            &manifest,
            &BTreeMap::from([
                ("scripts/reused.sh".to_owned(), reused),
                ("scripts/fetched.sh".to_owned(), fetched(fetched_bytes)),
                ("README.md".to_owned(), fetched(readme)),
            ]),
        )
        .unwrap();
        let mode = |rel: &str| fs::metadata(dir.join(rel)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode("scripts/fetched.sh"), 0o755);
        assert_eq!(mode("scripts/reused.sh"), 0o755);
        assert_eq!(mode("README.md") & 0o111, 0);
    }

    #[cfg(unix)]
    #[test]
    fn reuse_refuses_a_file_reached_through_a_symlinked_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("SKILL.md"), b"x").unwrap();
        let pack = tmp.path().join("pack");
        fs::create_dir_all(pack.join("skills")).unwrap();
        std::os::unix::fs::symlink(&outside, pack.join("skills/one")).unwrap();
        assert!(reuse_verified_file(&pack, "skills/one/SKILL.md", &sha256_hex(b"x")).is_none());
    }

    #[test]
    fn reuse_refuses_paths_outside_the_pack() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("secret.md"), b"x").unwrap();
        let pack = tmp.path().join("pack");
        fs::create_dir_all(&pack).unwrap();
        assert!(reuse_verified_file(&pack, "../secret.md", &sha256_hex(b"x")).is_none());
        assert!(reuse_verified_file(&pack, "missing.md", &sha256_hex(b"x")).is_none());
    }

    #[test]
    fn never_reuses_a_dirty_stage_folder_or_promotes_its_files() {
        let tmp = tempfile::tempdir().unwrap();

        // The stage is created exclusively: an existing (dirty) name is skipped, never reused.
        let root = tmp.path().join("managed");
        fs::create_dir_all(root.join(".stage-demo.a/skills/stale")).unwrap();
        fs::write(root.join(".stage-demo.a/skills/stale/SKILL.md"), b"stale").unwrap();
        let mut suffixes = ["a", "b"].into_iter();
        let stage = create_exclusive_dir(&root, ".stage-demo.", || {
            suffixes.next().unwrap().to_owned()
        })
        .unwrap();
        assert_eq!(stage, root.join(".stage-demo.b"));
        assert_eq!(fs::read_dir(&stage).unwrap().count(), 0);

        // A real install promotes only the manifest's files and sweeps the dirty leftovers.
        let user_data = tmp.path().join("user-data");
        let managed = user_data.join(MANAGED_DIR_NAME);
        let dirty = managed.join(format!(".stage-demo.{}-0-0", std::process::id()));
        fs::create_dir_all(dirty.join("skills/stale")).unwrap();
        fs::write(dirty.join("skills/stale/SKILL.md"), b"stale").unwrap();
        let dir = managed.join("demo");
        install_demo(&user_data, "1.1.0");
        assert!(dir.join("skills/one/SKILL.md").is_file());
        assert!(!dir.join("skills/stale").exists());
        assert!(leftovers(&managed).is_empty(), "{:?}", leftovers(&managed));
    }

    #[test]
    fn recovers_the_previous_pack_a_crash_left_in_its_old_slot() {
        let tmp = tempfile::tempdir().unwrap();
        let builtin = demo_builtin(tmp.path());
        let user_data = tmp.path().join("user-data");
        let managed = user_data.join(MANAGED_DIR_NAME);
        install_demo(&user_data, "1.1.0");

        // Crash between `active -> .old-*` and `stage -> active`: the new stage is left too.
        let old = managed.join(".old-demo.crash");
        fs::rename(managed.join("demo"), &old).unwrap();
        fs::create_dir_all(managed.join(".stage-demo.crash/skills/one")).unwrap();
        fs::write(
            managed.join(".stage-demo.crash/skills/one/SKILL.md"),
            b"half",
        )
        .unwrap();

        let packs = discover(&builtin, Some(&user_data));
        assert!(packs[0].managed, "served the bundled fallback");
        assert_eq!(packs[0].installed.as_deref(), Some("1.1.0"));
        assert_eq!(PathBuf::from(&packs[0].active_dir), managed.join("demo"));
        assert!(verified_pack(&managed.join("demo"), "demo").is_some());
        assert!(leftovers(&managed).is_empty(), "{:?}", leftovers(&managed));
    }

    #[test]
    fn sweeps_stale_stage_and_old_folders_when_the_active_pack_is_valid() {
        let tmp = tempfile::tempdir().unwrap();
        let builtin = demo_builtin(tmp.path());
        let user_data = tmp.path().join("user-data");
        let managed = user_data.join(MANAGED_DIR_NAME);
        install_demo(&user_data, "1.1.0");
        // An incomplete older copy and junk of this pack, and another pack's leftover.
        fs::create_dir_all(managed.join(".old-demo.1")).unwrap();
        for entry in fs::read_dir(managed.join("demo")).unwrap().flatten() {
            if entry.path().is_file() {
                fs::copy(
                    entry.path(),
                    managed.join(".old-demo.1").join(entry.file_name()),
                )
                .unwrap();
            }
        }
        fs::create_dir_all(managed.join(".old-demo.2/junk")).unwrap();
        fs::create_dir_all(managed.join(".stage-demo.3/junk")).unwrap();
        fs::create_dir_all(managed.join(".old-demo-x.1")).unwrap();

        let packs = discover(&builtin, Some(&user_data));
        assert!(packs[0].managed);
        assert_eq!(packs[0].installed.as_deref(), Some("1.1.0"));
        assert_eq!(leftovers(&managed), vec![".old-demo-x.1".to_owned()]);
    }

    #[test]
    fn a_failed_promote_rolls_back_and_a_failed_rollback_is_reported_and_recovered() {
        let tmp = tempfile::tempdir().unwrap();
        let builtin = demo_builtin(tmp.path());
        let user_data = tmp.path().join("user-data");
        let managed = user_data.join(MANAGED_DIR_NAME);
        install_demo(&user_data, "1.1.0");
        let new_stage = || {
            let stage = create_exclusive_dir(&managed, ".stage-demo.", unique_suffix).unwrap();
            fs::write(stage.join("new.md"), b"new").unwrap();
            stage
        };

        // Promote fails: the previous pack is renamed back.
        let stage = new_stage();
        let fail_promote = |from: &Path, to: &Path| {
            if from == stage {
                Err(io::Error::other("locked"))
            } else {
                fs::rename(from, to)
            }
        };
        let error = commit_staged_pack(&managed, "demo", &stage, &fail_promote).unwrap_err();
        assert!(
            error.contains("locked") && error.contains("previous pack restored"),
            "{error}"
        );
        assert_eq!(
            verified_pack(&managed.join("demo"), "demo")
                .unwrap()
                .version,
            "1.1.0"
        );
        assert!(!managed.join("demo/new.md").exists());
        remove_path(&stage).unwrap();
        assert!(leftovers(&managed).is_empty(), "{:?}", leftovers(&managed));

        // Promote and rollback both fail: both errors are reported, and the next refresh restores the pack.
        let stage = new_stage();
        let fail_both = |from: &Path, to: &Path| {
            let old = from
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".old-demo."));
            if from == stage || old {
                Err(io::Error::other("locked"))
            } else {
                fs::rename(from, to)
            }
        };
        let error = commit_staged_pack(&managed, "demo", &stage, &fail_both).unwrap_err();
        assert!(error.contains("also failed"), "{error}");
        assert!(!managed.join("demo").exists());
        let packs = discover(&builtin, Some(&user_data));
        assert!(packs[0].managed);
        assert_eq!(packs[0].installed.as_deref(), Some("1.1.0"));
        assert!(leftovers(&managed).is_empty(), "{:?}", leftovers(&managed));
    }

    #[test]
    fn install_rolls_back_through_the_real_install_path() {
        let tmp = tempfile::tempdir().unwrap();
        let user_data = tmp.path().join("user-data");
        let managed = user_data.join(MANAGED_DIR_NAME);
        install_demo(&user_data, "1.1.0");
        let bytes = b"# one 1.2.0\n";
        let manifest = PackManifest {
            commit: "c".into(),
            version: "1.2.0".into(),
            files: BTreeMap::from([("skills/one/SKILL.md".into(), sha256_hex(bytes))]),
            ..PackManifest::default()
        };
        let fail_promote = |from: &Path, to: &Path| {
            let stage = from
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".stage-demo."));
            if stage {
                Err(io::Error::other("locked"))
            } else {
                fs::rename(from, to)
            }
        };
        let error = install_with(
            &user_data,
            "demo",
            "1111111",
            &manifest,
            &BTreeMap::from([("skills/one/SKILL.md".into(), fetched(bytes))]),
            &fail_promote,
        )
        .unwrap_err();
        assert!(error.contains("locked"), "{error}");
        assert_eq!(
            verified_pack(&managed.join("demo"), "demo")
                .unwrap()
                .version,
            "1.1.0"
        );
        assert!(leftovers(&managed).is_empty(), "{:?}", leftovers(&managed));
    }
}
