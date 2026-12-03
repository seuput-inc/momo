//! Momo's built-in default skill packs (`resources/omp-builtin/builtin-packs.json`): canonical discovery,
//! manifest verification, update eligibility, and atomic installation into `<userData>/builtin-skill-packs/<id>/`.
//!
//! Policy (#63): Momo's own built-in default skill packs are kept up to date automatically (no AI review gate
//! ahead of updating), while user account-folder skills (`~/.agents`, `~/.claude`, `~/.omp/agent/skills`, etc.)
//! are never touched or enrolled in automatic overwrites.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::tools::spawn::is_newer;

/// Subfolder inside `<userData>` where runtime-updated built-in skill packs are staged and swapped.
pub const MANAGED_DIR_NAME: &str = "builtin-skill-packs";
/// Canonical manifest inside `<builtinDir>`.
pub const REGISTRY_FILE: &str = "builtin-packs.json";
/// Metadata written beside a managed pack so an app upgrade whose bundled commit moved supersedes it cleanly.
const META_FILE: &str = ".momo-pack-meta.json";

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
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct PackManifest {
    pub commit: String,
    pub version: String,
    pub files: BTreeMap<String, String>,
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
    pub installed: Option<String>,
    pub commit: String,
    pub bundled_version: Option<String>,
    pub bundled_commit: String,
    pub skill_count: usize,
    pub active_dir: String,
    pub managed: bool,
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

/// Raw GitHub URL for a file inside `resources/omp-builtin/<id>/`.
pub fn raw_url(source: &Source, pack_id: &str, rel_path: &str) -> String {
    format!(
        "https://raw.githubusercontent.com/{}/{}/resources/omp-builtin/{}/{}",
        source.repo, source.branch, pack_id, rel_path
    )
}

/// Reuses an existing file from `active_dir` when its SHA-256 already matches `expected_sha`.
pub fn reuse_verified_file(
    active_dir: &Path,
    rel_path: &str,
    expected_sha: &str,
) -> Option<Vec<u8>> {
    if !valid_rel_path(rel_path) || !valid_sha256(expected_sha) {
        return None;
    }
    let path = active_dir.join(rel_path);
    let meta = fs::symlink_metadata(&path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let bytes = fs::read(&path).ok()?;
    (sha256_hex(&bytes) == expected_sha).then_some(bytes)
}

/// Verifies every file against `manifest.files`, stages into `<user_data>/builtin-skill-packs/.stage-<id>-<nonce>`,
/// and atomically swaps into `<user_data>/builtin-skill-packs/<id>`.
pub fn stage_and_install(
    user_data: &Path,
    pack_id: &str,
    bundled_commit: &str,
    manifest: &PackManifest,
    files: &BTreeMap<String, Vec<u8>>,
    nonce: u64,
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
        let Some(bytes) = files.get(rel) else {
            return Err(format!("missing downloaded file: {rel}"));
        };
        let actual = sha256_hex(bytes);
        if actual != *expected {
            return Err(format!(
                "SHA-256 mismatch for {rel}: expected {expected}, got {actual}"
            ));
        }
    }

    let root = user_data.join(MANAGED_DIR_NAME);
    if let Ok(meta) = fs::symlink_metadata(&root) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(format!("{} is not a real directory", root.display()));
        }
    } else {
        fs::create_dir_all(&root)
            .map_err(|error| format!("cannot create {}: {error}", root.display()))?;
    }

    let stage = root.join(format!(".stage-{pack_id}-{nonce}"));
    let _ = fs::remove_dir_all(&stage);
    fs::create_dir_all(&stage).map_err(|error| format!("cannot create staging dir: {error}"))?;

    let write_staged = || -> Result<(), String> {
        for (rel, bytes) in files {
            let dest = stage.join(rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)
                    .map_err(|error| format!("cannot create dir for {rel}: {error}"))?;
            }
            fs::write(&dest, bytes).map_err(|error| format!("cannot write {rel}: {error}"))?;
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

    if let Err(error) = write_staged() {
        let _ = fs::remove_dir_all(&stage);
        return Err(error);
    }

    let final_dir = root.join(pack_id);
    if let Ok(meta) = fs::symlink_metadata(&final_dir)
        && meta.file_type().is_symlink()
    {
        let _ = fs::remove_dir_all(&stage);
        return Err(format!("{} is a symlink", final_dir.display()));
    }
    let backup = root.join(format!(".old-{pack_id}-{nonce}"));
    let _ = fs::remove_dir_all(&backup);
    let had_existing = final_dir.exists();
    if had_existing && let Err(error) = fs::rename(&final_dir, &backup) {
        let _ = fs::remove_dir_all(&stage);
        return Err(format!("cannot move previous pack aside: {error}"));
    }
    if let Err(error) = fs::rename(&stage, &final_dir) {
        if had_existing {
            let _ = fs::rename(&backup, &final_dir);
        }
        let _ = fs::remove_dir_all(&stage);
        return Err(format!("cannot move staged pack into place: {error}"));
    }
    if had_existing {
        let _ = fs::remove_dir_all(&backup);
    }
    Ok(final_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_builtin_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../../resources/omp-builtin")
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
    }

    #[test]
    fn stage_and_install_verifies_sha256_and_prefers_newer_managed_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let builtin = tmp.path().join("builtin");
        let user_data = tmp.path().join("user-data");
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
        let v1_bytes = b"# one v1\n".to_vec();
        let v1_sha = sha256_hex(&v1_bytes);
        fs::write(builtin.join("demo/skills/one/SKILL.md"), &v1_bytes).unwrap();
        let v1_manifest = PackManifest {
            commit: "1111111".into(),
            version: "1.0.0".into(),
            files: BTreeMap::from([("skills/one/SKILL.md".into(), v1_sha)]),
        };
        fs::write(
            builtin.join("demo/demo-manifest.json"),
            serde_json::to_vec(&v1_manifest).unwrap(),
        )
        .unwrap();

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
        };
        let bad = stage_and_install(
            &user_data,
            "demo",
            "1111111",
            &v2_manifest,
            &BTreeMap::from([("skills/one/SKILL.md".into(), b"tampered".to_vec())]),
            1,
        );
        assert!(bad.is_err());
        assert!(!user_data.join(MANAGED_DIR_NAME).join("demo").exists());

        // Valid hash installs atomically and supersedes the bundled 1.0.0 copy.
        let installed_dir = stage_and_install(
            &user_data,
            "demo",
            "1111111",
            &v2_manifest,
            &BTreeMap::from([("skills/one/SKILL.md".into(), v2_bytes)]),
            2,
        )
        .unwrap();
        assert!(installed_dir.join("skills/one/SKILL.md").exists());

        let after = discover(&builtin, Some(&user_data));
        assert_eq!(after[0].installed.as_deref(), Some("1.1.0"));
        assert_eq!(after[0].commit, "2222222");
        assert!(after[0].managed);

        // A newer bundled release (2.0.0) immediately supersedes the older managed 1.1.0 copy.
        let v3_manifest = PackManifest {
            commit: "3333333".into(),
            version: "2.0.0".into(),
            files: BTreeMap::from([("skills/one/SKILL.md".into(), v2_sha)]),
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
}
